pub mod handler;
pub mod presets;
pub mod state;
pub mod tools;

pub use state::ServerState;

use crate::config::AppConfig;
use crate::mcp::handler::McpHandler as Handler;
use axum::http::{header, HeaderName, HeaderValue, Method};
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use std::net::SocketAddr;
use std::sync::Arc;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tracing::info;

/// Maximum POST request body size accepted by the MCP transport (256 MiB).
/// Covers two 100 MiB `Write` payloads plus JSON overhead; larger batches must
/// be split across requests (`WriteParams.files` has no aggregate limit).
const MAX_REQUEST_BODY_BYTES: usize = 256 * 1024 * 1024;

/// Build Streamable HTTP server config from AppConfig.
/// Single transport: streamable-http, stateless + JSON response (G-5).
fn build_streamable_config(
    config: &AppConfig,
    ct: tokio_util::sync::CancellationToken,
    allowed_hosts: Vec<String>,
) -> StreamableHttpServerConfig {
    info!(
        "MCP server config: transport=streamable-http, legacy_session_mode=false, json_response=true"
    );

    let base_config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_cancellation_token(ct)
        .with_max_request_body_bytes(MAX_REQUEST_BODY_BYTES);

    // `disable_allowed_hosts` means "accept any Host header". Passing the
    // literal ["*"] does not achieve that: rmcp parses entries as authorities,
    // so ["*"] matches nothing and every request is rejected. Use the SDK's
    // explicit opt-out instead (fail-open, matching the option's intent).
    if config.disable_allowed_hosts {
        info!("allowed_hosts: check disabled (any Host accepted)");
        base_config.disable_allowed_hosts()
    } else {
        info!("allowed_hosts: {:?}", allowed_hosts);
        base_config.with_allowed_hosts(allowed_hosts)
    }
}

/// Build explicit allowed origins for CORS from config.
///
/// Default list (webui/mcp host:port plus localhost aliases) + the literal `null`
/// origin + loopback entries from `config.allowed_origins`. Never `*` (C13):
/// `AllowOrigin::list` panics on a wildcard, and the config gate drops it before
/// it can reach this list.
fn build_allowed_origins(config: &AppConfig) -> Vec<HeaderValue> {
    let mut origins = Vec::new();

    // Opaque origins (`file://` pages, sandboxed iframes, `data:` URLs) are all
    // serialized by browsers as the literal `null`; never `*` (C13).
    origins.push(HeaderValue::from_static("null"));

    for (host, port) in [
        (&config.webui_host, config.webui_port),
        (&config.mcp_host, config.mcp_port),
    ] {
        if host.is_empty() {
            continue;
        }
        for scheme in ["http", "https"] {
            let origin = format!("{}://{}:{}", scheme, host, port);
            if let Ok(val) = axum::http::HeaderValue::from_str(&origin) {
                origins.push(val);
            }
        }
        // Add localhost alias for 127.0.0.1
        if *host == "127.0.0.1" {
            for scheme in ["http", "https"] {
                let origin = format!("{}://localhost:{}", scheme, port);
                if let Ok(val) = axum::http::HeaderValue::from_str(&origin) {
                    origins.push(val);
                }
            }
        }
    }

    // Always include localhost origins as safe defaults; never allow Any (C13)
    for port in [config.webui_port, config.mcp_port] {
        for scheme in ["http", "https"] {
            for localhost in ["localhost", "127.0.0.1", "::1"] {
                let origin = format!("{}://{}:{}", scheme, localhost, port);
                if let Ok(val) = axum::http::HeaderValue::from_str(&origin) {
                    if !origins.contains(&val) {
                        origins.push(val);
                    }
                }
            }
        }
    }

    // User-supplied extras: loopback only, deduplicated, never `*` (C13).
    for raw in config.allowed_origins.iter().flatten() {
        match loopback_origin(raw) {
            Some(origin) => {
                // The canonical loopback string is ASCII, so this cannot fail in
                // practice; drop the entry rather than panic if it ever does.
                if let Ok(val) = HeaderValue::from_str(&origin) {
                    if !origins.contains(&val) {
                        origins.push(val);
                    }
                }
            }
            None => tracing::warn!("ignoring non-loopback allowed_origins entry: {:?}", raw),
        }
    }

    info!("cors allowed origins: {:?}", origins);
    origins
}

/// Normalize a user-supplied extra origin that must be loopback:
/// `http(s)://localhost|127.0.0.1|[::1][:port]` → canonical string; anything else
/// → `None`. Validation and normalization only (lowercase scheme/host; `Url` drops
/// default ports, so `http://x:80` → `http://x`, matching how browsers spell Origin).
fn loopback_origin(raw: &str) -> Option<String> {
    let parsed = url::Url::parse(raw.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if parsed.path() != "/" || parsed.query().is_some() || parsed.fragment().is_some() {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host != "localhost" && host != "127.0.0.1" && host != "[::1]" {
        return None;
    }
    // Never use `Url::as_str()`: it appends `/` to path-less URLs
    // (`http://127.0.0.1:9000/`), which is not what a browser sends as Origin.
    Some(match parsed.port() {
        Some(port) => format!("{}://{}:{}", parsed.scheme(), host, port),
        None => format!("{}://{}", parsed.scheme(), host),
    })
}

/// `/mcp` allowed request headers: explicit list, never `*` (C13). `*` does not
/// cover `Authorization` per the Fetch Standard (CORS non-wildcard request-header
/// name), so a page carrying a Bearer token needs the names listed explicitly.
fn allowed_cors_headers() -> [HeaderName; 5] {
    [
        header::ACCEPT,
        header::AUTHORIZATION,
        header::CONTENT_TYPE,
        HeaderName::from_static("mcp-protocol-version"),
        HeaderName::from_static("mcp-session-id"),
    ]
}

/// Start MCP server over streamable HTTP
pub async fn start_server(
    state: Arc<ServerState>,
    config: AppConfig,
    shutdown: tokio_util::sync::CancellationToken,
) -> anyhow::Result<()> {
    info!(
        "Starting MCP server with streamable HTTP transport on {:?}",
        config.mcp_bind_addr()
    );

    let bind_addr: SocketAddr = config.mcp_bind_addr().parse()?;
    let ct = shutdown.clone();

    // Compute allowed_hosts via state cache (avoids repeated Networks::new_with_refreshed_list)
    let allowed_hosts = state.get_allowed_hosts().await;

    // Clone state for the closure
    let state_for_closure = state.clone();
    let config_for_closure = config.clone();

    // Create the service factory with proper config
    let service = StreamableHttpService::new(
        move || {
            let handler = Handler::new(state_for_closure.clone(), &config_for_closure);
            Ok(handler)
        },
        LocalSessionManager::default().into(),
        build_streamable_config(&config, ct.child_token(), allowed_hosts),
    );

    // Create CORS layer with explicit origins based on config (C13)
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::list(build_allowed_origins(&config)))
        .allow_methods([Method::GET, Method::POST, Method::DELETE])
        .allow_headers(allowed_cors_headers());

    // Create router with MCP endpoint
    // Auth middleware integration point: Bearer token validation can be added here
    // as a Tower layer if MCP admin routes need transport-level protection.
    let app = axum::Router::new()
        .nest_service("/mcp", service)
        .layer(cors);

    // Start server
    let listener = tokio::net::TcpListener::bind(bind_addr).await?;

    state.set_mcp_running(true).await;
    info!(
        "MCP streamable HTTP server listening on http://{}/mcp",
        bind_addr
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown.cancelled().await;
        })
        .await?;

    state.set_mcp_running(false).await;
    info!("MCP streamable HTTP server stopped");

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_streamable_config_stateless_json() {
        let config = AppConfig::default();
        let ct = tokio_util::sync::CancellationToken::new();
        let cfg = build_streamable_config(&config, ct, vec!["example.com".to_string()]);

        assert!(!cfg.legacy_session_mode, "MCP transport must be stateless");
        assert!(
            cfg.json_response,
            "MCP transport must prefer JSON responses"
        );
        assert_eq!(cfg.allowed_hosts, vec!["example.com".to_string()]);
        assert_eq!(cfg.max_request_body_bytes, 256 * 1024 * 1024);
    }

    #[test]
    fn test_build_streamable_config_disable_allowed_hosts() {
        let config = AppConfig {
            disable_allowed_hosts: true,
            ..AppConfig::default()
        };
        let ct = tokio_util::sync::CancellationToken::new();
        // The state cache returns ["*"] for this option; the transport must not
        // receive it (an empty list is rmcp's "accept any Host" form).
        let cfg = build_streamable_config(&config, ct, vec!["*".to_string()]);

        assert!(
            cfg.allowed_hosts.is_empty(),
            "disable_allowed_hosts must map to rmcp's explicit opt-out"
        );
    }

    #[test]
    fn test_build_allowed_origins_includes_null_and_never_wildcard() {
        let origins = build_allowed_origins(&AppConfig::default());

        assert!(
            origins.contains(&HeaderValue::from_static("null")),
            "the literal `null` origin (opaque origins) must be allowed"
        );
        assert!(
            !origins.contains(&HeaderValue::from_static("*")),
            "the wildcard must never be emitted (C13)"
        );
    }

    #[test]
    fn test_build_allowed_origins_keeps_default_loopback_origins() {
        let origins = build_allowed_origins(&AppConfig::default());

        for expected in [
            "http://127.0.0.1:2233",
            "http://127.0.0.1:3344",
            "https://localhost:3344",
        ] {
            assert!(
                origins.contains(&HeaderValue::from_str(expected).unwrap()),
                "default origin {expected} must stay in the CORS list"
            );
        }
    }

    #[test]
    fn test_build_allowed_origins_appends_loopback_extras() {
        let default_len = build_allowed_origins(&AppConfig::default()).len();

        let config = AppConfig {
            allowed_origins: Some(vec![
                "http://127.0.0.1:9000".to_string(),
                "HTTPS://LOCALHOST:9443".to_string(),
                "http://[::1]:8080".to_string(),
                "http://127.0.0.1:9000".to_string(),
                "http://127.0.0.1:2233".to_string(),
            ]),
            ..AppConfig::default()
        };
        let origins = build_allowed_origins(&config);

        for expected in [
            "http://127.0.0.1:9000",
            "https://localhost:9443",
            "http://[::1]:8080",
        ] {
            assert!(
                origins.contains(&HeaderValue::from_str(expected).unwrap()),
                "normalized loopback extra {expected} must be appended"
            );
        }
        assert_eq!(
            origins.len(),
            default_len + 3,
            "duplicates (repeated in extras or already in the default list) must not be added twice"
        );
    }

    #[test]
    fn test_build_allowed_origins_drops_non_loopback_extras() {
        let config = AppConfig {
            allowed_origins: Some(vec![
                "*".to_string(),
                "null".to_string(),
                "http://evil.example".to_string(),
                "http://192.168.1.5:9000".to_string(),
                "http://localhost.evil.example:9000".to_string(),
                "https://127.0.0.1:9000/path".to_string(),
                "ftp://127.0.0.1:9000".to_string(),
                "  ".to_string(),
            ]),
            ..AppConfig::default()
        };
        let origins = build_allowed_origins(&config);

        assert!(
            !origins.contains(&HeaderValue::from_static("*")),
            "the wildcard must never be emitted, not even via config"
        );
        assert_eq!(
            origins
                .iter()
                .filter(|val| val.as_bytes() == b"null")
                .count(),
            1,
            "the literal `null` must be present exactly once"
        );
        for rejected in [
            "http://evil.example",
            "http://192.168.1.5:9000",
            "http://localhost.evil.example:9000",
            "https://127.0.0.1:9000/path",
            "ftp://127.0.0.1:9000",
        ] {
            assert!(
                !origins.contains(&HeaderValue::from_str(rejected).unwrap()),
                "non-loopback entry {rejected} must be dropped"
            );
        }
        assert_eq!(
            origins.len(),
            build_allowed_origins(&AppConfig::default()).len(),
            "every rejected entry must leave the list untouched"
        );
    }

    #[tokio::test]
    async fn test_preflight_allows_null_and_denies_foreign_origin() {
        use tower::ServiceExt;

        let app = axum::Router::new().layer(
            CorsLayer::new()
                .allow_origin(AllowOrigin::list(build_allowed_origins(
                    &AppConfig::default(),
                )))
                .allow_methods([Method::GET, Method::POST, Method::DELETE])
                .allow_headers(allowed_cors_headers()),
        );

        let preflight = |origin: &str| {
            axum::http::Request::builder()
                .method(Method::OPTIONS)
                .uri("/mcp")
                .header(header::ORIGIN, origin)
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "content-type")
                .body(axum::body::Body::empty())
                .unwrap()
        };

        // `Origin: null` (opaque origin) -> 200 with the explicit header list.
        let response = app.clone().oneshot(preflight("null")).await.unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .map(|val| val.as_bytes()),
            Some("null".as_bytes())
        );
        assert_eq!(
            response
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_HEADERS)
                .map(|val| val.as_bytes()),
            Some(
                "accept,authorization,content-type,mcp-protocol-version,mcp-session-id".as_bytes()
            )
        );
        assert_eq!(
            response
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_METHODS)
                .map(|val| val.as_bytes()),
            Some("GET,POST,DELETE".as_bytes())
        );

        // Foreign origin -> the preflight still returns 200, but with no ACAO
        // (the browser, not this layer, is what blocks the request).
        let response = app.oneshot(preflight("http://evil.example")).await.unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        assert!(
            response
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none(),
            "non-member origins must not receive an ACAO header"
        );
    }

    #[test]
    fn test_allowed_cors_headers_are_explicit() {
        let headers = allowed_cors_headers();
        let names: Vec<&str> = headers.iter().map(|name| name.as_str()).collect();

        assert_eq!(
            names,
            vec![
                "accept",
                "authorization",
                "content-type",
                "mcp-protocol-version",
                "mcp-session-id"
            ]
        );
        assert!(!names.contains(&"*"), "the wildcard must never be listed");
    }
}

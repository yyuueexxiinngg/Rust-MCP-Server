pub mod handler;
pub mod presets;
pub mod state;
pub mod tools;

pub use state::ServerState;

use crate::config::AppConfig;
use crate::mcp::handler::McpHandler as Handler;
use axum::http::Method;
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use std::net::SocketAddr;
use std::sync::Arc;
use tower_http::cors::{Any, CorsLayer};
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

/// Build explicit allowed origins for CORS from config
fn build_allowed_origins(config: &AppConfig) -> tower_http::cors::AllowOrigin {
    let mut origins = Vec::new();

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

    tower_http::cors::AllowOrigin::list(origins)
}

/// Start MCP server over streamable HTTP
pub async fn start_server(
    state: Arc<ServerState>,
    config: AppConfig,
    shutdown: tokio_util::sync::CancellationToken,
) -> anyhow::Result<()> {
    info!(
        "Starting MCP server with streamable HTTP transport on {}",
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
        .allow_origin(build_allowed_origins(&config))
        .allow_methods([Method::GET, Method::POST, Method::DELETE])
        .allow_headers(Any);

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
}

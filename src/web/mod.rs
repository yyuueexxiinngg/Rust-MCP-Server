pub mod handlers;
pub mod log_bridge;

use crate::mcp::state::ServerState;
use axum::{
    body::Body,
    http::{header, HeaderMap, HeaderValue, StatusCode, Uri},
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
    Router,
};
use rust_embed::RustEmbed;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tracing::info;

#[derive(RustEmbed)]
#[folder = "src/web/static"]
struct StaticFiles;

/// Security headers middleware
async fn security_headers(request: axum::extract::Request, next: middleware::Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert("X-Frame-Options", HeaderValue::from_static("DENY"));
    response.headers_mut().insert(
        "Content-Security-Policy",
        HeaderValue::from_static(
            "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:",
        ),
    );
    response.headers_mut().insert(
        "X-Content-Type-Options",
        HeaderValue::from_static("nosniff"),
    );
    response.headers_mut().insert(
        "Referrer-Policy",
        HeaderValue::from_static("strict-origin-when-cross-origin"),
    );
    response
}

/// Create the Axum router
pub fn create_router(state: Arc<ServerState>) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(|origin, _| {
            origin.to_str().is_ok_and(|s| {
                s.starts_with("http://localhost:")
                    || s.starts_with("http://127.0.0.1:")
                    || s.starts_with("https://localhost:")
                    || s.starts_with("https://127.0.0.1:")
            })
        }))
        .allow_methods([
            axum::http::Method::GET,
            axum::http::Method::POST,
            axum::http::Method::PUT,
            axum::http::Method::DELETE,
            axum::http::Method::OPTIONS,
        ])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE, header::ACCEPT])
        .max_age(Duration::from_secs(3600));

    let api_v1_routes = Router::new()
        .route("/tools", get(handlers::get_tools))
        .route("/status", get(handlers::get_status))
        .route("/server-status", get(handlers::get_server_status))
        .route("/tool/{name}/stats", get(handlers::get_tool_stats))
        .route("/tool/{name}/detail", get(handlers::get_tool_detail))
        .route("/logs/history", get(handlers::get_log_history_handler))
        .route("/logs/clear", post(handlers::clear_log_history_handler))
        .route("/calls/history", get(handlers::get_calls_history_handler))
        .route("/calls/{id}/full", get(handlers::get_call_full_handler))
        .route("/calls/clear", post(handlers::clear_calls_history_handler))
        .route("/tool/{name}/enable", post(handlers::enable_tool))
        .route("/tools/batch-enable", post(handlers::batch_enable_tools))
        .route("/tool-presets", get(handlers::get_tool_presets))
        .route("/tool-presets/current", get(handlers::get_current_preset))
        .route(
            "/tool-presets/apply/{name}",
            post(handlers::apply_tool_preset),
        )
        .route(
            "/python-fs-access",
            get(handlers::get_python_fs_access).post(handlers::set_python_fs_access),
        )
        .route(
            "/config",
            get(handlers::get_config).put(handlers::update_config),
        )
        .route("/mcp/start", post(handlers::start_mcp))
        .route("/mcp/stop", post(handlers::stop_mcp))
        .route("/mcp/restart", post(handlers::restart_mcp))
        .route("/events", get(handlers::sse_handler))
        .route("/search", get(handlers::search_tools))
        .route("/system-metrics", get(handlers::get_system_metrics))
        .route("/version", get(handlers::get_version));

    Router::new()
        // Versioned API routes (preferred)
        .nest("/api/v1", api_v1_routes.clone())
        // Legacy unversioned API routes (backward compatibility)
        .nest("/api", api_v1_routes)
        // Static files
        .route("/", get(index_handler))
        .route("/{*path}", get(static_handler))
        .layer(cors)
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

/// Generate an ETag for the given file data using a fast non-cryptographic hash
fn generate_etag(data: &[u8]) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    data.hash(&mut hasher);
    format!("\"{:x}\"", hasher.finish())
}

/// Build a response for a static file with proper caching headers
fn build_static_response(
    data: std::borrow::Cow<'static, [u8]>,
    path: &str,
    headers: &HeaderMap,
) -> Response {
    let mime_type = mime_guess::from_path(path).first_or_octet_stream();
    let etag = generate_etag(&data);

    // Check If-None-Match for 304 Not Modified
    if let Some(if_none_match) = headers.get(header::IF_NONE_MATCH) {
        if if_none_match.as_bytes() == etag.as_bytes() {
            return Response::builder()
                .status(StatusCode::NOT_MODIFIED)
                .header(header::ETAG, etag)
                .body(Body::empty())
                .unwrap_or_else(|_| {
                    (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
                });
        }
    }

    // 统一 no-cache + ETag 协商：更新 exe 后浏览器立即拿到新静态文件（304 回退，开销极小）
    let cache_control = "no-cache";

    let body = match data {
        std::borrow::Cow::Borrowed(b) => Body::from(b),
        std::borrow::Cow::Owned(o) => Body::from(o),
    };

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime_type.as_ref())
        .header(header::CACHE_CONTROL, cache_control)
        .header(header::ETAG, etag)
        .body(body)
        .unwrap_or_else(|_| {
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
        })
}

/// Handle index route
async fn index_handler(headers: HeaderMap) -> impl IntoResponse {
    match StaticFiles::get("index.html") {
        Some(content) => build_static_response(content.data, "index.html", &headers),
        None => (StatusCode::NOT_FOUND, "Not Found").into_response(),
    }
}

/// Handle static files
async fn static_handler(uri: Uri, headers: HeaderMap) -> impl IntoResponse {
    let path = uri.path().trim_start_matches('/');

    // Default to index.html for root
    let path = if path.is_empty() { "index.html" } else { path };

    match StaticFiles::get(path) {
        Some(content) => build_static_response(content.data, path, &headers),
        None => {
            // Don't serve index.html for unknown API routes — return proper 404
            if path.starts_with("api/") {
                return (StatusCode::NOT_FOUND, "Not Found").into_response();
            }

            // Try to serve index.html for SPA routing
            if let Some(content) = StaticFiles::get("index.html") {
                build_static_response(content.data, "index.html", &headers)
            } else {
                (StatusCode::NOT_FOUND, "Not Found").into_response()
            }
        }
    }
}

/// Start the web server
pub async fn start_web_server(
    state: Arc<ServerState>,
    bind_addr: String,
    cancel_token: CancellationToken,
) -> anyhow::Result<()> {
    let app = create_router(state);

    let listener = tokio::net::TcpListener::bind(&bind_addr).await?;
    info!("WebUI server listening on http://{}", bind_addr);

    // Warn if binding to a privileged port
    if let Some(port_str) = bind_addr.rsplit(':').next() {
        if let Ok(port) = port_str.parse::<u16>() {
            if port < 1024 {
                tracing::warn!(
                    "WebUI is configured to use privileged port {} (<1024). This may require administrator privileges.",
                    port
                );
            }
        }
    }

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            cancel_token.cancelled().await;
        })
        .await?;

    Ok(())
}

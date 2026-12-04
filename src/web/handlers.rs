use crate::mcp::presets::get_all_presets;
use crate::mcp::state::{ServerState, StatusUpdate};

use axum::{
    extract::{FromRequestParts, Path, State},
    http::{request::Parts, StatusCode},
    response::{
        sse::{Event, Sse},
        IntoResponse,
    },
    Json,
};
use serde::{Deserialize, Serialize};
use std::convert::Infallible;
use std::sync::Arc;
use tokio::sync::broadcast;

/// Custom API error type with proper HTTP status codes
pub enum ApiError {
    NotFound(String),
    BadRequest(String),
    Unauthorized(String),
    InternalServerError(String),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> axum::response::Response {
        let (status, message) = match self {
            ApiError::NotFound(msg) => (StatusCode::NOT_FOUND, msg),
            ApiError::BadRequest(msg) => (StatusCode::BAD_REQUEST, msg),
            ApiError::Unauthorized(msg) => (StatusCode::UNAUTHORIZED, msg),
            ApiError::InternalServerError(msg) => (StatusCode::INTERNAL_SERVER_ERROR, msg),
        };
        let body = Json(serde_json::json!({
            "success": false,
            "error": message
        }));
        (status, body).into_response()
    }
}

/// Bearer token auth extractor for mutating endpoints.
///
/// If `webui_token` is not configured, authentication is disabled and the
/// request passes through. Once a token is configured, all protected
/// endpoints require a valid `Authorization: Bearer <token>` header.
pub struct RequireAuth;

impl FromRequestParts<Arc<ServerState>> for RequireAuth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<ServerState>,
    ) -> Result<Self, Self::Rejection> {
        // No token configured -> authentication is disabled, let the request through.
        let Some(expected) = state.get_webui_token().await else {
            return Ok(RequireAuth);
        };

        let auth = parts
            .headers
            .get("authorization")
            .and_then(|v| v.to_str().ok());

        match auth {
            Some(val) => {
                // Case-insensitive Bearer prefix detection
                let lower = val.to_ascii_lowercase();
                if let Some(rest) = lower.strip_prefix("bearer ") {
                    let prefix_len = val.len() - rest.len();
                    let provided = val[prefix_len..].trim();
                    if constant_time_eq(provided, expected.as_ref()) {
                        Ok(RequireAuth)
                    } else {
                        Err(ApiError::Unauthorized("Invalid token".to_string()))
                    }
                } else {
                    Err(ApiError::Unauthorized(
                        "Authorization header format error: expected 'Bearer <token>'".to_string(),
                    ))
                }
            }
            None => Err(ApiError::Unauthorized(
                "Missing Authorization header".to_string(),
            )),
        }
    }
}

/// Constant-time string comparison to avoid timing side-channel.
fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// Tool status response
#[derive(Debug, Serialize)]
pub struct ToolStatusResponse {
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub call_count: u64,
    pub is_calling: bool,
    pub is_busy: bool, // New field: true if calling or called within last 5 seconds
    pub is_dangerous: bool,
}

/// All tools response
#[derive(Debug, Serialize)]
pub struct ToolsResponse {
    pub tools: Vec<ToolStatusResponse>,
}

/// Server status response
#[derive(Debug, Serialize)]
pub struct ServerStatusResponse {
    pub current_calls: usize,
    pub max_concurrency: usize,
    pub mcp_running: bool,
}

/// Tool statistics response
#[derive(Debug, Serialize)]
pub struct ToolStatsResponse {
    pub name: String,
    pub total_calls: u64,
    pub recent_calls_15min: usize,
    pub stats_history: Vec<usize>,
    pub recent_call_times: Vec<String>,
    pub recent_records: Vec<crate::mcp::state::ToolCallRecord>,
    pub avg_duration_ms: f64,
    pub error_rate: f64,
}

/// Configuration response (system_prompt is redacted for security)
#[derive(Debug, Serialize)]
pub struct ConfigResponse {
    pub webui_host: String,
    pub webui_port: u16,
    pub mcp_host: String,
    pub mcp_port: u16,
    pub max_concurrency: usize,
    pub working_dir: String,
    pub log_level: String,
}

/// Enable/disable tool request
#[derive(Debug, Deserialize)]
pub struct EnableToolRequest {
    pub enabled: bool,
}

/// Python filesystem access toggle request
#[derive(Debug, Deserialize)]
pub struct PythonFsAccessRequest {
    pub enabled: bool,
}

/// Update config request
#[derive(Debug, Deserialize)]
pub struct UpdateConfigRequest {
    pub max_concurrency: Option<usize>,
    pub mcp_host: Option<String>,
    pub mcp_port: Option<u16>,
    pub webui_host: Option<String>,
    pub webui_port: Option<u16>,
    pub log_level: Option<String>,
    /// `None` = not sent, `Some(None)` = cleared, `Some(Some("path"))` = set
    pub working_dir: Option<Option<String>>,
    /// `None` = not sent, `Some(None)` = cleared, `Some(Some("prompt"))` = set
    pub system_prompt: Option<Option<String>>,
}

/// Batch enable/disable tools request
#[derive(Debug, Deserialize)]
pub struct BatchEnableToolsRequest {
    pub tools: Vec<String>,
    pub enabled: bool,
}

/// Preset list response item
#[derive(Debug, Serialize)]
pub struct PresetResponse {
    pub name: String,
    pub description: String,
    pub tool_count: usize,
}

/// Get all tools status
pub async fn get_tools(State(state): State<Arc<ServerState>>) -> Json<ToolsResponse> {
    let tool_statuses = state.get_all_tool_statuses().await;
    let tools = tool_statuses
        .into_iter()
        .map(|status| {
            let is_calling = status.is_calling();
            ToolStatusResponse {
                name: status.name,
                description: status.description,
                enabled: status.enabled,
                call_count: status.call_count,
                is_calling,
                is_busy: status.is_busy,
                is_dangerous: status.is_dangerous,
            }
        })
        .collect();

    Json(ToolsResponse { tools })
}

/// Get server status (all tools)
/// **Deprecated**: Use `GET /api/v1/tools` instead. Kept for backward compatibility.
pub async fn get_status(State(state): State<Arc<ServerState>>) -> Json<ToolsResponse> {
    get_tools(State(state)).await
}

/// Get server runtime status (concurrency, etc.)
pub async fn get_server_status(
    State(state): State<Arc<ServerState>>,
    _auth: RequireAuth,
) -> Json<ServerStatusResponse> {
    Json(ServerStatusResponse {
        current_calls: state.get_current_calls().await,
        max_concurrency: state.get_max_concurrency().await,
        mcp_running: state.is_mcp_running().await,
    })
}

/// Get specific tool statistics
pub async fn get_tool_stats(
    State(state): State<Arc<ServerState>>,
    _auth: RequireAuth,
    Path(name): Path<String>,
) -> Result<Json<ToolStatsResponse>, ApiError> {
    let status = state
        .get_tool_status(&name)
        .await
        .ok_or_else(|| ApiError::NotFound(format!("Tool '{}' not found", name)))?;

    let recent_calls_15min = status.get_recent_calls_count(15).await;
    let stats_history = status.get_stats(120, 5).await; // 120 minutes, 5 minute intervals
    let recent_call_times = status.get_recent_call_times(10).await;
    let recent_records: Vec<_> = status.recent_records.read().await.iter().cloned().collect();

    let avg_duration_ms = {
        let durations = status.call_durations.read().await;
        if durations.is_empty() {
            0.0
        } else {
            let total: u128 = durations.iter().copied().map(|d| d as u128).sum();
            total as f64 / durations.len() as f64
        }
    };
    let error_rate = if status.call_count == 0 {
        0.0
    } else {
        status.error_count as f64 / status.call_count as f64 * 100.0
    };

    Ok(Json(ToolStatsResponse {
        name: status.name,
        total_calls: status.call_count,
        recent_calls_15min,
        stats_history,
        recent_call_times,
        recent_records,
        avg_duration_ms,
        error_rate,
    }))
}

/// Return bounded in-memory log history for WebUI
pub async fn get_log_history_handler(
    _auth: RequireAuth,
) -> Json<Vec<crate::web::log_bridge::LogHistoryEntry>> {
    Json(crate::web::log_bridge::get_log_history())
}

/// Clear bounded in-memory log history
pub async fn clear_log_history_handler(_auth: RequireAuth) -> Json<serde_json::Value> {
    crate::web::log_bridge::clear_log_history();
    Json(serde_json::json!({ "success": true }))
}

/// Return global cross-tool call records (latest 100)
pub async fn get_calls_history_handler(
    State(state): State<Arc<ServerState>>,
    _auth: RequireAuth,
) -> Json<Vec<crate::mcp::state::GlobalToolCallRecord>> {
    Json(state.get_global_call_records().await)
}

/// Return full (untruncated) args and output for a specific call record
pub async fn get_call_full_handler(
    State(state): State<Arc<ServerState>>,
    _auth: RequireAuth,
    Path(id): Path<u64>,
) -> impl IntoResponse {
    match state.get_global_call_full(id).await {
        Some((args, output)) => (
            StatusCode::OK,
            Json(serde_json::json!({ "id": id, "args": args, "output": output })),
        ),
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "Call record not found" })),
        ),
    }
}

/// Clear global cross-tool call records
pub async fn clear_calls_history_handler(
    State(state): State<Arc<ServerState>>,
    _auth: RequireAuth,
) -> Json<serde_json::Value> {
    state.clear_global_call_records().await;
    Json(serde_json::json!({ "success": true }))
}

/// Enable or disable a tool
pub async fn enable_tool(
    State(state): State<Arc<ServerState>>,
    _auth: RequireAuth,
    Path(name): Path<String>,
    Json(request): Json<EnableToolRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state
        .set_tool_enabled(&name, request.enabled)
        .await
        .map_err(|e| {
            if e.contains("not found") {
                ApiError::NotFound(e)
            } else {
                ApiError::BadRequest(e)
            }
        })?;

    // Persist tool enablement to config
    {
        state
            .update_config(|config| {
                if request.enabled {
                    config.disable_tools.retain(|t| t != &name);
                } else if !config.disable_tools.contains(&name) {
                    config.disable_tools.push(name.clone());
                }
            })
            .await;
        if let Err(e) = state.save_config().await {
            tracing::error!("Failed to persist config: {}", e);
            return Err(ApiError::InternalServerError(format!(
                "Tool updated but failed to persist: {}",
                e
            )));
        }
    }

    Ok(Json(serde_json::json!({
        "success": true,
        "tool": name,
        "enabled": request.enabled
    })))
}

/// Get python filesystem access status
pub async fn get_python_fs_access(
    State(state): State<Arc<ServerState>>,
) -> Json<serde_json::Value> {
    let enabled = state.is_python_fs_access_enabled().await;
    Json(serde_json::json!({
        "success": true,
        "enabled": enabled
    }))
}

/// Enable or disable python filesystem access
pub async fn set_python_fs_access(
    State(state): State<Arc<ServerState>>,
    _auth: RequireAuth,
    Json(request): Json<PythonFsAccessRequest>,
) -> Json<serde_json::Value> {
    state.set_python_fs_access_enabled(request.enabled).await;
    Json(serde_json::json!({
        "success": true,
        "enabled": request.enabled
    }))
}

/// Get current configuration
pub async fn get_config(State(state): State<Arc<ServerState>>) -> Json<ConfigResponse> {
    let resp = state
        .get_config_field(|config| ConfigResponse {
            webui_host: config.webui_host.clone(),
            webui_port: config.webui_port,
            mcp_host: config.mcp_host.clone(),
            mcp_port: config.mcp_port,
            max_concurrency: config.max_concurrency,
            working_dir: config.working_dir.to_string_lossy().to_string(),
            log_level: config.log_level.clone(),
        })
        .await;
    Json(resp)
}

/// Validate that working_dir is safe (not a system directory)
fn validate_safe_working_dir(path: &std::path::Path) -> Result<(), String> {
    let dangerous: &[&std::path::Path] = &[
        std::path::Path::new("/"),
        std::path::Path::new("/etc"),
        std::path::Path::new("/usr"),
        std::path::Path::new("/sys"),
        std::path::Path::new("/proc"),
        std::path::Path::new("/dev"),
        std::path::Path::new("C:\\Windows"),
        std::path::Path::new("C:\\Program Files"),
        std::path::Path::new("C:\\Program Files (x86)"),
    ];

    // On Windows, canonicalize may produce \\?\ prefixed (verbatim) paths.
    // Strip that prefix so that \\?\C:\Windows is correctly matched against C:\Windows.
    let path = {
        #[cfg(windows)]
        {
            let s = path.to_string_lossy();
            if let Some(stripped) = s.strip_prefix(r"\\?\") {
                std::path::PathBuf::from(stripped)
            } else {
                path.to_path_buf()
            }
        }
        #[cfg(not(windows))]
        {
            path.to_path_buf()
        }
    };

    for d in dangerous {
        if path == *d || path.starts_with(d) {
            return Err(format!(
                "working_dir points to a system directory: {}",
                path.display()
            ));
        }
    }
    Ok(())
}

/// 测试专用短路开关：置位后 [`update_config`] 只应用更新、不落盘 config.json。
///
/// `AppConfig::save_to_file` 按 `std::env::current_exe()` 定位目标文件，测试态因此
/// 指向 `target/debug/deps/config.json`；内联测试置位本开关以避免写出该文件。开关与
/// 所有读取点都在 `#[cfg(test)]` 下，不会进入生产构建。
#[cfg(test)]
static SKIP_CONFIG_PERSIST: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Update configuration
pub async fn update_config(
    State(state): State<Arc<ServerState>>,
    _auth: RequireAuth,
    Json(request): Json<UpdateConfigRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    // Validate all parameters before acquiring the lock
    if let Some(max_concurrency) = request.max_concurrency {
        if max_concurrency == 0 || max_concurrency > 1000 {
            return Err(ApiError::BadRequest(
                "max_concurrency must be between 1 and 1000".to_string(),
            ));
        }
    }

    if let Some(ref log_level) = request.log_level {
        if !matches!(
            log_level.as_str(),
            "trace" | "debug" | "info" | "warn" | "error"
        ) {
            return Err(ApiError::BadRequest(
                "log_level must be one of: trace, debug, info, warn, error".to_string(),
            ));
        }
    }

    // Validate working_dir outside the lock to avoid blocking I/O while holding it
    // `None` = not sent, `Some(None)` = clear, `Some(Some(path))` = set
    let validated_working_dir = match &request.working_dir {
        None => None,
        Some(None) => Some(None),
        Some(Some(working_dir)) => {
            if working_dir.is_empty() {
                Some(None)
            } else {
                let path = std::path::PathBuf::from(working_dir);
                if !path.exists() {
                    return Err(ApiError::BadRequest(format!(
                        "working_dir does not exist: {}",
                        working_dir
                    )));
                }
                if !path.is_dir() {
                    return Err(ApiError::BadRequest(format!(
                        "working_dir is not a directory: {}",
                        working_dir
                    )));
                }
                let canonical = std::fs::canonicalize(&path).map_err(|e| {
                    ApiError::BadRequest(format!("working_dir canonicalization failed: {}", e))
                })?;
                validate_safe_working_dir(&canonical).map_err(ApiError::BadRequest)?;
                Some(Some(canonical))
            }
        }
    };

    let system_prompt_update = match &request.system_prompt {
        None => None,
        Some(None) => Some(None),
        Some(Some(sp)) => Some(Some(sp.clone())),
    };

    // Acquire write lock once for all modifications
    let (changes, restart_required, max_concurrency_updated) = state.update_config(move |config| {
        let mut changes = Vec::new();
        let mut restart_required = false;
        let mut max_concurrency_updated = None;

        if let Some(max_concurrency) = request.max_concurrency {
            config.max_concurrency = max_concurrency;
            changes.push(format!("max_concurrency: {}", max_concurrency));
            max_concurrency_updated = Some(max_concurrency);
        }

        if let Some(mcp_host) = request.mcp_host {
            if !mcp_host.is_empty() && config.mcp_host != mcp_host {
                config.mcp_host = mcp_host.clone();
                changes.push(format!("mcp_host: {}", mcp_host));
                restart_required = true;
            }
        }

        if let Some(mcp_port) = request.mcp_port {
            if mcp_port > 0 && config.mcp_port != mcp_port {
                if mcp_port < 1024 {
                    tracing::warn!(
                        "Configured MCP port {} is a privileged port (<1024). Running on privileged ports may require administrator privileges.",
                        mcp_port
                    );
                }
                config.mcp_port = mcp_port;
                changes.push(format!("mcp_port: {}", mcp_port));
                restart_required = true;
            }
        }

        if let Some(webui_host) = request.webui_host {
            if !webui_host.is_empty() && config.webui_host != webui_host {
                config.webui_host = webui_host.clone();
                changes.push(format!("webui_host: {}", webui_host));
                restart_required = true;
            }
        }

        if let Some(webui_port) = request.webui_port {
            if webui_port > 0 && config.webui_port != webui_port {
                if webui_port < 1024 {
                    tracing::warn!(
                        "Configured WebUI port {} is a privileged port (<1024). Running on privileged ports may require administrator privileges.",
                        webui_port
                    );
                }
                config.webui_port = webui_port;
                changes.push(format!("webui_port: {}", webui_port));
                restart_required = true;
            }
        }

        if let Some(log_level) = request.log_level {
            if config.log_level != log_level {
                config.log_level = log_level.clone();
                changes.push(format!("log_level: {}", log_level));
                restart_required = true;
            }
        }

        match validated_working_dir {
            None => {}
            Some(None) if !config.working_dir.as_os_str().is_empty() => {
                config.working_dir = std::path::PathBuf::from("");
                changes.push("working_dir: (cleared)".to_string());
                restart_required = true;
            }
            Some(Some(path)) if config.working_dir != path => {
                let display = path.to_string_lossy().to_string();
                config.working_dir = path;
                changes.push(format!("working_dir: {}", display));
                restart_required = true;
            }
            _ => {}
        }

        match system_prompt_update {
            None => {}
            Some(None) => {
                config.system_prompt = None;
                changes.push("system_prompt: (cleared)".to_string());
            }
            Some(Some(ref sp)) => {
                config.system_prompt = Some(sp.clone());
                changes.push(format!("system_prompt: {}", sp));
            }
        }

        (changes, restart_required, max_concurrency_updated)
    }).await;

    // Apply side effects outside the lock
    if let Some(max_concurrency) = max_concurrency_updated {
        state.set_max_concurrency(max_concurrency).await;
    }

    // Update cached system_prompt to avoid silent failures in get_system_prompt_sync
    let system_prompt = state.get_system_prompt().await;
    let state_for_cache = Arc::clone(&state);
    tokio::task::spawn_blocking(move || {
        state_for_cache.set_cached_system_prompt(system_prompt);
    })
    .await
    .ok();

    // Persist config changes immediately (short-circuited by inline tests, see
    // SKIP_CONFIG_PERSIST).
    #[cfg(test)]
    let persist = !SKIP_CONFIG_PERSIST.load(std::sync::atomic::Ordering::Relaxed);
    #[cfg(not(test))]
    let persist = true;

    if persist {
        state.save_config().await.map_err(|e| {
            tracing::error!("Failed to persist config: {}", e);
            ApiError::InternalServerError(format!("Config updated but failed to persist: {}", e))
        })?;
    }

    let message = if restart_required {
        "Configuration updated. Restart server to apply all changes."
    } else {
        "Configuration updated."
    };

    Ok(Json(serde_json::json!({
        "success": true,
        "message": message,
        "changes": changes,
        "restart_required": restart_required
    })))
}

/// Start MCP service (updates status flag only)
pub async fn start_mcp(
    State(state): State<Arc<ServerState>>,
    _auth: RequireAuth,
) -> Result<Json<serde_json::Value>, ApiError> {
    tracing::info!("Received request to start MCP service");
    state.set_mcp_running(true).await;
    tracing::info!("MCP service status set to running");
    Ok(Json(serde_json::json!({
        "success": true,
        "message": "MCP service status set to running. Note: full restart requires process manager."
    })))
}

/// Stop MCP service (updates status flag only)
pub async fn stop_mcp(
    State(state): State<Arc<ServerState>>,
    _auth: RequireAuth,
) -> Result<Json<serde_json::Value>, ApiError> {
    tracing::info!("Received request to stop MCP service");
    state.set_mcp_running(false).await;
    tracing::info!("MCP service status set to stopped");
    Ok(Json(serde_json::json!({
        "success": true,
        "message": "MCP service status set to stopped. Note: full shutdown requires process manager."
    })))
}

/// Restart MCP service signal.
/// In-process restart is not supported; requires external process manager.
pub async fn restart_mcp(
    State(_state): State<Arc<ServerState>>,
    _auth: RequireAuth,
) -> Result<Json<serde_json::Value>, ApiError> {
    tracing::info!("Received request to restart MCP service");
    Err(ApiError::BadRequest(
        "In-process MCP restart is not supported. Please restart the server process using your process manager.".to_string(),
    ))
}

/// SSE endpoint for real-time status updates.
///
/// EventSource cannot send custom headers, so when `webui_token` is
/// configured the token must be provided as the `token` query parameter.
/// If no token is configured, authentication is disabled and access is open.
pub async fn sse_handler(
    State(state): State<Arc<ServerState>>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Result<Sse<impl futures::Stream<Item = Result<Event, Infallible>>>, ApiError> {
    if let Some(expected) = state.get_webui_token().await {
        let valid = params
            .get("token")
            .map(|t| constant_time_eq(t, expected.as_ref()))
            .unwrap_or(false);
        if !valid {
            return Err(ApiError::Unauthorized(
                "Missing or invalid token query parameter".to_string(),
            ));
        }
    }

    let mut rx = state.subscribe_status();

    let stream = async_stream::stream! {
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(60), rx.recv()).await {
                Ok(Ok(update)) => {
                    let update = match update {
                        StatusUpdate::ToolCallCount { tool, count, is_calling, .. } => {
                            let is_busy = if is_calling {
                                true
                            } else if let Some(status) = state.get_tool_status(&tool).await {
                                status.is_busy
                            } else {
                                false
                            };
                            StatusUpdate::ToolCallCount {
                                tool,
                                count,
                                is_calling,
                                is_busy,
                            }
                        }
                        other => other,
                    };
                    let json = serde_json::to_string(&update).unwrap_or_else(|e| {
                        tracing::error!("Failed to serialize StatusUpdate: {}", e);
                        String::new()
                    });
                    if json.is_empty() { continue; }
                    yield Ok(Event::default().data(json));
                }
                Ok(Err(broadcast::error::RecvError::Closed)) => break,
                Ok(Err(_)) => continue,
                Err(_) => {
                    // Timeout allows periodic cleanup and disconnect detection
                    continue;
                }
            }
        }
        tracing::debug!("SSE stream ended, cleaning up broadcast receiver");
    };

    Ok(Sse::new(stream).keep_alive(
        axum::response::sse::KeepAlive::new()
            .interval(std::time::Duration::from_secs(30))
            .text("keep-alive"),
    ))
}

/// Search tools
pub async fn search_tools(
    State(state): State<Arc<ServerState>>,
    _auth: RequireAuth,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Vec<String>>, ApiError> {
    let query = params
        .get("q")
        .map(|s| s.to_lowercase())
        .unwrap_or_default();
    const MAX_QUERY_LEN: usize = 256;
    if query.len() > MAX_QUERY_LEN {
        return Err(ApiError::BadRequest(format!(
            "Search query too long (max {} characters)",
            MAX_QUERY_LEN
        )));
    }

    let matching = state.search_tools(&query);

    Ok(Json(matching))
}

/// Tool detail response with description and usage
#[derive(Debug, Serialize)]
pub struct ToolDetailResponse {
    pub name: String,
    pub description: String,
    pub usage: String,
    pub enabled: bool,
    pub is_dangerous: bool,
}

/// Get tool details with usage information
pub async fn get_tool_detail(
    State(state): State<Arc<ServerState>>,
    _auth: RequireAuth,
    Path(name): Path<String>,
) -> Result<Json<ToolDetailResponse>, ApiError> {
    let status = state
        .get_tool_status(&name)
        .await
        .ok_or_else(|| ApiError::NotFound(format!("Tool '{}' not found", name)))?;

    // Generate usage information based on tool name
    let usage = generate_tool_usage(&name);

    Ok(Json(ToolDetailResponse {
        name: status.name,
        description: status.description,
        usage,
        enabled: status.enabled,
        is_dangerous: status.is_dangerous,
    }))
}

/// Generate usage information for a tool
fn generate_tool_usage(tool_name: &str) -> String {
    match tool_name {
        "Glob" => r#"Usage: List directory contents with enhanced filtering (max depth 10). Multi-pattern glob/regex matching (patterns use OR logic), exclude patterns, file type/size/time filters, sort order control, and symlink following. sort_by: name (default), type, size, modified - use modified with sort_order=desc to list newest files first. offset (default 0) skips matched entries after sorting; combine it with max_entries to page through large listings and read the [Next page] footer. Text output (default) renders a flat list when flatten=true (one path per line, directories end with '/') or a two-space indented tree otherwise, always ending with a [Summary: N files, M dirs, truncated: bool] footer; statistics and the structured entry list are only available via output_format="json" (legacy compat fallback). Not restricted to working directory.
Parameters: path, optional max_depth (default: 2, max: 10), optional include_hidden (default: false), optional pattern (glob e.g. *.rs), optional patterns (multiple glob patterns, OR logic), optional use_regex (default: false), optional case_sensitive (default: true), optional exclude_patterns (glob patterns to exclude), optional min_depth (default: 0), optional brief (only name/path/is_dir, default: true), optional file_types (file/dir/symlink), optional min_size/max_size (bytes), optional modified_after/modified_before (ISO 8601), optional sort_by (name/type/size/modified, default: name), optional sort_order (asc/desc, default: asc; modified+desc lists newest first), optional max_entries (default: 500), optional offset (skip the first N matched entries after sorting, default: 0), optional recurse_unmatched_dirs (default: false), optional flatten (default: false; recommended for text output), optional follow_symlinks (default: false), optional output_format (text/json, default: text; json is the legacy compat fallback)
Example: {"path": "/home/user", "pattern": "*.rs", "flatten": true} | {"path": "/home/user", "patterns": ["test_.*\\.rs"], "use_regex": true}"#.to_string(),
        "Read" => r#"Usage: Read a text file or image with format auto-detection. mode: auto (default), text, or media. Text mode: start_line is 1-based (default 1; negative reads from the end, e.g. -100, abs value cap 500), end_line is inclusive (default 500), line_numbers default true, highlight_line spotlights one displayed line, offset_chars is an alternative to start_line, and column_offset continues a line that the truncation footer reports as cut; max_chars defaults to 15000 and is capped at 500000; page through large files by adjusting start_line/end_line; output_format="json" restores the legacy JSON structure. Media mode: base64 image for vision models (BMP/TIFF/ICO auto-converted to PNG when decodable; SVG/AVIF/HEIC return conversion guidance instead of an image; single images over 8 MB are rejected with guidance). Batch mode via 'paths'. Not restricted to working directory.
Parameters: path (single file), optional paths (list for batch), optional mode (auto/text/media, default: auto), optional start_line (1-based, default: 1; 0 is invalid; negative values read from the end, abs value capped at 500), optional end_line (1-based INCLUSIVE, default: 500, must be >= start_line), optional offset_chars (character offset, alternative to start_line), optional max_chars (default: 15000), optional line_numbers (default: true), optional highlight_line (1-based, equals the displayed line number), optional output_format (text/json, default: text; json is the legacy compat fallback)
Example: {"path": "a.txt", "start_line": 1, "end_line": 100} | {"path": "a.txt", "start_line": -100} | {"paths": ["a.txt", "b.txt"]}"#.to_string(),
        "Grep" => r#"Usage: Search pattern in files with enhanced filtering (max depth 10). Supports regex (use_regex), whole-word, multiline modes. case_sensitive default: true. max_results plus offset page through large result sets (use offset=N to see more; a pagination hint is appended in text form). output_mode=count reports per-file match counts. Searches office documents (DOCX/PPTX/XLSX/PDF/IPYNB) text content (search_binary default: true). File filtering via glob (deprecated alias: file_pattern) / include / exclude patterns and max_file_size. Plain text output by default; output_format="json" returns the legacy pretty-JSON structure. Not restricted to working directory.
Parameters: path, pattern, optional glob (file filter, e.g. *.rs; file_pattern is a deprecated alias), optional include/exclude (glob pattern lists), optional use_regex (default: false), optional case_sensitive (default: true; false = case-insensitive), optional whole_word (default: false), optional multiline (default: false), optional max_depth (default: 5, max: 10), optional max_results (default: 20), optional offset (skip the first N matches, default: 0), optional context_lines (default: 3), optional output_mode (detailed/compact/location/brief/count, default: detailed), optional max_file_size (bytes, default: 1MB), optional search_binary (default: true), optional output_format (text/json, default: text; json is the legacy compat fallback)
Example: {"path": "/home/user/src", "pattern": "TODO", "use_regex": true, "context_lines": 3} | {"path": "/home/user/src", "pattern": "TODO", "offset": 20, "max_results": 10}"#.to_string(),
        "Edit" => r#"Usage: Edit one or more text files in a single batch. Text modes: string_replace (default), line_replace, insert, delete, patch. In string_replace the old_string is taken verbatim from the Read output view (LF line endings, even for CRLF files); occurrence: 1=first (default), 2=second, 0=all. line_replace/insert/delete use 1-based line numbers. Restricted to working directory; can create new files.
Parameters: operations (list of operations), each with path, mode, and mode-specific args.
string_replace: path, old_string, new_string, optional occurrence (1=first default, 0=all). Creates new file if not exists.
line_replace: path, start_line, end_line, new_string. Creates new file if not exists.
insert: path, start_line, new_string. Creates new file if not exists.
delete: path, start_line, end_line
patch: path, patch (unified diff string)
Example: {"operations": [{"path": "main.rs", "mode": "string_replace", "old_string": "fn old()", "new_string": "fn new()"}, {"path": "new.rs", "mode": "insert", "new_string": "fn main() {}"}]}"#.to_string(),
        "Write" => r#"Usage: Write text files in batch via 'files' (each item: path, content, mode). mode: new (default) creates the file and fails if it already exists, overwrite replaces existing content, append adds to the end - use 'overwrite' to update a file in place. Restricted to working directory.
Parameters: files (list), each with path, content, mode
Example: {"files": [{"path": "test.txt", "content": "Hello", "mode": "new"}]}"#.to_string(),
        "Office" => r##"Usage: Create, read, and edit Office documents (DOCX/PPTX/XLSX/PDF/IPYNB). operation=read extracts text/images/structure (read_mode (family-scoped): text|outline|images|with_images|comments|info|layouts|paragraph|search; outline lists DOCX paragraph/table indices or PPTX page/shape/notes indices; comments lists DOCX comments with author/date/anchor; info reports document properties and stats (docx/pptx/xlsx/ipynb) or PDF metadata; layouts lists the PPTX master/layout inventory; paragraph reads one DOCX paragraph by paragraph_index with its style/heading facts; search reports find_text matches with match_case/whole_word as paragraph_index or slide_index+shape_index plus position/context; sheet_name, image_dpi, image_format, password for encrypted PDFs, page_index to read a single page of a PDF); operation=create builds a new document (markdown/blocks/paragraphs/sheets/csv/slides/cells; slides take title/content/layout/elements/notes) - fails if the file exists; operation=create_from_template fills a template DOCX with markdown or blocks content; operation=insert/replace/delete/format/insert_table/insert_image edit DOCX/PPTX content and set_cell edits DOCX/XLSX cell values (blocks, format_options, table_options, image_options with the insertion-time rotation/crop/grayscale transform, end_text, shape_index; replace also needs find_text (shape_index only narrows the search); insert with location="placeholder" fills a p:ph placeholder named by element_type); operation=replace_text rewrites text (docx/pptx/xlsx); operation=add_slide/move_slide/set_notes/delete_slide manage PPTX slide structure (add_slide takes title/content like create, plus layout/elements/source_slide_index/notes; delete removes the shape addressed by shape_index or element_type+table_index, never the slide itself; set_notes replaces the whole notes text; chart_data replaces the data of an existing chart through operation=set_chart_data with slide_index+shape_index; the chart type and the series/point counts must match, and pie/doughnut/bubble accept a single series only; each series name becomes that series' title/legend text and the workbook header, and an optional series color writes its fill); operation=set_properties writes DOCX/PPTX document properties or PDF Info (creator/producer/creation_date/modification_date for PDF); operation=merge_documents merges DOCX files (merge_paths, page_breaks) and pdf_merge keeps the pages of 'path' and appends merge_paths after them; operation=pdf_delete_page/pdf_insert_image/pdf_insert_text/pdf_replace_text/pdf_merge/pdf_rotate_page/pdf_insert_page/pdf_move_page/pdf_extract_pages edit PDFs (password decrypts an encrypted input and the output is not encrypted; rotation, page_indices, output_path/output_dir, to_index with page_index or page_indices for pdf_move_page, pdf_insert_text position_x/position_y/font_size/color/font_file). All create/edit paths restricted to working directory; read paths unrestricted (same as Read). Parameters are scoped to their operation: passing one to an operation that does not consume it returns an explicit error. For cell-level ipynb editing use NotebookEdit.
Parameters: operation, path, optional file_type (docx/pptx/xlsx/pdf/ipynb; required for read/create/create_from_template)
read: optional read_mode (text/outline/images/with_images/comments/info/layouts/paragraph/search; outline = structure listing with paragraph/table/shape indices; comments = DOCX comment entries (author/date/anchor paragraph); info = document properties and stats (docx/pptx/xlsx/ipynb) or PDF document metadata; layouts = PPTX master/layout/placeholder inventory; paragraph = one DOCX paragraph by paragraph_index (style/heading facts); search = find_text matches with match_case/whole_word, occurrence (0 = all), reported as paragraph_index (docx) or slide_index+shape_index (pptx) with position/context), sheet_name, image_dpi (default: 150), image_format (png/jpg), password (encrypted PDF)
create: optional markdown, blocks (DOCX structured content; mutually exclusive with markdown), paragraphs, sheets, csv, slides (per slide: title/content/layout/elements/notes), cells, properties (author becomes the creator)
create_from_template: template_path + markdown or blocks
edit content: replace_text (old_string/new_string/occurrence), insert/replace/delete (find_text/location/end_text with markdown or blocks; location="placeholder" fills the PPTX p:ph named by element_type), format (format_type or format_options: text/paragraph/table/document/background), insert_table (markdown + table_options), insert_image (image_path/image_width/image_options: width/height/align plus the insertion-time rotation/crop/grayscale transform), set_cell (table_index/row_index/col_index/cell_text)
edit slides and documents: add_slide (layout/title/content/source_slide_index/elements/notes), move_slide (slide_index/to_index), set_notes (slide_index/notes; replaces the whole notes text), delete_slide (slide_index), delete (shape_index, or element_type+table_index, removes that shape and never the slide), set_chart_data (chart_data{categories,series} replaces the data of the existing chart at slide_index+shape_index; same structure only), set_properties (properties; PDF Info accepts title/author/subject/keywords/creator/producer/creation_date/modification_date), merge_documents (merge_paths/page_breaks)
edit PDF: pdf_delete_page/pdf_insert_image/pdf_insert_text/pdf_replace_text/pdf_merge/pdf_rotate_page/pdf_insert_page/pdf_move_page/pdf_extract_pages — password (encrypted input; the output is not encrypted), rotation (pdf_rotate_page), page_indices (pdf_delete_page/pdf_extract_pages), to_index (pdf_move_page), output_path/output_dir (pdf_extract_pages)
edit selectors: slide_index, shape_index (same p:spTree order read_mode=outline reports; replace also needs find_text, shape_index only narrows the search), page_index
Example: {"operation": "read", "file_type": "docx", "path": "report.docx", "read_mode": "outline"} | {"operation": "create", "file_type": "docx", "path": "out.docx", "markdown": "# Title"} | {"operation": "format", "file_type": "pptx", "path": "deck.pptx", "shape_index": 1, "format_options": {"text": {"bold": true}}} | {"operation": "merge_documents", "file_type": "docx", "path": "main.docx", "merge_paths": ["part1.docx"], "page_breaks": false} | {"operation": "set_cell", "file_type": "docx", "path": "report.docx", "table_index": 0, "row_index": 1, "col_index": 2, "cell_text": "reviewed"} | {"operation": "read", "file_type": "pdf", "path": "manual.pdf", "read_mode": "info", "password": "***"} | {"operation": "pdf_extract_pages", "file_type": "pdf", "path": "manual.pdf", "page_indices": [0, 2], "output_dir": "out"}"##.to_string(),
        "FileOps" => r#"Usage: Copy, move, delete, or rename one or more files concurrently. Supports dry_run preview and conflict_resolution (skip/overwrite/rename). Accepts a list of operations.
Parameters: operations (list of operations), each with action (copy/move/delete/rename), source, optional target, optional overwrite (default: false), optional dry_run, optional conflict_resolution
Example: {"operations": [{"action": "copy", "source": "a.txt", "target": "b.txt"}, {"action": "delete", "source": "file.txt"}]}"#.to_string(),
        "Git" => r#"Usage: Run git commands (status, diff, log, show, branch, tag, blame, init, add, commit, config, checkout, merge, reset, stash, remote, clone, fetch, pull, push) with or without a system git install: engine=auto (default) uses system git when available and falls back to the built-in libgit2 engine; engine=libgit2 or engine=system forces one engine. Reads use rev/path filters, max_count, format/stat/cached and blame line ranges; the system engine maps the same structured parameters (rev, cached, format, stat, context_lines, max_chars, all), and an unresolvable rev or path is an explicit error. Writes are opt-in (--git-allow-write / MCP_GIT_ALLOW_WRITE / config.json "git_allow_write") and always run on the built-in engine: init, add (paths/all), commit (message, all, author_name/author_email; completes an in-progress merge with both parents), branch and tag create/delete (name/create/delete/force/start_point), config (get/set repository-level user.name and user.email; core.autocrlf readable), checkout (target, create, start_point, force), merge (rev; sub_action start|continue|abort; a conflict keeps MERGE_HEAD and is finished by commit or merge continue), reset (rev, mode soft|mixed|hard), stash (sub_action list|push|pop|apply|show|drop; a conflicted pop keeps the stash entry for a later drop). Network actions are opt-in too (--git-allow-network / MCP_GIT_ALLOW_NETWORK / "git_allow_network") and accept only https remotes or local paths (fetch/pull/push local endpoints must be inside the working directory; clone sources may be any local path): clone (url/dest/branch), fetch, pull (remote/branch/ff_only), push (remote/refspecs/force), remote (add; listing remotes is a read action and stays enabled). Every https URL passes the SSRF check and, when git_allowed_hosts is set, the host allow-list; auth{username,password} credentials are never echoed. Read paths are unrestricted; write paths must stay inside the working directory.
Parameters: action (read: status/diff/log/show/branch/tag/blame/remote-list; write: init/add/commit/config/checkout/merge/reset/stash; network: clone/fetch/pull/push/remote-add), optional repo_path (default: working_dir), optional engine (auto/libgit2/system), optional rev (default: HEAD; merge target or reset target), optional target (checkout: branch name or revision), optional create/delete/force/start_point (branch, tag, checkout), optional mode (reset: soft/mixed/hard, default mixed), optional sub_action (merge: start/continue/abort; stash: list/push/pop/apply/show/drop; config: get/set), optional no_ff (merge: always create a merge commit), optional abort (deprecated alias for merge sub_action=abort), optional index (stash pop/apply: reinstate the index), optional path (file filter), optional max_count (log, default: 50, max: 1000), optional format (status: default/porcelain; log: oneline/medium), optional stat (diff/show diffstat), optional cached (diff staged vs HEAD), optional context_lines (diff, default: 3), optional max_chars (diff/show), optional all (branch list: include remotes, default true; add: stage everything; commit: stage tracked changes first), optional file_path/start_line/end_line (blame), optional name (branch/tag), optional initial_branch (init), optional paths (add), optional message (commit; annotated tag; merge/stash message), optional author_name/author_email (commit, annotated tag), optional key/value (config: repository-level user.name/user.email; core.autocrlf readable), optional timeout_secs (default: 30 read / 60 write / 300 network, max: 3600), optional url/dest/branch (clone), optional remote/branch/refspecs/ff_only (fetch/pull/push), optional auth {username, password} (https credentials, never echoed), optional options (requires engine=system)
Note (network): enable with --git-allow-network / MCP_GIT_ALLOW_NETWORK / "git_allow_network"; only https remotes and local paths are accepted (fetch/pull/push local endpoints must be inside the working directory; clone sources may be any local path); every https URL passes the SSRF check and, when git_allowed_hosts is set, the host allow-list
Example: {"action": "status", "engine": "libgit2"} | {"action": "checkout", "target": "main"} | {"action": "merge", "rev": "feature"} | {"action": "clone", "url": "https://example.com/repo.git", "dest": "repo"} | {"action": "push", "remote": "origin"}"#.to_string(),
        "Bash" =>r#"Usage: Execute shell commands (cmd/powershell/pwsh on Windows; sh/bash/zsh on Unix). Disabled by default (enabled by the coding, system_admin and full_power presets). Prefer dedicated tools first: cat/head/tail -> Read, sed -> Edit, echo > file -> Write, find -> Glob, grep -> Grep. Synchronous runs obey timeout (default 30, max 300); when that timeout elapses the command is not killed - it is converted into a background command tracked by Monitor. In async_mode the timeout is a watchdog: it kills the process tree, but output produced before the timeout is preserved and the final state reads "timed out (killed by the timeout watchdog)"; set async_mode=true and poll the Monitor tool (completion is never pushed automatically); disable_timeout=true applies no process timeout (async_mode only) and exempts the state from idle cleanup. Unknown shell names are rejected (the error lists the supported values); description labels a background task in Monitor responses. max_output_chars (default 50000) caps output. Supports stdin, env vars, custom shell path, and working_dir/cwd.
Parameters: command, optional cwd, optional timeout, optional shell (cmd/powershell/pwsh on Windows; sh/bash/zsh on Unix), optional shell_path (custom executable path), optional shell_arg (custom argument, e.g., -Command, /C), optional stdin, optional max_output_chars, optional async_mode (default: false), optional description (background task label echoed by Monitor), optional disable_timeout (async_mode only: no process timeout + state exempt from idle cleanup)
Example: {"command": "ls -la", "cwd": "/home/user"} | {"command": "npm run build", "async_mode": true, "description": "build watcher"}"#.to_string(),
        "SystemInfo" => r#"Usage: Get system information including processes. Use 'sections' to select sections: system, cpu, memory, disks, network, temperature, processes.
Parameters: optional sections (list: "system", "cpu", "memory", "disks", "network", "temperature", "processes"; unknown names are rejected with the valid list). The core block (os/cpu/memory/swap/uptime) is always returned; system/cpu/memory are accepted names for it, disks/network/temperature/processes select the optional heavy blocks
Example: {} | {"sections": ["cpu", "memory", "processes"]}"#.to_string(),
        "ExecutePython" => r#"Usage: Execute Python code or a .py script in an embedded RustPython interpreter (no CPython dependency). Provide exactly one of code (max 10000 characters) or script_path (a .py file, max 1 MiB, executed as __main__); args become sys.argv[1:] (sys.argv[0] is the script path or "-c"); stdin feeds sys.stdin (empty by default, so input() raises EOFError). timeout is in seconds (default 30, clamped to 1-300); the deprecated timeout_ms alias is still accepted and timeout wins. working_dir must stay inside the server working directory and becomes the interpreter working directory (relative paths and os.chdir are confined to it); env adds per-call variables and os.environ is an interpreter-local overlay that never modifies the server process. Assign __result to return a value (code mode also evaluates a trailing expression); returns mode/result/stdout/stderr/exit_code, with stdout and stderr each truncated at max_output_chars (default 50000). All Python standard library modules plus 48 bundled third-party pure-Python distribution packages are frozen into the binary; requests works out of the box (the interpreter's own materialized CA bundle is readable as a read-only asset, while writes stay confined to the working directory); in sandbox mode (no filesystem access) every bundled package works except anyio, aiofiles, loguru and dotenv, which need filesystem access enabled. The process working directory and environment are never modified.
Parameters: exactly one of code (max 10000 characters) or script_path (.py file, max 1 MiB, run as __main__), optional args (sys.argv[1:]; sys.argv[0] = script path or "-c"), optional stdin (sys.stdin; empty by default so input() raises EOFError), optional timeout (seconds, default 30, max 300; the deprecated timeout_ms alias is still accepted and timeout wins), optional working_dir (must stay inside the server working directory; relative paths and os.chdir are confined to it), optional env (per-call variables; os.environ is an interpreter-local overlay that never modifies the server process), optional max_output_chars (default 50000, applies to stdout and stderr each)
Assign __result to return a value (code mode also evaluates a trailing expression); returns mode/result/stdout/stderr/exit_code. All Python standard library modules plus 48 bundled third-party pure-Python distribution packages are frozen into the binary; requests works out of the box (the interpreter's own materialized CA bundle is readable as a read-only asset, while writes stay confined to the working directory); in sandbox mode (no filesystem access) every bundled package works except anyio, aiofiles, loguru and dotenv, which need filesystem access enabled.
Example: {"code": "import math\n__result = math.pi * 2"} | {"script_path": "tools/report.py", "args": ["--today"], "timeout": 60}"#.to_string(),
        "Archive" => r#"Usage: Create, extract, list, or append archives. Formats: zip (deflate/zstd/bzip2/none compression + AES-256 create/extract), 7z (LZMA2 create + AES-256; extract/list; no append), tar, tar.gz/tgz, tar.zst, tar.xz, tar.bz2, and single-file gz/xz/bz2/zst streams (append works for zip and the tar family; single-file streams are rejected). Extract supports include filtering and overwrite=false; list supports list_limit; create supports exclude patterns and a size budget; operations time out after 600s (timeout_secs, 0 = no timeout). 7z header encryption is best-effort: small archives may keep a plaintext header (entry names/sizes readable without a password; contents stay AES-256 encrypted). Not supported: RAR, ISO, CAB, multi-volume archives, tar-family encryption. Restricted to working directory.
Parameters: operation (create/extract/list/append), archive_path, optional format (auto-detect by default for extract/list/append; create defaults to zip), optional source_paths (create/append), optional destination (extract), optional compression_level 1-9 (default: 6), optional compression_method (zip create only: deflate/zstd/bzip2/none), optional password (zip AES-256 create/extract/append; 7z AES-256 create/extract/list - header-encrypted 7z requires it; 7z header encryption is best-effort, small archives may keep a plaintext header so names/sizes can be read without the password while contents stay AES-256 encrypted), optional include (extract glob filter), optional overwrite (extract, default: true), optional list_limit (list, default: 1000), optional exclude (create glob filter), optional max_uncompressed/max_entries (limits; max_uncompressed is also the create size budget), optional max_compression_ratio (extract ratio-gate override, default: 100; 0 = no ratio limit), optional timeout_secs (default: 600; 0 = no timeout)
Example: {"operation": "create", "archive_path": "backup.7z", "format": "7z", "source_paths": ["src"], "password": "secret"} | {"operation": "extract", "archive_path": "backup.tar.gz", "destination": "./extracted", "include": ["*.txt"], "overwrite": false}"#.to_string(),
        "Diff" => r#"Usage: Compare text, files, or directories. Output formats: unified (standard @@ hunks, default), inline_unified (compact inline), side_by_side, summary, inline (word-level). Supports git_diff_file, ignore_blank_lines, and configurable context_lines. Compares against HEAD.
Parameters: operation (compare_text/compare_files/directory_diff/git_diff_file), optional old_text/new_text (for compare_text), optional old_path/new_path (for compare_files/directory_diff), optional file_path (for git_diff_file), optional output_format (unified/side_by_side/summary/inline, default: unified), optional context_lines (default: 3), optional ignore_whitespace (default: false), optional ignore_blank_lines, optional word_level (default: true), optional max_output_lines (default: 500)
Example: {"operation": "compare_text", "old_text": "foo\nbar", "new_text": "foo\nbaz"} | {"operation": "git_diff_file", "file_path": "src/main.rs"}"#.to_string(),
        "NoteStorage" => r#"Usage: The AI assistant's short-term memory scratchpad. Creates, lists, reads, updates, deletes, searches, and appends notes. Supports export to JSON and import from JSON (import restores title/content/tags/category only: exported ids and timestamps are not preserved). Notes are stored only in memory and auto-expire after 30 minutes of inactivity.
Parameters: operation (create/list/read/update/delete/search/append/export/import), optional id (for read/update/delete/append), optional title/content/tags/category (for create/update), optional tag_filter/category (for list), optional query (for search), optional append_content (for append), optional notes_data (for import)
Max 100 notes, max 50,000 chars per note.
Example: {"operation": "create", "title": "User prefers dark mode", "content": "...", "tags": ["preference"], "category": "user_prefs"} | {"operation": "search", "query": "preference"}"#.to_string(),
        "Task" => r#"Usage: Task management with CRUD operations. Use 'operation' parameter: create, list, get, update, delete.
Parameters: operation (create/list/get/update/delete), optional title (max 200 chars, required for create), optional description (max 5000 chars), optional priority (low/medium/high, default: medium), optional tags (max 5, each max 50 chars; over-limit input is an explicit error, not a silent truncation), optional id (required for get/update/delete), optional status (pending/in_progress/completed), optional status_filter/priority_filter/tag_filter (for list), optional sort_by (created/priority/status)
create: requires title, returns task with id and status "pending"
list: returns { tasks: [...], total_count }
update: requires id, returns updated task; add_tags/remove_tags apply removals first, and an overflow (more than 5 tags) is an explicit error instead of a silent drop
delete: requires id, returns { deleted: true, id }
Example: {"operation": "create", "title": "Implement login", "priority": "high", "tags": ["backend"]} | {"operation": "list", "status_filter": "pending"}"#.to_string(),
        "WebSearch" => r#"Usage: Search the web through the configured backend: duckduckgo (default) or moonshot (remote API; any failure falls back to DuckDuckGo). The response includes a provider field naming the backend that served the results. Optional region/language filters apply to the DuckDuckGo backend only. Returns JSON results with title, URL, and snippet (plus optional date and site_name); snippets are short summaries, not full page content. To read a full page, call WebFetch on the few URLs you actually need. When you rely on a result, cite it inline as a markdown link [title](url).
Parameters: query (required, max 500 chars), optional num_results (1-20, default: 10), optional region (DuckDuckGo backend only, e.g. us-en), optional language (DuckDuckGo backend only, e.g. zh-CN)
Output: { results: [{ title, url, snippet, date?, site_name? }], query, total_results, provider, note? } — note is a top-level field: "No search results found." when empty, else the citation reminder "When you rely on a result, cite it inline as a markdown link [title](url)"
Example: {"query": "Rust programming language", "num_results": 5}"#.to_string(),
        "AskUser" => r#"Usage: Ask the user a question with optional timeout and default_value. Supports multi-choice options via MCP elicitation. Requires client elicitation support: clients that do not declare the elicitation.form capability fail immediately.
Parameters: question (required, max 1000 chars), optional options (list of strings, max 10), optional timeout_sec (default: 120, max: 600), optional default_value
Output: { question, response, selected_option (if options provided) }
Example: {"question": "Which file should I edit?", "options": ["src/main.rs", "src/lib.rs"]}"#.to_string(),
        "WebFetch" => r#"Usage: Fetch content from a public http/https URL with extract_mode: text (default; text/plain and text/markdown responses are returned verbatim, other pages are reduced to their main article text, falling back to a whole-page plain-text rendition when no article is found or the content is not HTML), html (raw), or markdown (converted). Redirects (301/302/303/307/308) are followed for up to 5 hops; every hop is re-validated against the same public-address rules and re-pinned before the request is sent, so a redirect may downgrade https to http but can never reach a private, loopback, or non-http(s) target. Only public http/https addresses are accepted; pages behind a login or requiring JavaScript may return a login page or incomplete content (an empty extraction result reports that the page may require JavaScript). The response reports the final URL when redirects lead to a different address. Very large pages may be truncated (max_chars), rejected above a 50 MB response, or skip article extraction above 8 MB (the whole-page fallback then applies).
Parameters: url (required), optional max_chars (default: 50000, max: 100000), optional extract_mode (text/html/markdown, default: text)
Output: { url, title, text_content, content_length, encoding, final_url? }
Example: {"url": "https://example.com", "max_chars": 10000}"#.to_string(),
        "NotebookEdit" => r#"Usage: Read, write, and edit Jupyter .ipynb notebook files. Operations: read, write, add_cell, edit_cell, delete_cell.
Parameters: path, operation (read/write/add_cell/edit_cell/delete_cell), optional cells (for write), optional cell_id/cell_index (for edit_cell/delete_cell), optional new_cell (for add_cell), optional content (for edit_cell), optional cell_type (code/markdown)
Example: {"path": "notebook.ipynb", "operation": "read"} | {"path": "notebook.ipynb", "operation": "add_cell", "new_cell": {"cell_type": "code", "source": "print('hello')"}}"#.to_string(),
        "Monitor" => r#"Usage: Monitor long-running Bash commands started with async=true. Operations: stream, wait, signal. On Windows a signal (terminate, kill, or interrupt) force-terminates the process tree (taskkill /T /F); signalling fails with an error when no process id was recorded or the signal name is unknown; signalling a command that has already completed reports its final state without sending a signal.
Parameters: command_id (required, returned by Bash tool when executed with async=true), optional operation (stream/wait/signal, default: wait), optional timeout (seconds, default: 60 for wait, 30 for stream), optional signal (terminate/kill/interrupt, for signal operation), optional max_lines (stream mode, default: 100)
stream: returns real-time output chunks as they become available; for a command that already finished it returns the buffered output plus the terminal state immediately instead of blocking for the caller timeout
wait: blocks until command completes, returns final output and exit code
signal: sends a signal to the running process tree; on Windows terminate/kill/interrupt all force-terminate it (taskkill /T /F), and the call fails with an error when no process id was recorded or the signal name is unknown; signalling a command that has already completed reports its final state without sending a signal
Example: {"command_id": "abc123", "operation": "stream"} | {"command_id": "abc123", "operation": "signal", "signal": "terminate"}"#.to_string(),
        _ => "No usage information available.".to_string(),
    }
}

/// System metrics response
#[derive(Debug, Serialize)]
pub struct SystemMetricsResponse {
    pub cpu_percent: f32,
    pub memory_total: u64,
    pub memory_used: u64,
    pub memory_percent: f32,
    pub cpu_cores: usize,
    pub uptime_seconds: u64,
    pub load_average: Option<[f64; 3]>,
    pub process_count: usize,
}

/// Get current system metrics
pub async fn get_system_metrics(
    State(state): State<Arc<ServerState>>,
    _auth: RequireAuth,
) -> Result<Json<SystemMetricsResponse>, ApiError> {
    let metrics = state.collect_metrics().await.map_err(|e| {
        tracing::error!("Failed to collect system metrics: {}", e);
        ApiError::InternalServerError(format!("Failed to collect system metrics: {}", e))
    })?;

    let load_average = if cfg!(target_os = "windows") {
        None
    } else {
        Some(metrics.load_average)
    };

    Ok(Json(SystemMetricsResponse {
        cpu_percent: metrics.cpu_percent,
        memory_total: metrics.memory_total,
        memory_used: metrics.memory_used,
        memory_percent: metrics.memory_percent,
        cpu_cores: metrics.cpu_cores,
        uptime_seconds: metrics.uptime_seconds,
        load_average,
        process_count: metrics.process_count,
    }))
}

/// Version information response (reduced fields to avoid leaking build metadata)
#[derive(Debug, Serialize)]
pub struct VersionResponse {
    pub name: String,
    pub version: String,
    pub description: String,
}

/// Get server version information
pub async fn get_version() -> Json<VersionResponse> {
    Json(VersionResponse {
        name: env!("CARGO_PKG_NAME").to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        description: env!("CARGO_PKG_DESCRIPTION").to_string(),
    })
}

/// Get all tool presets
pub async fn get_tool_presets(_auth: RequireAuth) -> Json<Vec<PresetResponse>> {
    let presets = get_all_presets()
        .iter()
        .map(|p| PresetResponse {
            name: p.name.clone(),
            description: p.description.clone(),
            tool_count: p.tools_enabled.len(),
        })
        .collect();
    Json(presets)
}

/// Apply a tool preset
pub async fn apply_tool_preset(
    State(state): State<Arc<ServerState>>,
    _auth: RequireAuth,
    Path(name): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state
        .apply_preset(&name)
        .await
        .map_err(ApiError::NotFound)?;

    // Persist preset and resulting disable_tools to config
    {
        let disabled = state.collect_disabled_tools();
        state
            .update_config(|config| {
                config.preset = name.clone();
                config.disable_tools = disabled;
            })
            .await;
        if let Err(e) = state.save_config().await {
            tracing::error!("Failed to persist config: {}", e);
            return Err(ApiError::InternalServerError(format!(
                "Preset applied but failed to persist: {}",
                e
            )));
        }
    }

    Ok(Json(serde_json::json!({
        "success": true,
        "preset": name
    })))
}

/// Get current active preset
pub async fn get_current_preset(
    State(state): State<Arc<ServerState>>,
    _auth: RequireAuth,
) -> Json<serde_json::Value> {
    let preset = state.get_current_preset().await;
    Json(serde_json::json!({
        "success": true,
        "preset": preset
    }))
}

/// Batch enable/disable tools
pub async fn batch_enable_tools(
    State(state): State<Arc<ServerState>>,
    _auth: RequireAuth,
    Json(request): Json<BatchEnableToolsRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    const MAX_BATCH_SIZE: usize = 100;
    if request.tools.len() > MAX_BATCH_SIZE {
        return Err(ApiError::BadRequest(format!(
            "Batch size exceeds maximum of {}",
            MAX_BATCH_SIZE
        )));
    }

    let mut changed = Vec::new();
    let mut failed = Vec::new();
    for tool_name in &request.tools {
        match state.set_tool_enabled(tool_name, request.enabled).await {
            Ok(()) => changed.push(tool_name.clone()),
            Err(e) => failed.push((tool_name.clone(), e)),
        }
    }

    // Persist resulting disable_tools to config
    if !changed.is_empty() {
        state
            .update_config(|config| {
                if request.enabled {
                    config.disable_tools.retain(|t| !changed.contains(t));
                } else {
                    for tool_name in &changed {
                        if !config.disable_tools.contains(tool_name) {
                            config.disable_tools.push(tool_name.clone());
                        }
                    }
                }
            })
            .await;
        if let Err(e) = state.save_config().await {
            tracing::error!("Failed to persist config: {}", e);
            return Err(ApiError::InternalServerError(format!(
                "Batch updated but failed to persist: {}",
                e
            )));
        }
    }

    Ok(Json(serde_json::json!({
        "success": true,
        "enabled": request.enabled,
        "changed": changed,
        "failed": failed
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试态 `save_config()` 的目标路径（`current_exe()` = `target/debug/deps/<test>.exe`）。
    fn test_persist_path() -> std::path::PathBuf {
        std::env::current_exe()
            .expect("test binary path")
            .parent()
            .expect("test binary parent directory")
            .join("config.json")
    }

    #[tokio::test]
    async fn test_update_config_ignores_unknown_transport_key() {
        // Persisting config would write `target/debug/deps/config.json` (see
        // SKIP_CONFIG_PERSIST), so short-circuit it and verify the file is left
        // untouched — it may exist from pre-hardening runs, hence before/after
        // comparison instead of an existence check. The flag intentionally stays
        // set afterwards: this is the only test reaching the persistence step.
        SKIP_CONFIG_PERSIST.store(true, std::sync::atomic::Ordering::Relaxed);
        let persist_path = test_persist_path();
        let before = std::fs::read(&persist_path).ok();

        let state = ServerState::new(crate::config::AppConfig::create_test_config());

        // The removed `mcp_transport` key is no longer part of the request
        // schema; legacy clients still sending it are accepted and ignored —
        // no change is reported and no restart is required.
        let legacy: UpdateConfigRequest = serde_json::from_value(serde_json::json!({
            "mcp_transport": "http",
        }))
        .expect("unknown mcp_transport key must not fail deserialization");
        let response = match update_config(State(state.clone()), RequireAuth, Json(legacy)).await {
            Ok(response) => response,
            Err(_) => panic!("unknown mcp_transport key must be accepted"),
        };
        assert_eq!(
            response.0.get("restart_required").and_then(|v| v.as_bool()),
            Some(false),
            "ignored mcp_transport must not require a restart: {:?}",
            response.0
        );
        assert_eq!(
            response
                .0
                .get("changes")
                .and_then(|v| v.as_array())
                .map(|changes| changes.len()),
            Some(0),
            "ignored mcp_transport must not be reported as a change: {:?}",
            response.0
        );

        // GET /api/v1/config exposes exactly the remaining fields — the removed
        // key must not reappear in the response payload.
        let body = serde_json::to_value(get_config(State(state)).await.0)
            .expect("ConfigResponse must serialize");
        let keys: std::collections::BTreeSet<&str> = body
            .as_object()
            .expect("ConfigResponse must serialize to an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert!(
            !keys.contains("mcp_transport"),
            "GET /api/v1/config must not expose the removed key: {body}"
        );
        assert_eq!(
            keys,
            [
                "webui_host",
                "webui_port",
                "mcp_host",
                "mcp_port",
                "max_concurrency",
                "working_dir",
                "log_level"
            ]
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>(),
            "unexpected ConfigResponse key set: {body}"
        );

        // The short-circuited persistence must not have touched the file at all.
        assert_eq!(
            std::fs::read(&persist_path).ok(),
            before,
            "inline test must not write {}",
            persist_path.display()
        );
    }
}

use rust_mcp_server::config::AppConfig;
use rust_mcp_server::mcp::state::{ServerState, StatusUpdate};
use rust_mcp_server::{mcp, web};

use tokio::sync::broadcast;
use tracing::{error, info, Level};
use tracing_subscriber::{
    fmt, layer::SubscriberExt, reload, util::SubscriberInitExt, EnvFilter, Registry,
};

#[cfg(unix)]
use tokio::signal::unix::{signal, SignalKind};
#[cfg(windows)]
use tokio::signal::windows::{ctrl_close, ctrl_shutdown};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // PDF creation font injection (r6-pdf-cd, plan §5.4): pdfrs only reads the
    // font path from `PDFRS_UNICODE_FONT_PATH`. Set it exactly once here, at
    // the very start of the `main` body — before any `tokio::spawn`, server
    // task or child process can observe the environment.
    rust_mcp_server::utils::pdf_create::init_creation_font_env();

    // Parse command line arguments
    let config = AppConfig::parse_args();

    // PDF page rendering engine policy (`auto` | `pdfium` | `legacy`); read once
    // here because `legacy` is the field escape hatch for PDFium troubles.
    rust_mcp_server::utils::pdfium::set_render_engine(
        config.pdf_render_engine.as_deref().unwrap_or("auto"),
    );

    // The status channel must exist before logging is initialized so the log
    // layer can forward this crate's events into the WebUI SSE stream.
    let (status_tx, _) = broadcast::channel(100);

    // Initialize logging
    let reload_handle = init_logging(&config.log_level, Some(status_tx.clone()));

    info!("Starting Rust MCP Server v{}", env!("CARGO_PKG_VERSION"));
    info!("Configuration: {}", config.to_log_string());

    // Create shared state
    let state = ServerState::with_status_tx(config.clone(), status_tx);

    // Start periodic cleanup of expired async commands (every 60s, expire after 300s)
    rust_mcp_server::utils::async_command::AsyncCommandManager::start_periodic_cleanup(60, 300);

    // Output snapshots: remove leftovers from previous runs (judged by file
    // mtime, since they are absent from this process's registry), then start
    // an independent 60s sweeper for the in-registry TTL (30 min).
    //
    // The orphan scan is best-effort cleanup whose cost grows with the temp
    // directory (many files, or a remote/slow temp dir), so it runs on the
    // blocking pool instead of delaying the servers from listening.
    tokio::spawn(async move {
        let orphans = tokio::task::spawn_blocking(
            rust_mcp_server::utils::temp::OutputSnapshotStore::sweep_orphans,
        )
        .await
        .unwrap_or(0);
        if orphans > 0 {
            info!(
                "Removed {} expired output snapshot file(s) left from previous runs",
                orphans
            );
        }
    });
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            let removed = rust_mcp_server::utils::temp::OutputSnapshotStore::sweep_expired(
                std::time::Instant::now(),
            );
            if removed > 0 {
                info!("Removed {} expired output snapshot(s)", removed);
            }
        }
    });

    if let Some(handle) = reload_handle {
        state.set_log_reload_handle(Some(handle)).await;
    }

    // Start WebUI server if not disabled
    let web_cancel = tokio_util::sync::CancellationToken::new();
    let web_handle = if !config.disable_webui {
        let state = state.clone();
        let bind_addr = config.webui_bind_addr();
        let cancel = web_cancel.clone();

        info!("Starting WebUI server on http://{}", bind_addr);

        Some(tokio::spawn(async move {
            if let Err(e) = web::start_web_server(state, bind_addr, cancel).await {
                error!("WebUI server error: {}", e);
            }
        }))
    } else {
        info!("WebUI is disabled");
        None
    };

    // Start MCP server
    let mcp_cancel = tokio_util::sync::CancellationToken::new();
    // Captured before the config is moved into the task so that a failed startup
    // can still name the component and the address it failed on.
    let mcp_bind_addr = config.mcp_bind_addr();
    let mut mcp_handle = {
        let state = state.clone();
        let config = config.clone();
        let cancel = mcp_cancel.clone();

        tokio::spawn(async move {
            // Initialize tools
            let tools = mcp::tools::get_all_tools();
            let tool_count = tools.len();
            state.init_tools(tools).await;

            // Apply default preset on startup
            if config.preset != "none" {
                if let Err(e) = state.apply_preset(&config.preset).await {
                    error!("Failed to apply preset '{}': {}", config.preset, e);
                } else {
                    info!("Applied preset '{}' on startup", config.preset);
                }
            }

            info!("Starting MCP server with {} tools", tool_count);

            // Start MCP service. The error is returned to main so that a startup
            // failure (e.g. a taken port) is reported once, with the component and
            // the address, and turns into a non-zero exit instead of a panic.
            mcp::start_server(state, config, cancel).await
        })
    };

    // Set up platform-specific shutdown signal handlers
    #[cfg(unix)]
    let mut sigterm = signal(SignalKind::terminate())?;
    #[cfg(windows)]
    let mut ctrl_close = ctrl_close()?;
    #[cfg(windows)]
    let mut ctrl_shutdown = ctrl_shutdown()?;

    // Build signal futures for tokio::select! (cross-platform compatible)
    #[cfg(unix)]
    let sigterm_fut = sigterm.recv();
    #[cfg(not(unix))]
    let sigterm_fut = std::future::pending::<()>();

    #[cfg(windows)]
    let ctrl_close_fut = ctrl_close.recv();
    #[cfg(not(windows))]
    let ctrl_close_fut = std::future::pending::<()>();

    #[cfg(windows)]
    let ctrl_shutdown_fut = ctrl_shutdown.recv();
    #[cfg(not(windows))]
    let ctrl_shutdown_fut = std::future::pending::<()>();

    // Wait for shutdown signal or Ctrl+C.
    // Note: signal handlers are also present in mcp/mod.rs:138 for axum graceful shutdown.
    // Both handlers are intentional: this one shuts down the main task orchestration,
    // while mcp/mod.rs ensures the axum server stops gracefully and cancels its token.
    //
    // `mcp_task_exited` records that the JoinHandle result was already consumed by
    // this select: polling the same handle again below would panic with
    // "JoinHandle polled after completion" (e.g. when the MCP task dies on a bind
    // failure right after startup).
    let mut mcp_task_exited = false;
    let mut mcp_failed = false;
    tokio::select! {
        biased;
        _ = tokio::signal::ctrl_c() => {
            info!("Received shutdown signal (Ctrl+C)");
        }
        _ = sigterm_fut => {
            info!("Received shutdown signal (SIGTERM)");
        }
        _ = ctrl_close_fut => {
            info!("Received shutdown signal (CTRL_CLOSE_EVENT)");
        }
        _ = ctrl_shutdown_fut => {
            info!("Received shutdown signal (CTRL_SHUTDOWN_EVENT)");
        }
        result = &mut mcp_handle => {
            mcp_task_exited = true;
            match result {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    mcp_failed = true;
                    error!("MCP server error on {}: {}", mcp_bind_addr, e);
                }
                Err(e) => {
                    mcp_failed = true;
                    error!("MCP server task error: {}", e);
                }
            }
            info!("MCP server task exited, initiating shutdown");
        }
    }

    // Graceful shutdown
    info!("Shutting down...");

    // Clean up.
    // set_mcp_running(false) is also called in mcp/mod.rs:143 when the axum server exits.
    // This duplicate call here is intentional as a safety net in case the server exits
    // without reaching the normal shutdown path (e.g., panic in the mcp_handle task).
    state.set_mcp_running(false).await;
    state.stop_pending_cleanup();

    // Graceful shutdown: signal the WebUI and MCP servers to stop
    web_cancel.cancel();
    mcp_cancel.cancel();

    let shutdown_timeout = tokio::time::Duration::from_millis(300);
    if let Some(mut web_handle) = web_handle {
        match tokio::time::timeout(shutdown_timeout, &mut web_handle).await {
            Ok(Ok(())) => info!("WebUI server shut down gracefully"),
            Ok(Err(e)) => error!("WebUI server error during shutdown: {}", e),
            Err(_) => {
                info!("WebUI server shutdown timed out, aborting task");
                web_handle.abort();
            }
        }
    }
    // Poll the MCP handle only if its result was not already consumed by the
    // select above: a completed JoinHandle must not be polled twice.
    if !mcp_task_exited {
        match tokio::time::timeout(shutdown_timeout, &mut mcp_handle).await {
            Ok(Ok(Ok(()))) => info!("MCP server shut down gracefully"),
            Ok(Ok(Err(e))) => error!("MCP server error during shutdown: {}", e),
            Ok(Err(e)) => error!("MCP server task error during shutdown: {}", e),
            Err(_) => {
                info!("MCP server shutdown timed out, aborting task");
                mcp_handle.abort();
            }
        }
    }

    info!("Shutdown complete");

    if mcp_failed {
        // The MCP service failed (startup or task panic): exit non-zero so the
        // failure is visible to the caller instead of looking like a clean stop.
        std::process::exit(1);
    }

    std::process::exit(0);
}

/// Initialize logging with the specified level.
///
/// When `status_tx` is provided, this crate's INFO-and-above events are also
/// forwarded to the WebUI SSE stream (see `web::log_bridge`).
fn init_logging(
    log_level: &str,
    status_tx: Option<broadcast::Sender<StatusUpdate>>,
) -> Option<reload::Handle<EnvFilter, Registry>> {
    let level = match log_level.to_lowercase().as_str() {
        "trace" => Level::TRACE,
        "debug" => Level::DEBUG,
        "info" => Level::INFO,
        "warn" => Level::WARN,
        "error" => Level::ERROR,
        _ => Level::INFO,
    };

    let env_filter = EnvFilter::builder()
        .with_default_directive(level.into())
        .from_env_lossy()
        .add_directive("hyper=warn".parse().unwrap())
        .add_directive("reqwest=warn".parse().unwrap())
        .add_directive("lopdf=error".parse().unwrap());

    let (env_filter, reload_handle) = reload::Layer::new(env_filter);

    let fmt_layer = fmt::layer()
        .with_target(false)
        .with_level(true)
        .with_thread_ids(false)
        .with_thread_names(false);

    // `None` (WebUI log bridge disabled) is a no-op layer.
    let sse_log_layer = status_tx.map(web::log_bridge::SseLogLayer::new);

    tracing_subscriber::registry()
        .with(env_filter)
        .with(fmt_layer)
        .with(sse_log_layer)
        .init();

    Some(reload_handle)
}

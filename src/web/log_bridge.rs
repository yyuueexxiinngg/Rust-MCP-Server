//! Bridge from the `tracing` logging stack to the WebUI SSE status stream.
//!
//! Events emitted by this crate at INFO level or above are converted into
//! [`StatusUpdate::Log`] and pushed into the broadcast channel that feeds
//! `/api/v1/events`, so the WebUI terminal panel shows real server logs.

use crate::mcp::state::StatusUpdate;
use std::fmt;
use tokio::sync::broadcast;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer};

/// Maximum number of characters kept per forwarded log message.
pub const MAX_MESSAGE_CHARS: usize = 512;

/// `tracing` target prefix of this crate (`rust_mcp_server::…`).
const TARGET_PREFIX: &str = "rust_mcp_server";

/// `tracing` layer forwarding this crate's INFO-and-above events to the WebUI.
pub struct SseLogLayer {
    status_tx: broadcast::Sender<StatusUpdate>,
}

impl SseLogLayer {
    /// Create a layer forwarding into the given status broadcast channel.
    pub fn new(status_tx: broadcast::Sender<StatusUpdate>) -> Self {
        Self { status_tx }
    }
}

impl<S: Subscriber> Layer<S> for SseLogLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let metadata = event.metadata();
        let message = event_message(event);
        if let Some(update) = event_to_log(metadata.target(), *metadata.level(), &message) {
            // A channel without receivers (or with lagging ones) must never
            // block or panic the emitting thread. `send` itself does not log,
            // so there is no recursion back into this layer.
            let _ = self.status_tx.send(update);
        }
    }
}

/// Decide whether an event becomes a WebUI log line, truncating the message.
///
/// Returns `None` for foreign targets, levels below INFO (DEBUG/TRACE), and
/// blank messages.
pub fn event_to_log(target: &str, level: Level, message: &str) -> Option<StatusUpdate> {
    if !target.starts_with(TARGET_PREFIX) {
        return None;
    }
    // `tracing::Level` ordering is severity-descending:
    // ERROR < WARN < INFO < DEBUG < TRACE, so "INFO and above" means `<= INFO`.
    if level > Level::INFO {
        return None;
    }
    let message = message.trim();
    if message.is_empty() {
        return None;
    }
    Some(StatusUpdate::Log {
        level: level.as_str().to_lowercase(),
        // Truncate by characters, never by bytes: byte slicing would panic on
        // multi-byte characters (the layer runs on the emitting thread).
        message: message.chars().take(MAX_MESSAGE_CHARS).collect(),
    })
}

/// Extract the `message` field of an event.
fn event_message(event: &Event<'_>) -> String {
    let mut visitor = MessageVisitor { message: None };
    event.record(&mut visitor);
    visitor.message.unwrap_or_default()
}

/// Visitor collecting the `message` field.
struct MessageVisitor {
    message: Option<String>,
}

impl Visit for MessageVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" && self.message.is_none() {
            self.message = Some(value.to_string());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" && self.message.is_none() {
            // Message values are `format_args!` payloads whose `Debug` output is
            // the plain display text, so no quote stripping is needed.
            self.message = Some(format!("{:?}", value));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::layer::SubscriberExt;

    fn log_fields(update: &StatusUpdate) -> (String, String) {
        match update {
            StatusUpdate::Log { level, message } => (level.clone(), message.clone()),
            other => panic!("expected StatusUpdate::Log, got {:?}", other),
        }
    }

    #[test]
    fn event_to_log_only_accepts_this_crate_targets() {
        let update = event_to_log("rust_mcp_server::web::handlers", Level::INFO, "m").unwrap();
        let (level, message) = log_fields(&update);
        assert_eq!(level, "info");
        assert_eq!(message, "m");

        assert!(event_to_log("rust_mcp_server", Level::WARN, "m").is_some());
        assert!(event_to_log("hyper::proto::h1", Level::INFO, "m").is_none());
        assert!(event_to_log("rmcp::service", Level::INFO, "m").is_none());
        assert!(event_to_log("", Level::INFO, "m").is_none());
    }

    #[test]
    fn event_to_log_keeps_info_and_above_only() {
        let info = event_to_log("rust_mcp_server", Level::INFO, "m").unwrap();
        assert_eq!(log_fields(&info).0, "info");
        let warn = event_to_log("rust_mcp_server", Level::WARN, "m").unwrap();
        assert_eq!(log_fields(&warn).0, "warn");
        let error = event_to_log("rust_mcp_server", Level::ERROR, "m").unwrap();
        assert_eq!(log_fields(&error).0, "error");
        assert!(event_to_log("rust_mcp_server", Level::DEBUG, "m").is_none());
        assert!(event_to_log("rust_mcp_server", Level::TRACE, "m").is_none());
    }

    #[test]
    fn event_to_log_truncates_by_chars() {
        let short = "中".repeat(MAX_MESSAGE_CHARS);
        let update = event_to_log("rust_mcp_server", Level::INFO, &short).unwrap();
        assert_eq!(log_fields(&update).1.chars().count(), MAX_MESSAGE_CHARS);

        let long = "中".repeat(MAX_MESSAGE_CHARS + 100);
        let update = event_to_log("rust_mcp_server", Level::INFO, &long).unwrap();
        let (_, message) = log_fields(&update);
        assert_eq!(message.chars().count(), MAX_MESSAGE_CHARS);
        assert_eq!(message, "中".repeat(MAX_MESSAGE_CHARS));
    }

    #[test]
    fn event_to_log_skips_blank_messages() {
        assert!(event_to_log("rust_mcp_server", Level::INFO, "").is_none());
        assert!(event_to_log("rust_mcp_server", Level::INFO, "   ").is_none());
        assert!(event_to_log("rust_mcp_server", Level::INFO, "\t\n ").is_none());
    }

    #[test]
    fn layer_forwards_crate_events_and_skips_the_rest() {
        let (tx, mut rx) = broadcast::channel(16);
        let subscriber = tracing_subscriber::registry().with(SseLogLayer::new(tx));

        tracing::subscriber::with_default(subscriber, || {
            tracing::info!("literal message");
            tracing::info!("formatted {}", 42);
            tracing::info!(message = "explicit field");
            tracing::warn!("warn message");
            tracing::error!("error message");
            tracing::debug!("debug message");
            tracing::trace!("trace message");
            tracing::info!(target: "other_crate", "foreign target message");
        });

        let mut seen = Vec::new();
        while let Ok(update) = rx.try_recv() {
            let (level, message) = log_fields(&update);
            seen.push((level, message));
        }

        assert_eq!(
            seen,
            vec![
                ("info".to_string(), "literal message".to_string()),
                ("info".to_string(), "formatted 42".to_string()),
                ("info".to_string(), "explicit field".to_string()),
                ("warn".to_string(), "warn message".to_string()),
                ("error".to_string(), "error message".to_string()),
            ]
        );
    }

    #[test]
    fn layer_truncates_long_messages_without_panicking() {
        let (tx, mut rx) = broadcast::channel(16);
        let subscriber = tracing_subscriber::registry().with(SseLogLayer::new(tx));
        let long = "汉".repeat(600);

        tracing::subscriber::with_default(subscriber, || {
            tracing::info!("{}", long);
        });

        let update = rx.try_recv().unwrap();
        let (_, message) = log_fields(&update);
        assert_eq!(message.chars().count(), MAX_MESSAGE_CHARS);
    }

    #[test]
    fn layer_serializes_to_the_wire_contract() {
        let (tx, mut rx) = broadcast::channel(16);
        let subscriber = tracing_subscriber::registry().with(SseLogLayer::new(tx));

        tracing::subscriber::with_default(subscriber, || {
            tracing::info!("Tool 'Read' call ended (count: 1)");
        });

        let update = rx.try_recv().unwrap();
        assert_eq!(
            serde_json::to_string(&update).unwrap(),
            "{\"type\":\"Log\",\"level\":\"info\",\"message\":\"Tool 'Read' call ended (count: 1)\"}"
        );
    }

    #[test]
    fn layer_composes_with_env_filter_and_reload_handle() {
        let (tx, mut rx) = broadcast::channel(16);
        let (filter, reload_handle) =
            tracing_subscriber::reload::Layer::new(tracing_subscriber::EnvFilter::new("error"));
        let subscriber = tracing_subscriber::registry()
            .with(filter)
            .with(SseLogLayer::new(tx));
        let dispatch = tracing::Dispatch::new(subscriber);

        tracing::dispatcher::with_default(&dispatch, || {
            tracing::info!("filtered by env filter");
            tracing::error!("error passes");
        });
        let mut seen = Vec::new();
        while let Ok(update) = rx.try_recv() {
            seen.push(log_fields(&update));
        }
        assert_eq!(
            seen,
            vec![("error".to_string(), "error passes".to_string())]
        );

        // Same call the MCP `logging/setLevel` handler makes: the reload handle
        // must keep working with the extra SSE layer in the chain.
        reload_handle
            .modify(|filter| *filter = tracing_subscriber::EnvFilter::new("info"))
            .unwrap();

        tracing::dispatcher::with_default(&dispatch, || {
            tracing::info!("info after reload");
        });
        let update = rx.try_recv().unwrap();
        assert_eq!(
            log_fields(&update),
            ("info".to_string(), "info after reload".to_string())
        );
    }
}

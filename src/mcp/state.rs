use crate::config::AppConfig;
use crate::mcp::presets::get_preset;
use crate::utils::system_metrics::{MetricsCollector, SystemMetrics};
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::RwLock as StdRwLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, RwLock, Semaphore};
use tracing::info;
use tracing_subscriber::{reload, EnvFilter, Registry};

/// Detailed record of a single tool invocation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub timestamp: String,
    pub duration_ms: u64,
    pub error: bool,
    pub args: String,
    pub output: String,
}

/// Global cross-tool call record (latest 100 entries in memory)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalToolCallRecord {
    pub id: u64,
    pub timestamp: String,
    pub tool_name: String,
    pub duration_ms: u64,
    pub error: bool,
    pub args: String,
    pub output: String,
    #[serde(default)]
    pub args_truncated: bool,
    #[serde(default)]
    pub output_truncated: bool,
    #[serde(default)]
    pub args_len: usize,
    #[serde(default)]
    pub output_len: usize,
    #[serde(skip)]
    pub args_full: String,
    #[serde(skip)]
    pub output_full: String,
}

/// Status of a single tool
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolStatus {
    /// Whether the tool is enabled
    pub enabled: bool,
    /// Total number of calls
    pub call_count: u64,
    /// Number of currently active calls (fixes is_calling race for concurrent calls)
    pub active_calls: usize,
    /// Whether the tool is busy (calling or within 5s cooldown)
    #[serde(skip)]
    pub is_busy: bool,
    /// Timestamp of the last call end (for busy status check)
    #[serde(skip)]
    pub last_call_end: Arc<RwLock<Option<Instant>>>,
    /// Recent call timestamps (for statistics)
    #[serde(skip)]
    pub recent_calls: Arc<RwLock<VecDeque<Instant>>>,
    /// Recent call durations in milliseconds (for avg duration)
    #[serde(skip)]
    pub call_durations: Arc<RwLock<VecDeque<u64>>>,
    /// Recent call records with input args and output (latest 20)
    #[serde(skip)]
    pub recent_records: Arc<RwLock<VecDeque<ToolCallRecord>>>,
    /// Number of failed calls
    pub error_count: u64,
    /// Tool name
    pub name: String,
    /// Tool description
    pub description: String,
    /// Whether the tool is a dangerous operation
    pub is_dangerous: bool,
}

impl ToolStatus {
    /// Returns true if there is at least one active call in progress.
    pub fn is_calling(&self) -> bool {
        self.active_calls > 0
    }
}

impl ToolStatus {
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        enabled: bool,
        is_dangerous: bool,
    ) -> Self {
        Self {
            enabled,
            call_count: 0,
            active_calls: 0,
            is_busy: false,
            last_call_end: Arc::new(RwLock::new(None)),
            recent_calls: Arc::new(RwLock::new(VecDeque::with_capacity(1000))),
            call_durations: Arc::new(RwLock::new(VecDeque::with_capacity(100))),
            recent_records: Arc::new(RwLock::new(VecDeque::with_capacity(20))),
            error_count: 0,
            name: name.into(),
            description: description.into(),
            is_dangerous,
        }
    }

    /// Record a call start synchronously. Updates the counters and returns the
    /// start Instant for passing to `record_call_end`. The `recent_calls`
    /// timestamp must be pushed separately via `push_recent_call` so that no
    /// lock is held across an await.
    pub fn record_call_start(&mut self) -> Instant {
        self.active_calls += 1;
        self.call_count += 1;
        Instant::now()
    }

    /// Push a call-start timestamp into a shared `recent_calls` deque,
    /// keeping only the last 1000 entries.
    pub async fn push_recent_call(recent_calls: &RwLock<VecDeque<Instant>>, at: Instant) {
        let mut calls = recent_calls.write().await;
        calls.push_back(at);

        // Keep only last 1000 calls
        while calls.len() > 1000 {
            calls.pop_front();
        }
    }

    /// Record a call end synchronously. Used as a fallback when the async runtime is unavailable.
    pub fn record_call_end_sync(&mut self, start_time: Instant) {
        self.active_calls = self.active_calls.saturating_sub(1);
        if let Ok(mut last_end) = self.last_call_end.try_write() {
            *last_end = Some(Instant::now());
        }

        // Calculate and store call duration
        let duration_ms = start_time.elapsed().as_millis() as u64;
        if let Ok(mut durations) = self.call_durations.try_write() {
            durations.push_back(duration_ms);
            while durations.len() > 100 {
                durations.pop_front();
            }
        }
    }

    /// Record a call end. `start_time` must be the Instant returned by `record_call_start`.
    pub fn record_call_end(&mut self, start_time: Instant) {
        self.record_call_end_sync(start_time);
    }

    /// Compute is_busy dynamically based on active_calls and last_call_end
    pub async fn compute_is_busy(&self) -> bool {
        Self::compute_is_busy_from(self.active_calls, &self.last_call_end).await
    }

    /// Compute is_busy from values copied out of the status, so the `last_call_end`
    /// lock can be awaited after the surrounding DashMap entry lock has been released.
    pub async fn compute_is_busy_from(
        active_calls: usize,
        last_call_end: &RwLock<Option<Instant>>,
    ) -> bool {
        if active_calls > 0 {
            return true;
        }
        let last_end = last_call_end.read().await;
        if let Some(end_time) = *last_end {
            end_time.elapsed() < Duration::from_secs(5)
        } else {
            false
        }
    }

    /// Get call count in the last N minutes
    pub async fn get_recent_calls_count(&self, minutes: u64) -> usize {
        let duration = std::time::Duration::from_secs(minutes * 60);
        let calls = self.recent_calls.read().await;
        match Instant::now().checked_sub(duration) {
            Some(cutoff) => calls.iter().filter(|&&t| t > cutoff).count(),
            None => calls.len(),
        }
    }

    /// Get statistics for the last N minutes, grouped by interval
    pub async fn get_stats(&self, total_minutes: u64, interval_minutes: u64) -> Vec<usize> {
        if interval_minutes == 0 {
            return vec![];
        }

        let num_intervals = total_minutes.div_ceil(interval_minutes);
        let now = Instant::now();
        let mut stats = vec![0usize; num_intervals as usize];

        let calls = self.recent_calls.read().await;
        for &call_time in calls.iter() {
            let elapsed_minutes = (now - call_time).as_secs() / 60;
            if elapsed_minutes < total_minutes {
                let interval = (elapsed_minutes / interval_minutes) as usize;
                if interval < stats.len() {
                    stats[interval] += 1;
                }
            }
        }

        stats
    }

    /// Get recent call timestamps as formatted strings
    pub async fn get_recent_call_times(&self, count: usize) -> Vec<String> {
        use chrono::{DateTime, Local};

        let calls = self.recent_calls.read().await;
        let now = Instant::now();

        calls
            .iter()
            .rev()
            .take(count)
            .filter_map(|&instant| {
                let duration_ago = now - instant;
                let system_time = std::time::SystemTime::now().checked_sub(duration_ago)?;
                let datetime: DateTime<Local> = system_time.into();
                Some(datetime.format("%Y-%m-%d %H:%M:%S").to_string())
            })
            .collect()
    }
}

/// Server-wide status update for SSE
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type")]
pub enum StatusUpdate {
    #[serde(rename_all = "camelCase")]
    ToolCallCount {
        tool: String,
        count: u64,
        is_calling: bool,
        is_busy: bool,
    },
    #[serde(rename_all = "camelCase")]
    ToolEnabled { tool: String, enabled: bool },
    #[serde(rename_all = "camelCase")]
    McpServiceStatus { running: bool },
    #[serde(rename_all = "camelCase")]
    ConcurrentCalls { current: usize, max: usize },
    /// Server log line for the WebUI terminal panel,
    /// serialized as `{"type":"Log","level":"info","message":"…"}`.
    #[serde(rename_all = "camelCase")]
    Log { level: String, message: String },
}

/// Pending command for user confirmation
#[derive(Debug, Clone)]
pub struct PendingCommand {
    pub timestamp: Instant,
}

/// A note stored in memory
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Note {
    pub id: u64,
    pub title: String,
    pub content: String,
    pub tags: Vec<String>,
    pub category: String,
    pub created_at: String,
    pub updated_at: String,
}

impl Note {
    pub fn new(
        id: u64,
        title: String,
        content: String,
        tags: Vec<String>,
        category: String,
    ) -> Self {
        let now = chrono::Local::now().to_rfc3339();
        Self {
            id,
            title,
            content,
            tags,
            category,
            created_at: now.clone(),
            updated_at: now,
        }
    }
}

/// A task stored in memory
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: u64,
    pub title: String,
    pub description: String,
    pub priority: String,
    pub tags: Vec<String>,
    pub status: String,
    pub due_date: Option<String>,
    pub assignee: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Structured request for updating a task.
pub struct TaskUpdateRequest {
    pub title: Option<String>,
    pub description: Option<String>,
    pub status: Option<String>,
    pub priority: Option<String>,
    pub due_date: Option<String>,
    pub assignee: Option<String>,
    pub tags: Option<Vec<String>>,
}

impl Task {
    pub fn new(
        id: u64,
        title: String,
        description: String,
        priority: String,
        tags: Vec<String>,
        status: String,
    ) -> Self {
        let now = chrono::Local::now().to_rfc3339();
        Self {
            id,
            title,
            description,
            priority,
            tags,
            status,
            due_date: None,
            assignee: None,
            created_at: now.clone(),
            updated_at: now,
        }
    }
}

/// Shared server state
pub struct ServerState {
    /// Tool status map
    pub(crate) tool_status: DashMap<String, ToolStatus>,
    /// Concurrency limiter
    pub(crate) concurrency_limiter: Semaphore,
    /// Configuration (wrapped in RwLock to allow updates)
    pub(crate) config: RwLock<AppConfig>,
    /// Status update broadcaster
    status_tx: broadcast::Sender<StatusUpdate>,
    /// Current concurrent calls
    current_calls: AtomicUsize,
    /// Maximum concurrent calls allowed
    max_concurrency: AtomicUsize,
    /// Deficit of permits to drain when reducing max_concurrency under load
    permit_deficit: AtomicUsize,
    /// MCP service running status
    mcp_running: AtomicBool,
    /// Pending commands waiting for user confirmation (command_hash -> PendingCommand)
    pending_commands: DashMap<String, PendingCommand>,
    /// System metrics collector
    metrics_collector: MetricsCollector,
    /// Whether execute_python tool has filesystem access enabled
    python_fs_access_enabled: AtomicBool,
    /// Whether custom shell executable path is enabled
    custom_shell_enabled: AtomicBool,
    /// Current active tool preset name
    current_preset: RwLock<Option<String>>,
    /// In-memory notes storage
    pub(crate) notes: DashMap<u64, Note>,
    /// Last access time for notes as Unix timestamp in seconds (used for 30min auto-clear)
    pub(crate) notes_last_access: AtomicU64,
    /// Next note ID auto-increment
    notes_next_id: AtomicU64,
    /// In-memory tasks storage
    pub(crate) tasks: DashMap<u64, Task>,
    /// Next task ID auto-increment
    tasks_next_id: AtomicU64,
    /// Handle for dynamically reloading the tracing log filter
    log_reload_handle: tokio::sync::RwLock<Option<reload::Handle<EnvFilter, Registry>>>,
    /// Handle for the pending commands cleanup background task
    pending_cleanup_handle: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Cached system prompt for synchronous reads (avoids try_read silent failure)
    cached_system_prompt: StdRwLock<Option<String>>,
    /// Cached webui token for fast auth checks (avoids cloning the string on every request)
    cached_webui_token: tokio::sync::RwLock<Option<Arc<str>>>,
    /// Cached allowed_hosts to avoid repeated Networks::new_with_refreshed_list() calls
    allowed_hosts_cache: RwLock<Option<Vec<String>>>,
    /// Global cross-tool call history (latest 100 entries)
    pub(crate) global_records: Arc<RwLock<VecDeque<GlobalToolCallRecord>>>,
    /// Monotonic ID for global call records
    global_record_next_id: AtomicU64,
}

impl ServerState {
    /// Create new server state
    pub fn new(config: AppConfig) -> Arc<Self> {
        let (status_tx, _) = broadcast::channel(100);
        Self::with_status_tx(config, status_tx)
    }

    /// Create new server state reusing an externally created status broadcast
    /// channel. Callers keep a `Sender` clone to push extra events (e.g.
    /// tracing log records) into the same WebUI SSE stream.
    pub fn with_status_tx(
        config: AppConfig,
        status_tx: broadcast::Sender<StatusUpdate>,
    ) -> Arc<Self> {
        let max_concurrency = config.max_concurrency;

        Arc::new_cyclic(|weak: &std::sync::Weak<Self>| {
            let weak_clone = weak.clone();
            let handle = tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    if let Some(state) = weak_clone.upgrade() {
                        state.cleanup_expired_pending_commands().await;
                    } else {
                        break;
                    }
                }
            });

            Self {
                tool_status: DashMap::new(),
                concurrency_limiter: Semaphore::new(max_concurrency),
                config: RwLock::new(config.clone()),
                status_tx,
                current_calls: AtomicUsize::new(0),
                max_concurrency: AtomicUsize::new(max_concurrency),
                permit_deficit: AtomicUsize::new(0),
                mcp_running: AtomicBool::new(false),
                pending_commands: DashMap::new(),
                metrics_collector: MetricsCollector::new(),
                python_fs_access_enabled: AtomicBool::new(false),
                custom_shell_enabled: AtomicBool::new(false),
                current_preset: RwLock::new(None),
                notes: DashMap::new(),
                notes_last_access: AtomicU64::new(
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs(),
                ),
                notes_next_id: AtomicU64::new(1),
                tasks: DashMap::new(),
                tasks_next_id: AtomicU64::new(1),
                log_reload_handle: tokio::sync::RwLock::new(None),
                pending_cleanup_handle: tokio::sync::Mutex::new(Some(handle)),
                cached_system_prompt: StdRwLock::new(config.system_prompt.clone()),
                cached_webui_token: tokio::sync::RwLock::new(
                    config.webui_token.as_ref().map(|s| Arc::from(s.as_str())),
                ),
                allowed_hosts_cache: RwLock::new(None),
                global_records: Arc::new(RwLock::new(VecDeque::with_capacity(100))),
                global_record_next_id: AtomicU64::new(1),
            }
        })
    }

    /// Initialize tool status. New tools are inserted; existing tools have their
    /// metadata (description, is_dangerous) updated while preserving runtime state
    /// (enabled, call_count, active_calls, error_count, etc.).
    pub async fn init_tools(&self, tools: Vec<(String, String, bool)>) {
        let mut initialized_count = 0;
        let mut updated_count = 0;

        // Read config once for all tools
        let config = self.config.read().await;

        for (name, description, is_dangerous) in tools {
            match self.tool_status.get_mut(&name) {
                Some(mut status) => {
                    // Update metadata from TOOLS constant, preserve runtime state
                    status.description = description;
                    status.is_dangerous = is_dangerous;
                    updated_count += 1;
                }
                None => {
                    let enabled = !config.is_tool_disabled(&name);
                    let status = ToolStatus::new(&name, description, enabled, is_dangerous);
                    self.tool_status.insert(name, status);
                    initialized_count += 1;
                }
            }
        }

        drop(config);

        if initialized_count > 0 || updated_count > 0 {
            info!(
                "Initialized {} tools, updated {} tools",
                initialized_count, updated_count
            );
        } else {
            info!("All tools already up to date");
        }
    }

    /// Check if a tool is enabled
    pub async fn is_tool_enabled(&self, tool_name: &str) -> bool {
        match self.tool_status.get(tool_name) {
            Some(status) => status.enabled,
            None => false,
        }
    }

    /// Set tool enabled/disabled
    pub async fn set_tool_enabled(&self, tool_name: &str, enabled: bool) -> Result<(), String> {
        match self.tool_status.get_mut(tool_name) {
            Some(mut status) => {
                status.enabled = enabled;
                let _ = self.status_tx.send(StatusUpdate::ToolEnabled {
                    tool: tool_name.to_string(),
                    enabled,
                });
                info!(
                    "Tool '{}' {}abled",
                    tool_name,
                    if enabled { "en" } else { "dis" }
                );
                Ok(())
            }
            None => Err(format!("Tool '{}' not found", tool_name)),
        }
    }

    /// Record a tool call start. Returns the call's start Instant for use with `record_call_end`.
    pub async fn record_call_start(&self, tool_name: &str) -> Instant {
        // Update current calls count
        let current = self.current_calls.fetch_add(1, Ordering::SeqCst) + 1;
        let max = self.max_concurrency.load(Ordering::SeqCst);
        let _ = self
            .status_tx
            .send(StatusUpdate::ConcurrentCalls { current, max });

        // Update tool status. The DashMap RefMut must not be held across an await:
        // sync mutations happen under the lock, then the entry is released before
        // the recent_calls lock is awaited.
        let start_time = if let Some(mut status) = self.tool_status.get_mut(tool_name) {
            let start = status.record_call_start();
            let recent_calls = status.recent_calls.clone();
            let call_count = status.call_count;
            drop(status);

            ToolStatus::push_recent_call(&recent_calls, start).await;
            tracing::info!("Tool '{}' call started (count: {})", tool_name, call_count);
            let _ = self.status_tx.send(StatusUpdate::ToolCallCount {
                tool: tool_name.to_string(),
                count: call_count,
                is_calling: true,
                is_busy: true,
            });
            start
        } else {
            Instant::now()
        };
        start_time
    }

    /// Drain permit deficit and decrement current_calls using a CAS loop.
    /// Shared helper to eliminate duplication between `record_call_end` and `record_call_end_sync`.
    fn drain_deficit_and_decrement_calls(&self) {
        let mut deficit = self.permit_deficit.load(Ordering::SeqCst);
        while deficit > 0 {
            match self.permit_deficit.compare_exchange_weak(
                deficit,
                deficit - 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => match self.concurrency_limiter.try_acquire() {
                    Ok(permit) => {
                        permit.forget();
                    }
                    Err(_) => {
                        self.permit_deficit.fetch_add(1, Ordering::SeqCst);
                        break;
                    }
                },
                Err(current) => {
                    deficit = current;
                }
            }
        }

        loop {
            let current = self.current_calls.load(Ordering::SeqCst);
            if current == 0 {
                break;
            }
            match self.current_calls.compare_exchange_weak(
                current,
                current - 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => break,
                Err(_) => continue,
            }
        }
    }

    /// Record a tool call end. `start_time` must be the Instant returned by `record_call_start`.
    pub async fn record_call_end(self: &Arc<Self>, tool_name: &str, start_time: Instant) {
        self.drain_deficit_and_decrement_calls();

        let current = self.current_calls.load(Ordering::SeqCst);
        let max = self.max_concurrency.load(Ordering::SeqCst);
        let _ = self
            .status_tx
            .send(StatusUpdate::ConcurrentCalls { current, max });

        // Update tool status. The DashMap RefMut must not be held across an await:
        // record_call_end is fully synchronous, then the entry is released before
        // the last_call_end lock is awaited for the busy check.
        if let Some(mut status) = self.tool_status.get_mut(tool_name) {
            status.record_call_end(start_time);
            let call_count = status.call_count;
            let active_calls = status.active_calls;
            let last_call_end = status.last_call_end.clone();
            drop(status);

            tracing::info!("Tool '{}' call ended (count: {})", tool_name, call_count);

            let is_busy = ToolStatus::compute_is_busy_from(active_calls, &last_call_end).await;
            let _ = self.status_tx.send(StatusUpdate::ToolCallCount {
                tool: tool_name.to_string(),
                count: call_count,
                is_calling: false,
                is_busy,
            });
        }
    }

    /// Synchronous fallback for recording call end when the async runtime is unavailable.
    /// Updates counters and tool status without broadcasting.
    /// Record detailed call input/output (keeps latest 20 per tool and 100 globally)
    pub async fn push_call_record(
        &self,
        tool_name: &str,
        duration_ms: u64,
        error: bool,
        args_full: String,
        output_full: String,
    ) {
        fn clip_str(s: &str, max_chars: usize) -> (String, bool, usize) {
            let total = s.chars().count();
            if total <= max_chars {
                (s.to_string(), false, total)
            } else {
                let mut clipped: String = s.chars().take(max_chars).collect();
                clipped.push_str(&format!("\n... [truncated, total {} chars]", total));
                (clipped, true, total)
            }
        }

        let (args_preview, args_truncated, args_len) = clip_str(&args_full, 2000);
        let (output_preview, output_truncated, output_len) = clip_str(&output_full, 2000);
        let (args_stored, _, _) = clip_str(&args_full, 200_000);
        let (output_stored, _, _) = clip_str(&output_full, 200_000);

        let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let records_arc = self
            .tool_status
            .get(tool_name)
            .map(|s| s.recent_records.clone());
        if let Some(records_arc) = records_arc {
            let mut records = records_arc.write().await;
            records.push_front(ToolCallRecord {
                timestamp: timestamp.clone(),
                duration_ms,
                error,
                args: args_preview.clone(),
                output: output_preview.clone(),
            });
            while records.len() > 20 {
                records.pop_back();
            }
        }
        let id = self.global_record_next_id.fetch_add(1, Ordering::SeqCst);
        let mut global = self.global_records.write().await;
        global.push_front(GlobalToolCallRecord {
            id,
            timestamp,
            tool_name: tool_name.to_string(),
            duration_ms,
            error,
            args: args_preview,
            output: output_preview,
            args_truncated,
            output_truncated,
            args_len,
            output_len,
            args_full: args_stored,
            output_full: output_stored,
        });
        while global.len() > 100 {
            global.pop_back();
        }
    }

    pub async fn get_global_call_full(&self, id: u64) -> Option<(String, String)> {
        self.global_records
            .read()
            .await
            .iter()
            .find(|r| r.id == id)
            .map(|r| (r.args_full.clone(), r.output_full.clone()))
    }

    pub async fn get_global_call_records(&self) -> Vec<GlobalToolCallRecord> {
        self.global_records.read().await.iter().cloned().collect()
    }

    pub async fn clear_global_call_records(&self) {
        self.global_records.write().await.clear();
    }

    pub fn record_call_end_sync(&self, tool_name: &str, start_time: Instant) {
        self.drain_deficit_and_decrement_calls();

        // Update tool status
        if let Some(mut status) = self.tool_status.get_mut(tool_name) {
            status.record_call_end_sync(start_time);
        }
    }

    /// Get all tool statuses (is_busy is computed dynamically)
    pub async fn get_all_tool_statuses(&self) -> Vec<ToolStatus> {
        // Clone the statuses first so no DashMap Ref is held across the await below.
        let mut result: Vec<ToolStatus> = self
            .tool_status
            .iter()
            .map(|entry| entry.value().clone())
            .collect();
        for status in result.iter_mut() {
            status.is_busy = status.compute_is_busy().await;
        }
        result
    }

    /// Search tools by name or description (case-insensitive)
    pub fn search_tools(&self, query: &str) -> Vec<String> {
        let q = query.to_lowercase();
        self.tool_status
            .iter()
            .filter(|entry| {
                let name = entry.key().to_lowercase();
                let desc = entry.value().description.to_lowercase();
                name.contains(&q) || desc.contains(&q)
            })
            .map(|entry| entry.key().clone())
            .collect()
    }

    /// Collect names of all currently disabled tools
    pub fn collect_disabled_tools(&self) -> Vec<String> {
        self.tool_status
            .iter()
            .filter(|entry| !entry.value().enabled)
            .map(|entry| entry.key().clone())
            .collect()
    }

    /// Get a specific tool's status (is_busy is computed dynamically)
    pub async fn get_tool_status(&self, tool_name: &str) -> Option<ToolStatus> {
        match self.tool_status.get(tool_name) {
            Some(s) => {
                let mut status = s.clone();
                drop(s); // release the DashMap Ref before the await below
                status.is_busy = status.compute_is_busy().await;
                Some(status)
            }
            None => None,
        }
    }

    /// Get current concurrent calls count
    pub async fn get_current_calls(&self) -> usize {
        self.current_calls.load(Ordering::SeqCst)
    }

    /// Get maximum concurrent calls
    pub async fn get_max_concurrency(&self) -> usize {
        self.max_concurrency.load(Ordering::SeqCst)
    }

    /// Update maximum concurrency and dynamically adjust the semaphore
    pub async fn set_max_concurrency(&self, max: usize) {
        let max = if max == 0 { 1 } else { max };
        let old_val = self.max_concurrency.load(Ordering::SeqCst);
        self.max_concurrency.store(max, Ordering::SeqCst);

        if max > old_val {
            self.concurrency_limiter.add_permits(max - old_val);
            self.permit_deficit.store(0, Ordering::SeqCst);
        } else if max < old_val {
            let to_remove = old_val - max;
            let mut removed = 0usize;
            for _ in 0..to_remove {
                match self.concurrency_limiter.try_acquire() {
                    Ok(permit) => {
                        permit.forget();
                        removed += 1;
                    }
                    Err(_) => break,
                }
            }
            let deficit = to_remove - removed;
            self.permit_deficit.store(deficit, Ordering::SeqCst);
        }

        let current = self.current_calls.load(Ordering::SeqCst);
        let _ = self
            .status_tx
            .send(StatusUpdate::ConcurrentCalls { current, max });
    }

    /// Check if python filesystem access is enabled
    pub async fn is_python_fs_access_enabled(&self) -> bool {
        self.python_fs_access_enabled.load(Ordering::Relaxed)
    }

    /// Set python filesystem access enabled/disabled
    pub async fn set_python_fs_access_enabled(&self, enabled: bool) {
        self.python_fs_access_enabled
            .store(enabled, Ordering::Relaxed);
        tracing::info!(
            "Python filesystem access {}",
            if enabled { "enabled" } else { "disabled" }
        );
    }

    /// Check if custom shell executable path is enabled
    pub async fn is_custom_shell_enabled(&self) -> bool {
        self.custom_shell_enabled.load(Ordering::Relaxed)
    }

    /// Set MCP service running status
    pub async fn set_mcp_running(&self, running: bool) {
        self.mcp_running.store(running, Ordering::Relaxed);
        let _ = self
            .status_tx
            .send(StatusUpdate::McpServiceStatus { running });
    }

    /// Check if MCP service is running
    pub async fn is_mcp_running(&self) -> bool {
        self.mcp_running.load(Ordering::Relaxed)
    }

    /// Subscribe to status updates
    pub fn subscribe_status(&self) -> broadcast::Receiver<StatusUpdate> {
        self.status_tx.subscribe()
    }

    /// Acquire a concurrency permit from the semaphore
    pub async fn acquire_concurrency_permit(
        &self,
    ) -> Result<tokio::sync::SemaphorePermit<'_>, tokio::sync::AcquireError> {
        self.concurrency_limiter.acquire().await
    }

    /// Get the log reload handle (if any)
    pub async fn get_log_reload_handle(&self) -> Option<reload::Handle<EnvFilter, Registry>> {
        self.log_reload_handle.read().await.clone()
    }

    /// Set the log reload handle
    pub async fn set_log_reload_handle(&self, handle: Option<reload::Handle<EnvFilter, Registry>>) {
        *self.log_reload_handle.write().await = handle;
    }

    /// Get the current working directory from config
    pub async fn get_working_dir(&self) -> std::path::PathBuf {
        self.config.read().await.working_dir.clone()
    }

    /// Get the webui token from the cache (avoids cloning the full String on every auth check)
    pub async fn get_webui_token(&self) -> Option<Arc<str>> {
        self.cached_webui_token.read().await.clone()
    }

    /// Get a field from config via closure (avoids exposing config directly)
    pub async fn get_config_field<T>(&self, f: impl FnOnce(&AppConfig) -> T) -> T {
        let config = self.config.read().await;
        f(&config)
    }

    /// Mutate config under write lock. Invalidates allowed_hosts cache if network-related fields change.
    pub async fn update_config<T>(&self, f: impl FnOnce(&mut AppConfig) -> T) -> T {
        let mut config = self.config.write().await;
        let old_mcp_host = config.mcp_host.clone();
        let old_mcp_port = config.mcp_port;
        let old_webui_host = config.webui_host.clone();
        let old_webui_port = config.webui_port;
        let old_allowed_hosts = config.allowed_hosts.clone();
        let old_disable_allowed_hosts = config.disable_allowed_hosts;

        let result = f(&mut config);

        let changed = old_mcp_host != config.mcp_host
            || old_mcp_port != config.mcp_port
            || old_webui_host != config.webui_host
            || old_webui_port != config.webui_port
            || old_allowed_hosts != config.allowed_hosts
            || old_disable_allowed_hosts != config.disable_allowed_hosts;

        let new_webui_token = config.webui_token.as_ref().map(|s| Arc::from(s.as_str()));
        drop(config);

        let mut cache = self.cached_webui_token.write().await;
        *cache = new_webui_token;

        if changed {
            let mut cache = self.allowed_hosts_cache.write().await;
            *cache = None;
            info!("Config network fields changed, allowed_hosts cache invalidated");
        }

        result
    }

    /// Compute or retrieve cached allowed_hosts list.
    pub async fn get_allowed_hosts(&self) -> Vec<String> {
        // Fast path: return cached value
        {
            let cache = self.allowed_hosts_cache.read().await;
            if let Some(ref hosts) = *cache {
                return hosts.clone();
            }
        }

        // Slow path: compute and cache
        let mut cache = self.allowed_hosts_cache.write().await;
        // Double-check after acquiring write lock
        if let Some(ref hosts) = *cache {
            return hosts.clone();
        }

        let config = self.config.read().await;

        // User explicitly disables allowed hosts check. The transport layer calls
        // `.disable_allowed_hosts()` in that case, so an empty list is returned
        // here to keep this cache consistent with those semantics.
        if config.disable_allowed_hosts {
            drop(config);
            let hosts: Vec<String> = Vec::new();
            *cache = Some(hosts.clone());
            return hosts;
        }

        // User explicitly specifies allowed hosts
        if let Some(ref custom_hosts) = config.allowed_hosts {
            let hosts = custom_hosts.clone();
            drop(config);
            *cache = Some(hosts.clone());
            return hosts;
        }

        let mut allowed_hosts = vec![
            "localhost".to_string(),
            "127.0.0.1".to_string(),
            "::1".to_string(),
        ];

        let is_unspecified = config
            .mcp_host
            .parse::<std::net::IpAddr>()
            .map(|ip| ip.is_unspecified())
            .unwrap_or(false);

        if is_unspecified {
            info!(
                "mcp_host is unspecified, auto-detecting network interface IPs for allowed_hosts"
            );
            let detected_ips = tokio::task::spawn_blocking(|| {
                let networks = sysinfo::Networks::new_with_refreshed_list();
                let mut ips = Vec::new();
                for (_, data) in &networks {
                    for ip_network in data.ip_networks() {
                        let ip_str = ip_network.addr.to_string();
                        if !ips.contains(&ip_str) {
                            ips.push(ip_str);
                        }
                    }
                }
                ips
            })
            .await
            .unwrap_or_default();

            for ip_str in detected_ips {
                if !allowed_hosts.contains(&ip_str) {
                    allowed_hosts.push(ip_str);
                }
            }
        } else {
            if !config.mcp_host.is_empty() && !allowed_hosts.contains(&config.mcp_host) {
                allowed_hosts.push(config.mcp_host.clone());
            }
            let mcp_with_port = format!("{}:{}", config.mcp_host, config.mcp_port);
            if !allowed_hosts.contains(&mcp_with_port) {
                allowed_hosts.push(mcp_with_port);
            }
            if !config.webui_host.is_empty()
                && config.webui_host != config.mcp_host
                && !allowed_hosts.contains(&config.webui_host)
            {
                allowed_hosts.push(config.webui_host.clone());
            }
        }

        drop(config);
        info!("allowed_hosts computed: {:?}", allowed_hosts);
        *cache = Some(allowed_hosts.clone());
        allowed_hosts
    }

    /// Save config to file. The config is cloned under the read lock, then the
    /// (blocking) file write runs on the blocking thread pool.
    pub async fn save_config(&self) -> Result<(), String> {
        let config = self.config.read().await.clone();
        tokio::task::spawn_blocking(move || config.save_to_file())
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())
    }

    /// Get current system prompt from config
    pub async fn get_system_prompt(&self) -> Option<String> {
        self.config.read().await.system_prompt.clone()
    }

    /// Increment error count for a tool
    pub async fn increment_tool_error_count(&self, tool_name: &str) {
        if let Some(mut s) = self.tool_status.get_mut(tool_name) {
            s.error_count += 1;
        }
    }

    /// Generate a stable hash for a command using SHA-256.
    /// Stable across processes and platforms (unlike DefaultHasher).
    pub fn hash_command(
        &self,
        command: &str,
        cwd: &str,
        shell_path: Option<&str>,
        shell_arg: Option<&str>,
    ) -> String {
        use sha2::{Digest, Sha256};

        let mut hasher = Sha256::new();
        hasher.update(command.as_bytes());
        hasher.update(b"\0");
        hasher.update(cwd.as_bytes());
        hasher.update(b"\0");
        if let Some(p) = shell_path {
            hasher.update(p.as_bytes());
        }
        hasher.update(b"\0");
        if let Some(a) = shell_arg {
            hasher.update(a.as_bytes());
        }
        format!("{:x}", hasher.finalize())
    }

    /// Add a command to pending list
    pub async fn add_pending_command(
        &self,
        command: &str,
        cwd: &str,
        shell_path: Option<&str>,
        shell_arg: Option<&str>,
    ) {
        let hash = self.hash_command(command, cwd, shell_path, shell_arg);
        self.pending_commands.insert(
            hash,
            PendingCommand {
                timestamp: Instant::now(),
            },
        );
    }

    /// Atomically check if a command is pending and remove it if so (for confirmation)
    pub async fn confirm_and_remove_pending_command(
        &self,
        command: &str,
        cwd: &str,
        shell_path: Option<&str>,
        shell_arg: Option<&str>,
    ) -> bool {
        let hash = self.hash_command(command, cwd, shell_path, shell_arg);
        match self.pending_commands.remove(&hash) {
            Some((_, cmd)) => cmd.timestamp.elapsed() < Duration::from_secs(300),
            None => false,
        }
    }

    /// Stop the pending commands cleanup background task
    pub fn stop_pending_cleanup(&self) {
        if let Ok(mut guard) = self.pending_cleanup_handle.try_lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
    }

    /// Clean up expired pending commands
    pub async fn cleanup_expired_pending_commands(&self) {
        let expired: Vec<String> = self
            .pending_commands
            .iter()
            .filter(|entry| entry.value().timestamp.elapsed() >= Duration::from_secs(300))
            .map(|entry| entry.key().clone())
            .collect();
        for hash in expired {
            self.pending_commands.remove(&hash);
        }
    }

    /// Collect current system metrics
    pub async fn collect_metrics(&self) -> Result<SystemMetrics, String> {
        self.metrics_collector.collect().await
    }

    // ===== Preset Management =====

    /// Get current preset name
    pub async fn get_current_preset(&self) -> Option<String> {
        self.current_preset.read().await.clone()
    }

    /// Set current preset name
    pub async fn set_current_preset(&self, preset: Option<String>) {
        let mut guard = self.current_preset.write().await;
        *guard = preset;
    }

    /// Get system prompt (sync, for use in get_info).
    /// Reads from a dedicated cache to avoid silent failure when the async config lock is contended.
    pub fn get_system_prompt_sync(&self) -> Option<String> {
        match self.cached_system_prompt.read() {
            Ok(guard) => guard.clone(),
            Err(e) => {
                tracing::warn!("Failed to read cached_system_prompt: {}", e);
                None
            }
        }
    }

    /// Update the cached system prompt. Should be called whenever config.system_prompt changes.
    pub fn set_cached_system_prompt(&self, prompt: Option<String>) {
        if let Ok(mut guard) = self.cached_system_prompt.write() {
            *guard = prompt;
        }
    }

    /// Apply a preset by name: enable tools in the preset, disable others
    pub async fn apply_preset(&self, preset_name: &str) -> Result<(), String> {
        let preset =
            get_preset(preset_name).ok_or_else(|| format!("Preset '{}' not found", preset_name))?;

        let enabled_set: std::collections::HashSet<String> =
            preset.tools_enabled.iter().cloned().collect();

        for mut entry in self.tool_status.iter_mut() {
            let tool_name = entry.key().clone();
            let should_enable = enabled_set.contains(&tool_name);
            if entry.enabled != should_enable {
                entry.enabled = should_enable;
                let _ = self.status_tx.send(StatusUpdate::ToolEnabled {
                    tool: tool_name.clone(),
                    enabled: should_enable,
                });
            }
        }

        self.set_current_preset(Some(preset_name.to_string())).await;
        self.set_python_fs_access_enabled(preset.python_fs_access_enabled)
            .await;
        info!("Applied preset '{}'", preset_name);
        Ok(())
    }

    // ===== Note Management =====

    const NOTE_MAX_COUNT: usize = 100;
    const NOTE_MAX_CONTENT_LEN: usize = 50_000;
    const NOTE_MAX_TITLE_LEN: usize = 200;
    const NOTE_MAX_TAGS: usize = 10;
    const NOTE_MAX_TAG_LEN: usize = 50;
    const NOTE_TIMEOUT_MINUTES: u64 = 30;

    /// Check notes timeout and reset the access timer atomically.
    /// Only user-initiated operations should call this (not background cleanup).
    async fn check_and_touch_notes_access(&self) {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let last_secs = self.notes_last_access.load(Ordering::Relaxed);
        if now_secs.saturating_sub(last_secs) > Self::NOTE_TIMEOUT_MINUTES * 60 {
            let count = self.notes.len();
            if count > 0 {
                self.notes.clear();
                self.notes_next_id.store(1, Ordering::SeqCst);
                info!(
                    "Notes expired after {}min inactivity, cleared {} notes",
                    Self::NOTE_TIMEOUT_MINUTES,
                    count
                );
            }
        }
        self.notes_last_access.store(now_secs, Ordering::Relaxed);
    }

    /// Create a new note
    pub async fn note_create(
        &self,
        title: String,
        content: String,
        tags: Vec<String>,
        category: String,
    ) -> Result<Note, String> {
        self.check_and_touch_notes_access().await;

        if self.notes.len() >= Self::NOTE_MAX_COUNT {
            return Err(format!(
                "Maximum {} notes reached. Delete some notes first.",
                Self::NOTE_MAX_COUNT
            ));
        }
        if title.len() > Self::NOTE_MAX_TITLE_LEN {
            return Err(format!(
                "Title too long: max {} characters",
                Self::NOTE_MAX_TITLE_LEN
            ));
        }
        let content = if content.len() > Self::NOTE_MAX_CONTENT_LEN {
            let mut truncated: String = content.chars().take(Self::NOTE_MAX_CONTENT_LEN).collect();
            truncated.push_str("...[truncated]");
            truncated
        } else {
            content
        };
        let tags: Vec<String> = tags
            .into_iter()
            .filter(|t| !t.is_empty() && t.len() <= Self::NOTE_MAX_TAG_LEN)
            .take(Self::NOTE_MAX_TAGS)
            .collect();

        let id = self.notes_next_id.fetch_add(1, Ordering::SeqCst);

        let note = Note::new(id, title, content, tags, category);
        self.notes.insert(id, note.clone());
        Ok(note)
    }

    /// List notes with optional filtering
    pub async fn note_list(
        &self,
        tag_filter: Option<String>,
        category_filter: Option<String>,
    ) -> Vec<Note> {
        self.check_and_touch_notes_access().await;

        let mut notes: Vec<Note> = self
            .notes
            .iter()
            .filter(|e| {
                let n = e.value();
                if let Some(ref tag) = tag_filter {
                    let tag_lower = tag.to_lowercase();
                    if !n.tags.iter().any(|t| t.to_lowercase() == tag_lower) {
                        return false;
                    }
                }
                if let Some(ref cat) = category_filter {
                    if n.category != *cat {
                        return false;
                    }
                }
                true
            })
            .map(|e| e.value().clone())
            .collect();
        notes.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        notes
    }

    /// Read a note by ID
    pub async fn note_read(&self, id: u64) -> Option<Note> {
        self.check_and_touch_notes_access().await;
        self.notes.get(&id).map(|e| e.value().clone())
    }

    /// Update a note
    pub async fn note_update(
        &self,
        id: u64,
        title: Option<String>,
        content: Option<String>,
        tags: Option<Vec<String>>,
        category: Option<String>,
    ) -> Result<Note, String> {
        self.check_and_touch_notes_access().await;

        match self.notes.get_mut(&id) {
            Some(mut note) => {
                if let Some(t) = title {
                    if t.len() > Self::NOTE_MAX_TITLE_LEN {
                        return Err(format!(
                            "Title too long: max {} characters",
                            Self::NOTE_MAX_TITLE_LEN
                        ));
                    }
                    note.title = t;
                }
                if let Some(c) = content {
                    note.content = if c.len() > Self::NOTE_MAX_CONTENT_LEN {
                        let mut truncated: String =
                            c.chars().take(Self::NOTE_MAX_CONTENT_LEN).collect();
                        truncated.push_str("...[truncated]");
                        truncated
                    } else {
                        c
                    };
                }
                if let Some(t) = tags {
                    note.tags = t
                        .into_iter()
                        .filter(|t| !t.is_empty() && t.len() <= Self::NOTE_MAX_TAG_LEN)
                        .take(Self::NOTE_MAX_TAGS)
                        .collect();
                }
                if let Some(c) = category {
                    note.category = c;
                }
                note.updated_at = chrono::Local::now().to_rfc3339();
                Ok(note.clone())
            }
            None => Err(format!("Note {} not found", id)),
        }
    }

    /// Delete a note
    pub async fn note_delete(&self, id: u64) -> Result<(), String> {
        self.check_and_touch_notes_access().await;

        if self.notes.remove(&id).is_some() {
            Ok(())
        } else {
            Err(format!("Note {} not found", id))
        }
    }

    /// Search notes by keyword in title, content, tags or category
    pub async fn note_search(&self, query: &str) -> Vec<Note> {
        self.check_and_touch_notes_access().await;

        let q = query.to_lowercase();
        let mut notes: Vec<Note> = self
            .notes
            .iter()
            .filter(|e| {
                let n = e.value();
                n.title.to_lowercase().contains(&q)
                    || n.content.to_lowercase().contains(&q)
                    || n.category.to_lowercase().contains(&q)
                    || n.tags.iter().any(|t| t.to_lowercase().contains(&q))
            })
            .map(|e| e.value().clone())
            .collect();
        notes.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        notes
    }

    /// Append content to a note
    pub async fn note_append(&self, id: u64, append_content: &str) -> Result<Note, String> {
        self.check_and_touch_notes_access().await;

        match self.notes.get_mut(&id) {
            Some(mut note) => {
                note.content.push('\n');
                note.content.push_str(append_content);
                if note.content.len() > Self::NOTE_MAX_CONTENT_LEN {
                    let mut truncated: String = note
                        .content
                        .chars()
                        .take(Self::NOTE_MAX_CONTENT_LEN)
                        .collect();
                    truncated.push_str("...[truncated]");
                    note.content = truncated;
                }
                note.updated_at = chrono::Local::now().to_rfc3339();
                Ok(note.clone())
            }
            None => Err(format!("Note {} not found", id)),
        }
    }

    // ===== Task Management =====

    const TASK_MAX_COUNT: usize = 200;
    const TASK_MAX_TITLE_LEN: usize = 200;
    const TASK_MAX_DESC_LEN: usize = 5000;
    /// Documented tag limits (max 5 tags, each max 50 characters). The tool layer
    /// validates against these before writing (D-04/D-05); the `task_create` /
    /// `task_update` filters below stay as defense in depth.
    pub(crate) const TASK_MAX_TAGS: usize = 5;
    pub(crate) const TASK_MAX_TAG_LEN: usize = 50;

    pub async fn task_create(
        &self,
        title: String,
        description: String,
        priority: String,
        tags: Vec<String>,
    ) -> Result<Task, String> {
        if self.tasks.len() >= Self::TASK_MAX_COUNT {
            return Err(format!(
                "Maximum {} tasks reached. Delete some tasks first.",
                Self::TASK_MAX_COUNT
            ));
        }
        let title = if title.len() > Self::TASK_MAX_TITLE_LEN {
            title.chars().take(Self::TASK_MAX_TITLE_LEN).collect()
        } else {
            title
        };
        let description = if description.len() > Self::TASK_MAX_DESC_LEN {
            let mut truncated: String = description.chars().take(Self::TASK_MAX_DESC_LEN).collect();
            truncated.push_str("...[truncated]");
            truncated
        } else {
            description
        };
        let priority = match priority.to_lowercase().as_str() {
            "low" | "medium" | "high" => priority.to_lowercase(),
            _ => "medium".to_string(),
        };
        let tags: Vec<String> = tags
            .into_iter()
            .map(|t| t.trim().to_string())
            // Character count (not bytes): the documented limit is "50 chars",
            // and the tool layer validates with the same rule, so a compliant
            // tag can never be dropped here (D-05).
            .filter(|t| !t.is_empty() && t.chars().count() <= Self::TASK_MAX_TAG_LEN)
            .take(Self::TASK_MAX_TAGS)
            .collect();
        let id = self.tasks_next_id.fetch_add(1, Ordering::SeqCst);
        let task = Task::new(
            id,
            title,
            description,
            priority,
            tags,
            "pending".to_string(),
        );
        self.tasks.insert(id, task.clone());
        Ok(task)
    }

    pub async fn task_list(
        &self,
        status_filter: Option<String>,
        priority_filter: Option<String>,
        tag_filter: Option<String>,
        sort_by: Option<String>,
    ) -> (Vec<Task>, usize) {
        let status_filter = status_filter.map(|s| s.to_lowercase());
        let priority_filter = priority_filter.map(|p| p.to_lowercase());
        let tag_filter = tag_filter.map(|t| t.to_lowercase());
        let sort_by = sort_by
            .unwrap_or_else(|| "created".to_string())
            .to_lowercase();

        let mut tasks: Vec<Task> = self
            .tasks
            .iter()
            .filter(|e| {
                let t = e.value();
                if let Some(ref s) = status_filter {
                    if t.status != *s {
                        return false;
                    }
                }
                if let Some(ref p) = priority_filter {
                    if t.priority != *p {
                        return false;
                    }
                }
                if let Some(ref tg) = tag_filter {
                    if !t.tags.iter().any(|tag| tag.to_lowercase() == *tg) {
                        return false;
                    }
                }
                true
            })
            .map(|e| e.value().clone())
            .collect();

        let total = tasks.len();

        match sort_by.as_str() {
            "priority" => tasks.sort_by(|a, b| {
                let pa = match a.priority.as_str() {
                    "high" => 0,
                    "medium" => 1,
                    _ => 2,
                };
                let pb = match b.priority.as_str() {
                    "high" => 0,
                    "medium" => 1,
                    _ => 2,
                };
                pa.cmp(&pb)
            }),
            "status" => tasks.sort_by(|a, b| {
                let sa = match a.status.as_str() {
                    "pending" => 0,
                    "in_progress" => 1,
                    _ => 2,
                };
                let sb = match b.status.as_str() {
                    "pending" => 0,
                    "in_progress" => 1,
                    _ => 2,
                };
                sa.cmp(&sb)
            }),
            _ => tasks.sort_by(|a, b| a.created_at.cmp(&b.created_at)),
        }

        (tasks, total)
    }

    pub async fn task_read(&self, id: u64) -> Option<Task> {
        self.tasks.get(&id).map(|e| e.value().clone())
    }

    pub async fn task_update(&self, id: u64, req: TaskUpdateRequest) -> Result<Task, String> {
        match self.tasks.get_mut(&id) {
            Some(mut task) => {
                if let Some(s) = req.status {
                    let s_lower = s.to_lowercase();
                    if matches!(s_lower.as_str(), "pending" | "in_progress" | "completed") {
                        task.status = s_lower;
                    } else {
                        return Err(format!(
                            "Invalid status: '{}'. Must be pending, in_progress, or completed.",
                            s
                        ));
                    }
                }
                if let Some(t) = req.title {
                    task.title = if t.len() > Self::TASK_MAX_TITLE_LEN {
                        t.chars().take(Self::TASK_MAX_TITLE_LEN).collect()
                    } else {
                        t
                    };
                }
                if let Some(d) = req.description {
                    task.description = if d.len() > Self::TASK_MAX_DESC_LEN {
                        let mut truncated: String =
                            d.chars().take(Self::TASK_MAX_DESC_LEN).collect();
                        truncated.push_str("...[truncated]");
                        truncated
                    } else {
                        d
                    };
                }
                if let Some(p) = req.priority {
                    let p_lower = p.to_lowercase();
                    if matches!(p_lower.as_str(), "low" | "medium" | "high") {
                        task.priority = p_lower;
                    } else {
                        return Err(format!(
                            "Invalid priority: '{}'. Must be low, medium, or high.",
                            p
                        ));
                    }
                }
                if let Some(due) = req.due_date {
                    task.due_date = Some(due);
                }
                if let Some(assignee) = req.assignee {
                    task.assignee = Some(assignee);
                }
                if let Some(tags) = req.tags {
                    let validated: Vec<String> = tags
                        .into_iter()
                        .map(|t| t.trim().to_string())
                        .filter(|t| !t.is_empty() && t.chars().count() <= Self::TASK_MAX_TAG_LEN)
                        .take(Self::TASK_MAX_TAGS)
                        .collect();
                    task.tags = validated;
                }
                task.updated_at = chrono::Local::now().to_rfc3339();
                Ok(task.clone())
            }
            None => Err(format!("Task {} not found", id)),
        }
    }

    pub async fn task_delete(&self, id: u64) -> Result<(), String> {
        if self.tasks.remove(&id).is_some() {
            Ok(())
        } else {
            Err(format!("Task {} not found", id))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_config() -> AppConfig {
        AppConfig {
            webui_host: "127.0.0.1".to_string(),
            webui_port: 2233,
            mcp_host: "127.0.0.1".to_string(),
            mcp_port: 8080,
            max_concurrency: 10,
            disable_tools: vec![],
            working_dir: std::path::PathBuf::from("."),
            log_level: "info".to_string(),
            disable_webui: false,
            allow_dangerous_commands: vec![],
            allowed_hosts: None,
            disable_allowed_hosts: false,
            git_allowed_hosts: None,
            allowed_origins: None,
            git_allow_write: false,
            git_allow_network: false,
            preset: "minimal".to_string(),
            system_prompt: None,
            webui_token: None,
            custom_shell_enabled: false,
            force_cli_config: false,
            web_search_provider: "duckduckgo".to_string(),
            moonshot_search_url: None,
            moonshot_api_key: None,
            pdf_render_engine: None,
        }
    }

    #[tokio::test]
    async fn test_tool_status() {
        let mut status = ToolStatus::new("test_tool", "A test tool", true, false);

        assert!(status.enabled);
        assert_eq!(status.call_count, 0);
        assert!(!status.is_calling());

        let start = status.record_call_start();
        assert!(status.is_calling());
        assert_eq!(status.call_count, 1);

        status.record_call_end(start);
        assert!(!status.is_calling());
        assert_eq!(status.call_count, 1);
    }

    #[tokio::test]
    async fn test_server_state() {
        let config = create_test_config();
        let state = ServerState::new(config);

        state
            .init_tools(vec![
                ("tool1".to_string(), "Tool 1".to_string(), false),
                ("tool2".to_string(), "Tool 2".to_string(), true),
            ])
            .await;

        assert!(state.is_tool_enabled("tool1").await);
        assert!(state.is_tool_enabled("tool2").await);

        let all_statuses = state.get_all_tool_statuses().await;
        assert_eq!(all_statuses.len(), 2);
    }

    #[tokio::test]
    async fn test_recent_calls_count() {
        let mut status = ToolStatus::new("test_tool", "A test tool", true, false);

        // Simulate some calls
        let start1 = status.record_call_start();
        ToolStatus::push_recent_call(&status.recent_calls, start1).await;
        status.record_call_end(start1);

        tokio::time::sleep(std::time::Duration::from_millis(10)).await;

        let start2 = status.record_call_start();
        ToolStatus::push_recent_call(&status.recent_calls, start2).await;
        status.record_call_end(start2);

        let count = status.get_recent_calls_count(1).await;
        assert_eq!(count, 2);
    }

    #[test]
    fn test_status_update_serialization() {
        let update = StatusUpdate::ToolCallCount {
            tool: "dir_list".to_string(),
            count: 5,
            is_calling: true,
            is_busy: true,
        };
        let json = serde_json::to_string(&update).unwrap();
        println!("ToolCallCount JSON: {}", json);
        assert!(json.contains("\"type\":\"ToolCallCount\""));
        assert!(json.contains("\"tool\":\"dir_list\""));
        assert!(json.contains("\"count\":5"));
        assert!(json.contains("\"isCalling\":true"));
        assert!(json.contains("\"isBusy\":true"));

        let update2 = StatusUpdate::ConcurrentCalls {
            current: 3,
            max: 10,
        };
        let json2 = serde_json::to_string(&update2).unwrap();
        println!("ConcurrentCalls JSON: {}", json2);
        assert!(json2.contains("\"type\":\"ConcurrentCalls\""));
        assert!(json2.contains("\"current\":3"));
        assert!(json2.contains("\"max\":10"));
    }

    #[test]
    fn test_status_update_log_serialization() {
        let update = StatusUpdate::Log {
            level: "info".to_string(),
            message: "Tool 'Read' call started (count: 1)".to_string(),
        };
        let json = serde_json::to_string(&update).unwrap();
        assert_eq!(
            json,
            "{\"type\":\"Log\",\"level\":\"info\",\"message\":\"Tool 'Read' call started (count: 1)\"}"
        );
    }

    #[tokio::test]
    async fn test_with_status_tx_forwards_to_external_channel() {
        let (status_tx, mut rx) = broadcast::channel(16);
        let state = ServerState::with_status_tx(create_test_config(), status_tx);

        state.set_mcp_running(true).await;

        match rx.recv().await {
            Ok(StatusUpdate::McpServiceStatus { running }) => assert!(running),
            other => panic!("expected McpServiceStatus, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_concurrent_calls_do_not_exceed_max() {
        let config = create_test_config();
        let state = ServerState::new(config);
        state
            .init_tools(vec![("test_tool".to_string(), "Test".to_string(), false)])
            .await;

        // Simulate multiple concurrent call starts
        let mut handles = Vec::new();
        for _ in 0..20 {
            let state = state.clone();
            handles.push(tokio::spawn(async move {
                let start = state.record_call_start("test_tool").await;
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                state.record_call_end("test_tool", start).await;
            }));
        }

        for h in handles {
            h.await.unwrap();
        }

        let current = state.get_current_calls().await;
        assert_eq!(current, 0, "current_calls should be 0 after all calls end");
    }

    #[tokio::test]
    async fn test_dynamic_concurrency_adjustment() {
        let config = create_test_config();
        let state = ServerState::new(config);

        let original_max = state.get_max_concurrency().await;
        assert_eq!(original_max, 10);

        // Reduce max concurrency
        state.set_max_concurrency(5).await;
        let new_max = state.get_max_concurrency().await;
        assert_eq!(new_max, 5);

        // Increase max concurrency
        state.set_max_concurrency(15).await;
        let increased_max = state.get_max_concurrency().await;
        assert_eq!(increased_max, 15);

        // Verify counters correctly decrement after load; record_call_start itself does
        // not enforce max_concurrency (the semaphore in handler.rs does), so we only
        // assert final state, not intermediate current_calls.
        let mut handles = Vec::new();
        for _ in 0..30 {
            let state = state.clone();
            handles.push(tokio::spawn(async move {
                let start = state.record_call_start("test_tool").await;
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                state.record_call_end("test_tool", start).await;
            }));
        }
        for h in handles {
            h.await.unwrap();
        }

        let current = state.get_current_calls().await;
        assert_eq!(
            current, 0,
            "current_calls should be 0 after all calls ended"
        );
    }

    #[tokio::test]
    async fn test_concurrent_tool_calls() {
        let config = create_test_config();
        let state = ServerState::new(config);
        state
            .init_tools(vec![("tool_a".to_string(), "Tool A".to_string(), false)])
            .await;

        let mut handles = Vec::new();
        for _ in 0..5 {
            let state = state.clone();
            handles.push(tokio::spawn(async move {
                let start = state.record_call_start("tool_a").await;
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                state.record_call_end("tool_a", start).await;
            }));
        }

        for h in handles {
            h.await.unwrap();
        }

        let status = state.get_tool_status("tool_a").await.unwrap();
        assert_eq!(
            status.call_count, 5,
            "call_count should be 5 after 5 concurrent calls"
        );
        assert_eq!(
            status.active_calls, 0,
            "active_calls should be 0 after all calls ended"
        );
        assert_eq!(
            state.get_current_calls().await,
            0,
            "current_calls should be 0 after all calls ended"
        );
    }

    #[tokio::test]
    async fn test_concurrency_limit() {
        let config = create_test_config();
        let state = ServerState::new(config);

        // Reduce max concurrency to 2
        state.set_max_concurrency(2).await;
        assert_eq!(state.get_max_concurrency().await, 2);

        // Start 3 calls (record_call_start does not block, it just increments)
        let mut starts = Vec::new();
        for _ in 0..3 {
            starts.push(state.record_call_start("any_tool").await);
        }
        assert_eq!(
            state.get_current_calls().await,
            3,
            "current_calls should reflect all started calls"
        );

        // End all calls via sync fallback to verify counter recovery
        for start in starts {
            state.record_call_end_sync("any_tool", start);
        }

        assert_eq!(
            state.get_current_calls().await,
            0,
            "current_calls should be 0 after sync end"
        );
        assert_eq!(state.get_max_concurrency().await, 2);
    }

    #[tokio::test]
    async fn test_call_guard_no_leak_on_panic() {
        let config = create_test_config();
        let state = ServerState::new(config);

        // Simulate a call start that would normally be paired with record_call_end,
        // but the async task panics before reaching it.
        let start = state.record_call_start("panic_tool").await;
        assert_eq!(
            state.get_current_calls().await,
            1,
            "current_calls should be 1 after start"
        );

        // CallGuard::drop uses record_call_end_sync when the runtime is unavailable.
        // We verify the sync path properly decrements counters to prevent leaks.
        state.record_call_end_sync("panic_tool", start);

        assert_eq!(
            state.get_current_calls().await,
            0,
            "current_calls leaked after record_call_end_sync"
        );
    }
}

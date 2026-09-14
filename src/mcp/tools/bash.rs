use crate::config::AppConfig;
use crate::mcp::state::ServerState;
use crate::utils::async_command::{
    AsyncCommandManager, OutputLine, StreamType, GLOBAL_ASYNC_COMMANDS, TIMEOUT_EXIT_SENTINEL,
};
use crate::utils::file_utils::{ensure_path_within_working_dir, is_path_within_working_dir};
use crate::utils::output_limiter::{truncate_total, DEFAULT_MAX_OUTPUT_CHARS};
use crate::utils::temp::{OutputSnapshotStore, StreamCapture};
use crate::utils::text_encoding::decode_console_text;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::JsonSchema;
use rmcp::service::RequestContext;
use rmcp::RoleServer;
use serde::Deserialize;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::SystemTime;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::broadcast;
use tokio::time::Duration;
use tracing::{info, warn};

const MAX_COMMAND_LENGTH: usize = 10000; // 10000 character command limit

/// Read buffer size for one async output stream.
const ASYNC_READ_CHUNK_BYTES: usize = 16 * 1024;

/// Maximum bytes of a single line handed to the live broadcast channel and the
/// 1000-line history. A line longer than this is emitted in fragments, so one
/// pathological line cannot pin unbounded memory in the monitor state.
const ASYNC_MAX_LINE_BYTES: usize = 16 * 1024;

/// Environment variable keys that are blocked from user modification
const BLOCKED_ENV_KEYS: &[&str] = &[
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "LD_AUDIT",
    "LD_PROFILE",
    "PATH",
    "PATHEXT",
    "HOME",
    "SHELL",
    "IFS",
    "ENV",
    "BASH_ENV",
    "PS4",
    "TMPDIR",
    "PYTHONPATH",
    "PYTHONHOME",
];

pub(crate) fn validate_env_key(key: &str) -> Result<(), String> {
    let upper = key.to_uppercase();
    if BLOCKED_ENV_KEYS.contains(&upper.as_str()) {
        return Err(format!(
            "Setting environment variable '{}' is not allowed for security reasons.",
            key
        ));
    }
    Ok(())
}

pub(crate) fn validate_env_entry<'a>(
    key: &str,
    value: &'a serde_json::Value,
) -> Result<&'a str, String> {
    validate_env_key(key)?;
    value.as_str().ok_or_else(|| {
        format!(
            "Environment variable '{}' must be a string value, got {}",
            key, value
        )
    })
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ExecuteCommandParams {
    /// Command to execute
    #[schemars(description = "The command to execute")]
    pub command: String,
    /// Working directory for the command (default: the server's working directory)
    #[schemars(description = "Working directory for the command")]
    pub cwd: Option<String>,
    /// Timeout in seconds (default: 30, max: 300)
    #[schemars(description = "Timeout in seconds (default: 30, max: 300)")]
    pub timeout: Option<u64>,
    /// Environment variables as key=value pairs
    #[schemars(description = "Environment variables as JSON object")]
    pub env: Option<serde_json::Map<String, serde_json::Value>>,
    /// Shell to use. On Windows: "cmd" (default), "powershell", "pwsh". On Unix: "sh" (default), "bash", "zsh".
    #[schemars(description = "Shell to use: cmd/powershell/pwsh on Windows; sh/bash/zsh on Unix")]
    pub shell: Option<String>,
    /// Custom shell executable path (e.g., C:\Tools\pwh.exe). Overrides `shell` when provided.
    #[schemars(description = "Custom shell executable path. Overrides shell when provided")]
    pub shell_path: Option<String>,
    /// Custom shell argument (e.g., -Command, /C). If not provided, inferred from shell type.
    #[schemars(description = "Custom shell argument. Inferred from shell type if not provided")]
    pub shell_arg: Option<String>,
    /// Alternative working directory (overrides cwd if both provided)
    #[schemars(description = "Alternative working directory (overrides cwd if both provided)")]
    pub working_dir: Option<String>,
    /// Content to pipe to the command's stdin
    #[schemars(description = "Content to pipe to the command's stdin")]
    pub stdin: Option<String>,
    /// Maximum characters in output before truncation (default: 50000)
    #[schemars(description = "Maximum characters in output before truncation (default: 50000)")]
    pub max_output_chars: Option<usize>,
    /// Execute asynchronously and return a command_id for monitoring (default: false)
    #[schemars(
        description = "Execute asynchronously and return a command_id for monitoring (default: false)"
    )]
    pub async_mode: Option<bool>,
    /// Short description for the background task
    #[schemars(
        description = "A short description for the background task (stored with the command id and echoed by Monitor)."
    )]
    pub description: Option<String>,
    /// Disable the process timeout (async_mode only)
    #[schemars(
        description = "If true, no timeout is applied to the background command (async_mode only) and its state is exempt from idle cleanup."
    )]
    pub disable_timeout: Option<bool>,
}

/// Truncate output if too large (UTF-8 safe).
///
/// Thin wrapper over the unified limiter [`truncate_total`]; the marker text
/// contract is owned by `utils::output_limiter` and locked byte-for-byte by
/// its tests.
fn truncate_output(output: String, max_chars: usize) -> String {
    truncate_total(&output, max_chars).0
}

/// Default non-interactive environment injected into every spawned shell.
///
/// Keeps child output deterministic (no ANSI colors, no terminal tricks) and
/// stops git from blocking on credential prompts. `TERM` is only meaningful
/// on Unix. User-supplied env entries are applied afterwards and win.
fn non_interactive_env_defaults() -> Vec<(&'static str, &'static str)> {
    #[cfg(unix)]
    {
        vec![
            ("NO_COLOR", "1"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("TERM", "dumb"),
        ]
    }
    #[cfg(not(unix))]
    {
        vec![("NO_COLOR", "1"), ("GIT_TERMINAL_PROMPT", "0")]
    }
}

/// Build the async-mode start response: the original contract text plus the
/// child pid and pull-based completion guidance (this project has no push
/// notification — poll Monitor only when needed, prefer other work first).
/// The optional `description` line is appended last and omitted when absent.
fn async_start_message(command_id: &str, pid: Option<u32>, description: Option<&str>) -> String {
    let pid_text = pid
        .map(|p| p.to_string())
        .unwrap_or_else(|| "unknown".to_string());
    let mut message = format!(
        "Command started in async mode. Use Monitor tool with command_id: {}\npid: {}\nnext_step: completion is not pushed automatically — poll Monitor(wait) only when needed; prefer doing other work first",
        command_id, pid_text
    );
    if let Some(description) = description {
        message.push_str(&format!("\ndescription: {}", description));
    }
    message
}

/// Response for a sync command whose timeout elapsed: the process was **not**
/// killed, it is now tracked like an async command (A1).
fn converted_to_background_message(
    command_id: &str,
    pid: Option<u32>,
    timeout_secs: u64,
    description: Option<&str>,
) -> String {
    format!(
        "Command exceeded the {}s timeout and was converted to a background command (it keeps running, no timeout is applied).\n{}",
        timeout_secs,
        async_start_message(command_id, pid, description)
    )
}

/// Generate a fresh Monitor command id.
fn next_command_id() -> String {
    format!(
        "cmd_{}",
        SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
    )
}

/// A spawned child plus the parameters of its background lifecycle.
///
/// The stdout/stderr pipes are carried explicitly because a sync run converted
/// to the background (A1) has already taken them from the child before the
/// lifecycle starts.
struct MonitoredCommand {
    command_id: String,
    child: tokio::process::Child,
    stdout: Option<tokio::process::ChildStdout>,
    stderr: Option<tokio::process::ChildStderr>,
    /// Bytes already read from the pipe before this lifecycle started (empty for
    /// a freshly spawned `async_mode` child; non-empty when a sync run was
    /// converted to the background after its timeout, F5-P2).
    stdout_pre: Vec<u8>,
    stderr_pre: Vec<u8>,
    pid: Option<u32>,
    tx: broadcast::Sender<OutputLine>,
    timeout: Option<u64>,
    max_output: usize,
}

impl MonitoredCommand {
    /// Take the child's pipes (freshly spawned `async_mode` child).
    fn take_pipes(
        command_id: String,
        mut child: tokio::process::Child,
        pid: Option<u32>,
        tx: broadcast::Sender<OutputLine>,
        timeout: Option<u64>,
        max_output: usize,
    ) -> Self {
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        Self {
            command_id,
            child,
            stdout,
            stderr,
            stdout_pre: Vec::new(),
            stderr_pre: Vec::new(),
            pid,
            tx,
            timeout,
            max_output,
        }
    }
}

/// Run the background lifecycle of a registered command: stream stdout/stderr
/// into the live channel and the bounded capture, wait for the child (no
/// timeout when `timeout` is `None`), publish the full-output snapshot and the
/// exit code.
///
/// Shared by `async_mode` runs and by sync runs converted to the background
/// after their timeout elapsed (A1).
fn spawn_monitored_lifecycle(monitored: MonitoredCommand) {
    let MonitoredCommand {
        command_id,
        mut child,
        stdout,
        stderr,
        stdout_pre,
        stderr_pre,
        pid,
        tx,
        timeout,
        max_output,
    } = monitored;

    tokio::spawn(async move {
        // Spawn streaming readers: bounded capture (spill-to-disk) plus
        // line-by-line emission for the live channel and history.
        //
        // A converted sync run already read a prefix of both pipes into memory;
        // chaining it in front of the live reader reproduces the original byte
        // stream exactly (line splitting and the snapshot see no seam), so the
        // pre-timeout output is neither lost nor duplicated.
        let tx_stdout = tx.clone();
        let tx_stderr = tx.clone();
        let cid_stdout = command_id.clone();
        let cid_stderr = command_id.clone();
        let capture_enabled = max_output > 0;
        let stdout_task = tokio::spawn(async move {
            let capture = StreamCapture::new(&cid_stdout, "stdout", capture_enabled);
            match stdout {
                Some(reader) => {
                    let reader = tokio::io::AsyncReadExt::chain(&stdout_pre[..], reader);
                    pump_stream(reader, StreamType::Stdout, tx_stdout, cid_stdout, capture).await
                }
                None => {
                    if stdout_pre.is_empty() {
                        capture
                    } else {
                        pump_stream(&stdout_pre[..], StreamType::Stdout, tx_stdout, cid_stdout, capture)
                            .await
                    }
                }
            }
        });
        let stderr_task = tokio::spawn(async move {
            let capture = StreamCapture::new(&cid_stderr, "stderr", capture_enabled);
            match stderr {
                Some(reader) => {
                    let reader = tokio::io::AsyncReadExt::chain(&stderr_pre[..], reader);
                    pump_stream(reader, StreamType::Stderr, tx_stderr, cid_stderr, capture).await
                }
                None => {
                    if stderr_pre.is_empty() {
                        capture
                    } else {
                        pump_stream(&stderr_pre[..], StreamType::Stderr, tx_stderr, cid_stderr, capture)
                            .await
                    }
                }
            }
        });

        // Wait for child to exit (with or without a timeout).
        //
        // A `Some(cmd_timeout)` is the watchdog of `async_mode` (E-SYS-08): the
        // process tree is killed when it elapses, but everything produced before
        // the timeout is kept — the readers below still drain the pipes, and the
        // timeout notice is emitted through `emit_output_line` so it lands in the
        // Monitor history as well as on the live channel (it used to reach only
        // live subscribers and vanish from `wait`/`stream` output).
        let exit_code = match timeout {
            Some(cmd_timeout) => {
                match tokio::time::timeout(Duration::from_secs(cmd_timeout), child.wait()).await {
                    Ok(Ok(status)) => status.code().unwrap_or(-1),
                    Ok(Err(e)) => {
                        emit_output_line(
                            &StreamType::Stderr,
                            format!("Process wait error: {}", e).as_bytes(),
                            &tx,
                            &command_id,
                        )
                        .await;
                        -1
                    }
                    Err(_) => {
                        // Timeout: kill the process tree
                        if let Some(p) = pid {
                            let _ = AsyncCommandManager::send_signal(p, "kill").await;
                        } else {
                            child.start_kill().ok();
                        }
                        emit_output_line(
                            &StreamType::Stderr,
                            format!(
                                "Command timed out after {} seconds: the timeout watchdog killed the process tree. Output produced before the timeout is preserved; use disable_timeout=true to run without a timeout.",
                                cmd_timeout
                            )
                            .as_bytes(),
                            &tx,
                            &command_id,
                        )
                        .await;
                        // Reap the child; the exit status itself is meaningless
                        // after a forced kill, so the terminal state is reported
                        // through the timeout sentinel instead (Monitor maps it
                        // to "timed out (killed by the timeout watchdog)").
                        let _ = child.wait().await;
                        TIMEOUT_EXIT_SENTINEL
                    }
                }
            }
            None => match child.wait().await {
                Ok(status) => status.code().unwrap_or(-1),
                Err(e) => {
                    emit_output_line(
                        &StreamType::Stderr,
                        format!("Process wait error: {}", e).as_bytes(),
                        &tx,
                        &command_id,
                    )
                    .await;
                    -1
                }
            },
        };

        // Wait for the reader tasks to drain the pipes. A JoinError only
        // happens on panic/abort; drop that capture (and its spool file)
        // and report the command result without a snapshot.
        match tokio::join!(stdout_task, stderr_task) {
            (Ok(stdout_capture), Ok(stderr_capture)) => {
                save_async_full_output(&command_id, stdout_capture, stderr_capture, max_output)
                    .await;
            }
            (stdout, stderr) => {
                if let Ok(capture) = stdout {
                    capture.discard().await;
                }
                if let Ok(capture) = stderr {
                    capture.discard().await;
                }
            }
        }

        // Update monitor state (first-writer-wins to avoid races with monitor::signal)
        let mut manager = GLOBAL_ASYNC_COMMANDS.lock().await;
        manager.try_set_exit_code(&command_id, exit_code);

        // Cleanup: drop tx to allow channel to close gracefully
        drop(tx);
    });
}

/// Save a full-output snapshot when the output exceeded `max_output` and
/// build the trailing response block pointing at it.
///
/// Returns an empty string when nothing was saved: within the limit,
/// unlimited mode (`max_output == 0`), or snapshot write failure.
fn try_save_full_output(stdout_full: &str, stderr_full: &str, max_output: usize) -> String {
    if max_output == 0 {
        return String::new();
    }
    let over_limit =
        stdout_full.chars().count() > max_output || stderr_full.chars().count() > max_output;
    if !over_limit {
        return String::new();
    }
    match OutputSnapshotStore::save(stdout_full, stderr_full) {
        Ok(path) => OutputSnapshotStore::saved_block(&path),
        Err(e) => {
            warn!("[AUDIT] Failed to save full output snapshot: {}", e);
            String::new()
        }
    }
}

/// Publish the full async output as a snapshot when it exceeded `max_output`,
/// streaming from the bounded captures (which may have spilled to disk) so the
/// whole output never has to be resident in memory.
///
/// Best-effort only: a snapshot write failure is audited and the async
/// command result is reported from memory as usual.
async fn save_async_full_output(
    command_id: &str,
    stdout_capture: StreamCapture,
    stderr_capture: StreamCapture,
    max_output: usize,
) {
    if max_output == 0 {
        return;
    }
    if stdout_capture.failed() || stderr_capture.failed() {
        warn!(
            "[AUDIT] Async output capture failed; no snapshot for command_id={}",
            command_id
        );
        stdout_capture.discard().await;
        stderr_capture.discard().await;
        return;
    }
    let over_limit =
        stdout_capture.char_count() > max_output || stderr_capture.char_count() > max_output;
    if !over_limit {
        stdout_capture.discard().await;
        stderr_capture.discard().await;
        return;
    }
    let stdout = stdout_capture.into_source();
    let stderr = stderr_capture.into_source();
    match OutputSnapshotStore::save_streamed(command_id, stdout, stderr).await {
        Ok(path) => info!(
            "[AUDIT] Saved async full output snapshot: command_id={}, path={}",
            command_id,
            path.display()
        ),
        Err(e) => warn!(
            "[AUDIT] Failed to save async full output snapshot: command_id={}, error={}",
            command_id, e
        ),
    }
}

/// Pump one async output stream with bounded memory.
///
/// Raw bytes feed `capture` (which spills to disk past its in-memory limit and
/// decodes invalid UTF-8 lossily), so the snapshot keeps every byte the child
/// produced. Newline-delimited text is additionally emitted to the live
/// broadcast channel and the history ring; an oversized line is split into
/// [`ASYNC_MAX_LINE_BYTES`] fragments.
async fn pump_stream<R>(
    reader: R,
    stream: StreamType,
    tx: broadcast::Sender<OutputLine>,
    command_id: String,
    mut capture: StreamCapture,
) -> StreamCapture
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;

    let mut reader = tokio::io::BufReader::with_capacity(ASYNC_READ_CHUNK_BYTES, reader);
    let mut chunk = vec![0u8; ASYNC_READ_CHUNK_BYTES];
    let mut line: Vec<u8> = Vec::new();
    loop {
        let read = match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                warn!(
                    "[AUDIT] Async output read error (command_id={}): {}",
                    command_id, e
                );
                break;
            }
        };
        capture.push(&chunk[..read]).await;
        let mut start = 0;
        while let Some(offset) = chunk[start..read].iter().position(|&b| b == b'\n') {
            let end = start + offset;
            line.extend_from_slice(&chunk[start..end]);
            emit_output_line(&stream, &line, &tx, &command_id).await;
            line.clear();
            start = end + 1;
        }
        line.extend_from_slice(&chunk[start..read]);
        if line.len() >= ASYNC_MAX_LINE_BYTES {
            emit_output_line(&stream, &line, &tx, &command_id).await;
            line.clear();
        }
    }
    if !line.is_empty() {
        emit_output_line(&stream, &line, &tx, &command_id).await;
    }
    capture.finish().await;
    capture
}

/// Emit one line (or line fragment) to the broadcast channel and the history.
///
/// A single trailing `\r` is stripped so CRLF output is displayed the way the
/// previous `lines()`-based reader displayed it; the raw stream capture (and
/// therefore the on-disk snapshot) keeps the original bytes.
async fn emit_output_line(
    stream: &StreamType,
    bytes: &[u8],
    tx: &broadcast::Sender<OutputLine>,
    command_id: &str,
) {
    let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
    let out = OutputLine {
        stream: stream.clone(),
        line: decode_console_text(bytes),
    };
    let _ = tx.send(out.clone());
    let mut manager = GLOBAL_ASYNC_COMMANDS.lock().await;
    if let Some(state) = manager.states.get_mut(command_id) {
        state.last_activity = std::time::Instant::now();
        state.output_history.push_back(out);
        if state.output_history.len() > 1000 {
            state.output_history.pop_front();
        }
    }
}

/// Lightweight shell-like token splitter.
/// Handles single quotes, double quotes, backslash escapes, and tabs.
fn split_shell_tokens(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let mut escape_next = false;

    for c in input.chars() {
        if escape_next {
            current.push(c);
            escape_next = false;
            continue;
        }

        match c {
            '\\' if !in_single_quote => {
                escape_next = true;
                current.push(c);
            }
            '\'' if !in_double_quote => {
                in_single_quote = !in_single_quote;
                current.push(c);
            }
            '"' if !in_single_quote => {
                in_double_quote = !in_double_quote;
                current.push(c);
            }
            c if !in_single_quote && !in_double_quote && c.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            _ => {
                current.push(c);
            }
        }
    }

    if !current.is_empty() {
        tokens.push(current);
    }

    tokens
}

/// Scan for evasion patterns that may bypass token-based detection.
/// Returns a risk score (0 = normal, >0 = suspicious).
fn scan_command_risk(command: &str) -> u32 {
    let mut score = 0;
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let mut escape_next = false;

    for c in command.chars() {
        if escape_next {
            escape_next = false;
            continue;
        }
        match c {
            '\\' if in_double_quote => escape_next = true,
            '\'' if !in_double_quote && !escape_next => in_single_quote = !in_single_quote,
            '"' if !in_single_quote && !escape_next => in_double_quote = !in_double_quote,
            '\t' if !in_single_quote && !in_double_quote => score += 1,
            '\u{00A0}' | '\u{2000}'..='\u{200A}' | '\u{3000}' | '\u{FEFF}'
                if !in_single_quote && !in_double_quote =>
            {
                score += 1
            }
            _ => {}
        }
    }

    // Detect $IFS variable usage (common evasion technique)
    if command.contains("$IFS") {
        score += 2;
    }

    score
}

/// Detect dangerous prefixes like `source`, `. `, `eval`, backtick execution.
fn has_script_prefix(command: &str) -> bool {
    let trimmed = command.trim_start();
    let lower = trimmed.to_lowercase();

    // source / eval followed by whitespace
    if lower.starts_with("source ")
        || lower.starts_with("source\t")
        || lower.starts_with("eval ")
        || lower.starts_with("eval\t")
    {
        return true;
    }
    // `. ` or `.\t` at start (avoid matching `.hidden` files)
    if trimmed.starts_with(". ") || trimmed.starts_with(".\t") {
        return true;
    }
    // backtick command substitution at start
    if trimmed.starts_with('`') {
        return true;
    }

    false
}

/// Check whether a path is a known system shell path.
fn is_system_shell_path(path: &Path) -> bool {
    let path_str = path.to_string_lossy();
    #[cfg(unix)]
    {
        let system_dirs = [
            "/bin/",
            "/usr/bin/",
            "/usr/local/bin/",
            "/sbin/",
            "/usr/sbin/",
        ];
        system_dirs.iter().any(|dir| path_str.starts_with(dir))
    }
    #[cfg(windows)]
    {
        let lower = path_str.to_lowercase();
        lower.starts_with(r"c:\windows\system32\") || lower.starts_with(r"c:\windows\syswow64\")
    }
}

/// Shell names accepted by the `shell` parameter on this platform (the
/// documented value domain; `shell_arg`/`shell_path` override `shell`).
fn supported_shell_names() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &["cmd", "powershell", "pwsh"]
    }
    #[cfg(not(windows))]
    {
        &["sh", "bash", "zsh"]
    }
}

/// Build the E-SYS-05 spawn error: always name the executable, and for a missing
/// program point at the shell selection so "program not found" is actionable.
fn spawn_error(program: &str, error: &std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::NotFound {
        format!(
            "Failed to spawn command: program not found: '{}'. Check that the shell is installed and available on PATH (supported shell values on this platform: {}).",
            program,
            supported_shell_names().join(", ")
        )
    } else {
        format!("Failed to spawn command '{}': {}", program, error)
    }
}

/// Determine shell executable and argument based on platform and user request.
/// Priority: shell_arg > shell_path (with inference) > shell shortcut > default
fn resolve_shell(
    shell: Option<&str>,
    shell_path: Option<&str>,
    shell_arg: Option<&str>,
    working_dir: Option<&Path>,
) -> Result<(String, String), String> {
    if let Some(arg) = shell_arg {
        let dangerous = [';', '|', '&', '`', '$', '(', ')', '<', '>', '\n', '\r'];
        if arg.chars().any(|c| dangerous.contains(&c)) {
            return Err("Shell argument contains dangerous characters".to_string());
        }
        let exec = shell_path.map(|s| s.to_string()).unwrap_or_else(|| {
            if arg == "/C" || arg == "/c" {
                "cmd".to_string()
            } else if cfg!(windows) {
                "powershell.exe".to_string()
            } else {
                "sh".to_string()
            }
        });
        return Ok((exec, arg.to_string()));
    }

    // If shell_path is provided, infer argument from executable name
    if let Some(path_str) = shell_path {
        let path = std::path::Path::new(path_str);

        // 1. Dangerous characters check (includes space and tab)
        let dangerous_chars = [
            ';', '|', '&', '`', '$', '(', ')', '<', '>', '\n', '\r', ' ', '\t',
        ];
        if path_str.chars().any(|c| dangerous_chars.contains(&c)) {
            return Err(format!(
                "Custom shell path contains dangerous characters: {}",
                path_str
            ));
        }

        // 2. Path traversal check
        if path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(format!(
                "Custom shell path contains path traversal ('..'): {}",
                path_str
            ));
        }

        // 3. Must be absolute path
        if !path.is_absolute() {
            return Err(format!(
                "Custom shell path must be an absolute path: {}",
                path_str
            ));
        }

        // 4. Must exist
        if !path.exists() {
            return Err(format!("Custom shell path does not exist: {}", path_str));
        }

        // 5. Must be a system shell path or within working_dir
        if !is_system_shell_path(path) {
            if let Some(wd) = working_dir {
                if !is_path_within_working_dir(path, wd) {
                    return Err(format!(
                        "Custom shell path must be within the working directory or a system shell path: {}",
                        path_str
                    ));
                }
            } else {
                return Err(format!(
                    "Custom shell path must be a system shell path when no working directory is provided: {}",
                    path_str
                ));
            }
        }

        let file_stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let uses_powershell =
            file_stem == "powershell" || file_stem == "pwsh" || file_stem == "pwh";
        let arg = if uses_powershell {
            "-Command".to_string()
        } else {
            #[cfg(windows)]
            {
                "/C".to_string()
            }
            #[cfg(not(windows))]
            {
                "-c".to_string()
            }
        };
        return Ok((path_str.to_string(), arg));
    }

    // Fall back to shell shortcut name. E-SYS-03: an unknown name must error
    // instead of silently falling back to the platform default shell — a typo
    // (`zsh` on Windows, `definitely-not-a-shell`) would otherwise run the
    // command in a different interpreter than the caller asked for.
    let shell_token = match shell {
        Some(raw) => {
            let normalized = raw.trim().to_ascii_lowercase();
            if !supported_shell_names().contains(&normalized.as_str()) {
                return Err(format!(
                    "Invalid shell '{}'. Supported values on this platform: {}. Omit 'shell' to use the platform default; 'shell_path' overrides 'shell' for a custom executable.",
                    raw,
                    supported_shell_names().join(", ")
                ));
            }
            Some(normalized)
        }
        None => None,
    };

    #[cfg(windows)]
    {
        let result = match shell_token.as_deref() {
            Some("powershell") => ("powershell.exe".to_string(), "-Command".to_string()),
            Some("pwsh") => ("pwsh.exe".to_string(), "-Command".to_string()),
            _ => ("cmd".to_string(), "/C".to_string()),
        };
        Ok(result)
    }
    #[cfg(not(windows))]
    {
        let result = match shell_token.as_deref() {
            Some("bash") => ("bash".to_string(), "-c".to_string()),
            Some("zsh") => ("zsh".to_string(), "-c".to_string()),
            _ => ("sh".to_string(), "-c".to_string()),
        };
        Ok(result)
    }
}

/// Append the shell invocation to `cmd`, preserving the command string where
/// the shell needs it.
///
/// On Windows `Command` serializes arguments with MSVC CRT quoting rules: an
/// embedded `"` becomes `\"`, which `cmd.exe /C` does not understand, so
/// `echo "hello world"` used to reach the shell as literal `\"hello world\"`.
/// For the cmd family the command string is therefore appended with
/// `raw_arg` (plain `cmd /C` semantics, matching what a user would type in a
/// real console); other shells keep the CRT-quoted path. The `/C` semantics
/// resolved by [`resolve_shell`] are unchanged.
fn apply_shell_command(cmd: &mut Command, shell_exec: &str, shell_arg: &str, command: &str) {
    #[cfg(windows)]
    {
        let is_cmd = Path::new(shell_exec)
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("cmd"));
        if is_cmd {
            cmd.arg(shell_arg);
            cmd.raw_arg(command);
            return;
        }
    }
    cmd.arg(shell_arg).arg(command);
}

/// Heuristic detection of commands that invoke a shell interpreter to execute a script file.
/// This prevents trivial bypass of dangerous-command filters by hiding malicious commands
/// inside script files (e.g., `sh evil.sh` where `evil.sh` contains `rm -rf /`).
/// Returns (is_script_execution, risk_score).
fn is_script_execution(command: &str, shell_exec: &str, _shell_arg: &str) -> (bool, u32) {
    let trimmed = command.trim();
    let tokens = split_shell_tokens(trimmed);
    if tokens.is_empty() {
        return (false, scan_command_risk(command));
    }
    let first = tokens[0].to_lowercase();
    let exec_lower = shell_exec.to_lowercase();

    // Check for dangerous prefixes (handles cases like `. file.sh` without space parsing issues)
    if has_script_prefix(command) {
        return (true, scan_command_risk(command));
    }

    let risk = scan_command_risk(command);

    // Unix: explicit shell invocation with a script file argument.
    // We stop processing tokens if we see -c/-C because that indicates a command string,
    // not a script file, which minimizes false positives.
    #[cfg(not(windows))]
    {
        if ["sh", "bash", "zsh", "ksh", "dash", "csh", "tcsh"].contains(&first.as_str()) {
            for token in &tokens[1..] {
                let stripped = token.trim_matches(|c| c == '"' || c == '\'');
                if stripped == "-c" || stripped == "-C" {
                    break;
                }
                if !stripped.starts_with('-') {
                    return (true, risk);
                }
            }
        }

        // If the outer shell is a Unix shell and the command string is a single script file path.
        if exec_lower == "sh"
            || exec_lower == "bash"
            || exec_lower == "zsh"
            || exec_lower == "ksh"
            || exec_lower == "dash"
            || exec_lower.ends_with("/sh")
            || exec_lower.ends_with("/bash")
            || exec_lower.ends_with("/zsh")
            || exec_lower.ends_with("/ksh")
            || exec_lower.ends_with("/dash")
        {
            if tokens.len() == 1 {
                let t = tokens[0]
                    .trim_matches(|c| c == '"' || c == '\'')
                    .to_lowercase();
                if t.ends_with(".sh") || t.ends_with(".bash") || t.ends_with(".zsh") {
                    return (true, risk);
                }
            }
        }
    }

    // Windows: nested cmd /C|/K or powershell -File|-Command with a script file.
    #[cfg(windows)]
    {
        if (first == "cmd" || first == "cmd.exe") && tokens.len() >= 3 {
            let arg = tokens[1].to_lowercase();
            if arg == "/c" || arg == "/k" {
                let mut idx = 2;
                let next = tokens[idx]
                    .trim_matches(|c| c == '"' || c == '\'')
                    .to_lowercase();
                if next == "call" || next == "start" {
                    idx += 1;
                }
                if idx < tokens.len() {
                    let script = tokens[idx]
                        .trim_matches(|c| c == '"' || c == '\'')
                        .to_lowercase();
                    if script.ends_with(".bat")
                        || script.ends_with(".cmd")
                        || script.ends_with(".ps1")
                    {
                        return (true, risk);
                    }
                }
            }
        }

        if first == "powershell"
            || first == "powershell.exe"
            || first == "pwsh"
            || first == "pwsh.exe"
        {
            for (i, token) in tokens.iter().enumerate() {
                let t = token.to_lowercase();
                if (t == "-file" || t == "-command") && i + 1 < tokens.len() {
                    let script = tokens[i + 1]
                        .trim_matches(|c| c == '"' || c == '\'')
                        .to_lowercase();
                    if script.ends_with(".bat")
                        || script.ends_with(".cmd")
                        || script.ends_with(".ps1")
                    {
                        return (true, risk);
                    }
                }
            }
        }

        // If the outer shell is cmd and the command is a batch file execution.
        if exec_lower == "cmd" || exec_lower == "cmd.exe" {
            if tokens.len() == 1 {
                let t = tokens[0]
                    .trim_matches(|c| c == '"' || c == '\'')
                    .to_lowercase();
                if t.ends_with(".bat") || t.ends_with(".cmd") {
                    return (true, risk);
                }
            }
            if tokens.len() == 2 && tokens[0].eq_ignore_ascii_case("call") {
                let t = tokens[1]
                    .trim_matches(|c| c == '"' || c == '\'')
                    .to_lowercase();
                if t.ends_with(".bat") || t.ends_with(".cmd") {
                    return (true, risk);
                }
            }
        }

        // If the outer shell is PowerShell and the command is a ps1 execution.
        if (exec_lower.ends_with("powershell.exe") || exec_lower.ends_with("pwsh.exe"))
            && tokens.len() == 1
        {
            let t = tokens[0]
                .trim_matches(|c| c == '"' || c == '\'')
                .to_lowercase();
            if t.ends_with(".ps1") {
                return (true, risk);
            }
        }
    }

    (false, risk)
}

pub async fn execute_command(
    params: Parameters<ExecuteCommandParams>,
    working_dir: &Path,
    state: Arc<ServerState>,
    _context: RequestContext<RoleServer>,
) -> Result<CallToolResult, String> {
    let params = params.0;
    let timeout_secs = params.timeout.unwrap_or(30).min(300);
    let cwd = params.cwd.as_deref().unwrap_or(".");
    let effective_cwd = params.working_dir.as_deref().unwrap_or(cwd);
    if params.cwd.is_some() && params.working_dir.is_some() {
        warn!(
            "[AUDIT] working_dir overrides cwd: cwd={:?}, working_dir={:?}",
            params.cwd, params.working_dir
        );
    }
    // Resolve "." to the actual working directory so canonicalize works correctly
    let effective_cwd_path = if effective_cwd == "." {
        working_dir.to_path_buf()
    } else {
        Path::new(effective_cwd).to_path_buf()
    };
    let command = params.command.trim();
    if command.chars().count() > MAX_COMMAND_LENGTH {
        return Err(format!(
            "Command exceeds maximum length of {} characters",
            MAX_COMMAND_LENGTH
        ));
    }
    let shell = params.shell.as_deref();
    let shell_path = params.shell_path.as_deref();
    let shell_arg_param = params.shell_arg.as_deref();
    let max_output = params.max_output_chars.unwrap_or(DEFAULT_MAX_OUTPUT_CHARS);

    // Resolve shell early so we can inspect the command for script-execution patterns
    let (shell_exec, shell_arg) = resolve_shell(
        shell,
        shell_path,
        shell_arg_param,
        Some(&effective_cwd_path),
    )?;

    // Audit log
    info!(
        "[AUDIT] Execute command attempt: cwd={}, command={}, shell={:?}, shell_path={:?}, shell_arg={:?}",
        effective_cwd, command, shell, shell_path, shell_arg_param
    );

    // Security check 1: resolve the working directory inside the allowed root.
    // `ensure_path_within_working_dir` anchors relative inputs at `working_dir`
    // and resolves paths that do not exist yet, so the classified path below is
    // also the one the child process is started in.
    let resolved_cwd = match ensure_path_within_working_dir(&effective_cwd_path, working_dir) {
        Ok(resolved) => resolved,
        Err(_) => {
            warn!(
                "[AUDIT] Rejected command - outside working dir: cwd={}, command={}",
                effective_cwd, command
            );
            return Err(format!(
                "Working directory '{}' is outside the allowed working directory",
                effective_cwd
            ));
        }
    };
    if !resolved_cwd.exists() {
        warn!(
            "[AUDIT] Rejected command - working dir does not exist: cwd={}, resolved={}, command={}",
            effective_cwd,
            resolved_cwd.display(),
            command
        );
        return Err(format!(
            "Working directory '{}' does not exist",
            effective_cwd
        ));
    }
    if !resolved_cwd.is_dir() {
        warn!(
            "[AUDIT] Rejected command - working dir is not a directory: cwd={}, resolved={}, command={}",
            effective_cwd,
            resolved_cwd.display(),
            command
        );
        return Err(format!(
            "Working directory '{}' is not a directory",
            effective_cwd
        ));
    }

    // Security check 2: check for dangerous commands, aware of the shell this
    // call actually runs in — a bare cmdlet under `shell="powershell"` is a
    // complete command even though the text never names the interpreter (H28).
    let config = state.config.read().await;
    let dangerous_check =
        config.check_dangerous_command_in_shell(command, &shell_exec, &shell_arg);
    drop(config);

    if let Some(dangerous_id) = dangerous_check {
        if state
            .confirm_and_remove_pending_command(command, effective_cwd, shell_path, shell_arg_param)
            .await
        {
            warn!(
                "[AUDIT] Dangerous command executed after confirmation: id={}, command={}",
                dangerous_id, command
            );
        } else {
            state
                .add_pending_command(command, effective_cwd, shell_path, shell_arg_param)
                .await;

            let cmd_name = AppConfig::get_dangerous_command_name(dangerous_id)
                .unwrap_or("Unknown dangerous command");

            info!(
                "[AUDIT] Dangerous command pending confirmation: id={}, command={}",
                dangerous_id, command
            );

            return Err(format!(
                "Security Warning: Dangerous command '{}' detected.\n\
                \n\
                Command: {}\n\
                \n\
                This command may cause damage to the system or data. Please confirm with the user whether to execute this command.\n\
                \n\
                If the user agrees, please call the Bash tool again with the same parameters to confirm execution.",
                cmd_name, command
            ));
        }
    }

    // Security check 3b: heuristic detection of script-file execution
    let (is_script, script_risk) = is_script_execution(command, &shell_exec, &shell_arg);
    if is_script || script_risk > 0 {
        if state
            .confirm_and_remove_pending_command(command, effective_cwd, shell_path, shell_arg_param)
            .await
        {
            warn!(
                "[AUDIT] Script execution command executed after confirmation: command={}",
                command
            );
        } else {
            state
                .add_pending_command(command, effective_cwd, shell_path, shell_arg_param)
                .await;

            info!(
                "[AUDIT] Script execution command pending confirmation: command={}",
                command
            );

            let reason = if is_script {
                "Script execution detected.".to_string()
            } else {
                "Suspicious command evasion patterns detected (tabs, unicode homoglyphs, or $IFS usage).".to_string()
            };

            return Err(format!(
                "Security Warning: {}\n\
                \n\
                Command: {}\n\
                \n\
                Executing a script file or evasive command may bypass command safety checks. Please confirm with the user whether to execute this command.\n\
                \n\
                If the user agrees, please call the Bash tool again with the same parameters to confirm execution.",
                reason, command
            ));
        }
    }

    // Security check 4: custom shell path gated behind config toggle
    if shell_path.is_some() && !state.is_custom_shell_enabled().await {
        return Err(
            "Custom shell executable path is disabled. Enable it via WebUI or --custom-shell-enabled."
                .to_string(),
        );
    }

    // Async mode: spawn child directly with streaming output
    if params.async_mode.unwrap_or(false) {
        let command_id = format!(
            "cmd_{}",
            SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
        );
        let (tx, _rx) = broadcast::channel(64);

        // Build and spawn child
        let mut cmd = Command::new(&shell_exec);
        apply_shell_command(&mut cmd, &shell_exec, &shell_arg, command);
        cmd.current_dir(&resolved_cwd);
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        cmd.kill_on_drop(true);
        if params.stdin.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }
        // Non-interactive defaults first; user env below overrides same-named keys.
        for (key, value) in non_interactive_env_defaults() {
            cmd.env(key, value);
        }
        if let Some(ref env_vars) = params.env {
            for (key, value) in env_vars {
                let s = validate_env_entry(key, value)?;
                cmd.env(key, s);
            }
        }

        #[cfg(unix)]
        {
            use tokio::process::unix::CommandExt;
            unsafe {
                cmd.unsafe_pre_exec(|| {
                    if libc::setpgid(0, 0) != 0 {
                        warn!("Failed to create new process group via setpgid");
                    }
                    Ok(())
                });
            }
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| spawn_error(&shell_exec, &e))?;

        let pid = child.id();

        // Write stdin if provided
        if let Some(stdin_content) = params.stdin {
            if let Some(mut stdin) = child.stdin.take() {
                stdin
                    .write_all(stdin_content.as_bytes())
                    .await
                    .map_err(|e| format!("Failed to write to stdin: {}", e))?;
            }
        }

        // Register in global manager (the manager returns the id actually
        // stored, which may carry a collision suffix).
        let persistent = params.disable_timeout.unwrap_or(false);
        let command_id = {
            let mut manager = GLOBAL_ASYNC_COMMANDS.lock().await;
            match manager.register(
                command_id,
                pid,
                tx.clone(),
                params.description.clone(),
                persistent,
            ) {
                Ok(id) => id,
                Err(e) => {
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                    return Err(e);
                }
            }
        };

        // `disable_timeout` removes the process timeout entirely; otherwise the
        // async branch keeps its historical timeout-and-kill behavior.
        let monitor_timeout = if persistent { None } else { Some(timeout_secs) };
        spawn_monitored_lifecycle(MonitoredCommand::take_pipes(
            command_id.clone(),
            child,
            pid,
            tx,
            monitor_timeout,
            max_output,
        ));

        info!(
            "[AUDIT] Command started in async mode: id={}, pid={:?}, cwd={}, resolved_cwd={}, command={}, persistent={}",
            command_id,
            pid,
            effective_cwd,
            resolved_cwd.display(),
            command,
            persistent
        );

        return Ok(CallToolResult::success(vec![
            rmcp::model::ContentBlock::text(async_start_message(
                &command_id,
                pid,
                params.description.as_deref(),
            )),
        ]));
    }

    // Sync mode: build and execute command
    let mut cmd = Command::new(&shell_exec);
    apply_shell_command(&mut cmd, &shell_exec, &shell_arg, command);
    cmd.current_dir(&resolved_cwd);
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    // Non-interactive defaults first; user env below overrides same-named keys.
    for (key, value) in non_interactive_env_defaults() {
        cmd.env(key, value);
    }

    // Set environment variables (only string values allowed)
    if let Some(ref env_vars) = params.env {
        for (key, value) in env_vars {
            let s = validate_env_entry(key, value)?;
            cmd.env(key, s);
        }
    }

    #[cfg(unix)]
    {
        use tokio::process::unix::CommandExt;
        unsafe {
            cmd.unsafe_pre_exec(|| {
                if libc::setpgid(0, 0) != 0 {
                    warn!("Failed to create new process group via setpgid");
                }
                Ok(())
            });
        }
    }

    // A1: a timeout no longer kills the process. The child is handed back and
    // converted into a Monitor-tracked background command instead, so long
    // tasks survive their `timeout` window.
    let output = match crate::utils::async_command::CommandRunner::run_with_timeout(
        &mut cmd,
        timeout_secs,
        params.stdin.as_deref(),
    )
    .await
    {
        Ok(crate::utils::async_command::SyncWait::Finished(output)) => output,
        Ok(crate::utils::async_command::SyncWait::TimedOut(pending)) => {
            let (tx, _rx) = broadcast::channel(64);
            // A converted command is no longer bound by any timeout and must
            // stay observable while it runs, so it is registered persistent.
            // `register` returns the id actually stored (collision-proof).
            let command_id = {
                let mut manager = GLOBAL_ASYNC_COMMANDS.lock().await;
                match manager.register(
                    next_command_id(),
                    pending.pid,
                    tx.clone(),
                    params.description.clone(),
                    true,
                ) {
                    Ok(id) => id,
                    Err(e) => {
                        // No monitor slot available: kill the process rather than
                        // leaving an untracked child behind.
                        if let Some(p) = pending.pid {
                            let _ = AsyncCommandManager::send_signal(p, "kill").await;
                        } else {
                            let mut child = pending.child;
                            let _ = child.start_kill();
                        }
                        warn!(
                            "[AUDIT] Command timed out and could not be converted to a background command: cwd={}, command={}, error={}",
                            effective_cwd, command, e
                        );
                        return Err(format!(
                            "Command timed out after {} seconds and could not be converted to a background command: {}",
                            timeout_secs, e
                        ));
                    }
                }
            };
            let pid = pending.pid;
            spawn_monitored_lifecycle(MonitoredCommand {
                command_id: command_id.clone(),
                child: pending.child,
                stdout: pending.stdout,
                stderr: pending.stderr,
                stdout_pre: pending.stdout_pre,
                stderr_pre: pending.stderr_pre,
                pid,
                tx,
                timeout: None,
                max_output,
            });
            warn!(
                "[AUDIT] Command timed out and was converted to a background command: id={}, pid={:?}, timeout={}, cwd={}, command={}",
                command_id, pid, timeout_secs, effective_cwd, command
            );
            return Ok(CallToolResult::success(vec![
                rmcp::model::ContentBlock::text(converted_to_background_message(
                    &command_id,
                    pid,
                    timeout_secs,
                    params.description.as_deref(),
                )),
            ]));
        }
        Err(e) => return Err(e),
    };

    let stdout_full = decode_console_text(&output.stdout);
    let stderr_full = decode_console_text(&output.stderr);
    let exit_code = output.exit_code.unwrap_or(-1);
    let saved_block = try_save_full_output(&stdout_full, &stderr_full, max_output);
    let stdout = truncate_output(stdout_full, max_output);
    let stderr = truncate_output(stderr_full, max_output);

    let mut response = format!("Exit code: {}\n", exit_code);

    if !stdout.is_empty() {
        response.push_str(&format!("\nSTDOUT:\n{}", stdout));
    }

    if !stderr.is_empty() {
        response.push_str(&format!("\nSTDERR:\n{}", stderr));
    }

    if !saved_block.is_empty() {
        response.push_str("\n\n");
        response.push_str(&saved_block);
    }

    info!(
        "[AUDIT] Command executed: exit_code={}, cwd={}, resolved_cwd={}, command={}",
        exit_code,
        effective_cwd,
        resolved_cwd.display(),
        command
    );

    if exit_code == 0 {
        Ok(CallToolResult::success(vec![
            rmcp::model::ContentBlock::text(response),
        ]))
    } else {
        Ok(CallToolResult::error(vec![
            rmcp::model::ContentBlock::text(response),
        ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tools::monitor::{monitor, MonitorParams};

    #[test]
    fn test_truncate_output() {
        const MAX_OUTPUT_SIZE: usize = 100 * 1024;
        let small = "small output".to_string();
        assert_eq!(truncate_output(small.clone(), 500), small);

        let large = "x".repeat(MAX_OUTPUT_SIZE + 1000);
        let truncated = truncate_output(large.clone(), MAX_OUTPUT_SIZE);
        assert!(truncated.len() < large.len());
        assert!(truncated.contains("truncated"));
    }

    #[test]
    fn test_truncate_output_unlimited() {
        let s = "x".repeat(5000);
        assert_eq!(truncate_output(s.clone(), 0), s);
    }

    #[test]
    fn test_non_interactive_env_defaults() {
        let defaults = non_interactive_env_defaults();
        assert!(defaults.contains(&("NO_COLOR", "1")));
        assert!(defaults.contains(&("GIT_TERMINAL_PROMPT", "0")));
        #[cfg(unix)]
        assert!(defaults.contains(&("TERM", "dumb")));
        #[cfg(windows)]
        assert!(defaults.iter().all(|(key, _)| *key != "TERM"));
    }

    #[test]
    fn test_async_start_message_contains_pid_and_next_step() {
        let msg = async_start_message("cmd_42", Some(1234), None);
        assert!(msg.contains("command_id: cmd_42"));
        assert!(msg.contains("pid: 1234"));
        assert!(msg.contains("next_step:"));
        assert!(msg.contains("poll Monitor"));
        assert!(msg.contains("prefer doing other work first"));
        assert!(async_start_message("cmd_42", None, None).contains("pid: unknown"));

        // B2: the optional description line is appended, never invented.
        let described = async_start_message("cmd_42", Some(1234), Some("build watcher"));
        assert!(
            described.ends_with("\ndescription: build watcher"),
            "{described}"
        );
        assert!(!msg.contains("description:"), "{msg}");

        // A1 conversion notice keeps the async three-line contract intact.
        let converted = converted_to_background_message("cmd_7", Some(9), 30, Some("long task"));
        assert!(
            converted.contains("exceeded the 30s timeout"),
            "{converted}"
        );
        assert!(converted.contains("command_id: cmd_7"), "{converted}");
        assert!(
            converted.contains("\ndescription: long task"),
            "{converted}"
        );
    }

    #[test]
    fn test_full_output_saved_block_on_over_limit() {
        let long_output = "x".repeat(200);
        let block = try_save_full_output(&long_output, "", 100);
        assert!(block.contains("[Full output saved]"));
        let path_line = block
            .lines()
            .find(|l| l.starts_with("output_path: "))
            .expect("output_path line present");
        let path = std::path::PathBuf::from(path_line.trim_start_matches("output_path: "));
        assert!(path.exists(), "snapshot file exists on disk");
        let content = std::fs::read_to_string(&path).expect("snapshot readable");
        assert!(
            content.contains(&long_output),
            "full untruncated content saved"
        );
        assert!(block.contains("output_size_bytes: "));
        assert!(block.contains("next_step: Use Read with start_line/end_line"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_no_snapshot_block_within_limit() {
        let block = try_save_full_output("short", "also short", 50000);
        assert!(block.is_empty());
    }

    #[test]
    fn test_no_snapshot_block_unlimited_mode() {
        let long_output = "y".repeat(500);
        let block = try_save_full_output(&long_output, "", 0);
        assert!(block.is_empty());
    }

    /// End-to-end (sync path): a command whose output exceeds
    /// `max_output_chars` must return the truncated text plus a
    /// `[Full output saved]` block, and the snapshot on disk must hold the
    /// complete untruncated output for later Read paging.
    #[tokio::test]
    async fn test_execute_command_saves_full_output_snapshot() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        let mut config = AppConfig::create_test_config();
        config.working_dir = temp_dir.path().to_path_buf();
        let state = ServerState::new(config.clone());
        let handler = crate::mcp::handler::McpHandler::new(state.clone(), &config);
        let (server_transport, _client_transport) = tokio::io::duplex(4096);
        let running = rmcp::service::serve_directly(handler, server_transport, None);
        let context = RequestContext::new(
            rmcp::model::NumberOrString::Number(1),
            running.peer().clone(),
        );

        let long_text = "b".repeat(500);
        let params = Parameters(ExecuteCommandParams {
            command: format!("echo {}", long_text),
            cwd: None,
            timeout: Some(15),
            env: None,
            shell: None,
            shell_path: None,
            shell_arg: None,
            working_dir: None,
            stdin: None,
            max_output_chars: Some(50),
            async_mode: None,
            description: None,
            disable_timeout: None,
        });
        let result = execute_command(params, temp_dir.path(), state, context)
            .await
            .expect("command executes");
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default();
        assert!(
            text.contains("[... Output truncated, total size"),
            "truncation marker present: {}",
            text
        );
        assert!(
            text.contains("[Full output saved]"),
            "snapshot block: {}",
            text
        );
        let path_line = text
            .lines()
            .find(|l| l.starts_with("output_path: "))
            .expect("output_path line present");
        let path = std::path::PathBuf::from(path_line.trim_start_matches("output_path: "));
        assert!(path.exists(), "snapshot file exists on disk");
        let saved = std::fs::read_to_string(&path).expect("snapshot readable");
        assert!(
            saved.contains(&long_text),
            "snapshot holds the complete untruncated output"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// Run `command` through `execute_command` with an explicit output limit
    /// and async flag (M1 async harness).
    async fn run_execute_command_with(
        command: &str,
        max_output_chars: usize,
        async_mode: bool,
    ) -> Result<CallToolResult, String> {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        run_execute_command_in(&temp_dir, command, max_output_chars, async_mode).await
    }

    /// Harness core: run `command` with `temp_dir` as the working directory.
    /// The caller keeps ownership so a test can drop the payload/working dir
    /// only after the async child has exited.
    async fn run_execute_command_in(
        temp_dir: &tempfile::TempDir,
        command: &str,
        max_output_chars: usize,
        async_mode: bool,
    ) -> Result<CallToolResult, String> {
        let mut config = AppConfig::create_test_config();
        config.working_dir = temp_dir.path().to_path_buf();
        let state = ServerState::new(config.clone());
        let handler = crate::mcp::handler::McpHandler::new(state.clone(), &config);
        let (server_transport, _client_transport) = tokio::io::duplex(4096);
        let running = rmcp::service::serve_directly(handler, server_transport, None);
        let context = RequestContext::new(
            rmcp::model::NumberOrString::Number(1),
            running.peer().clone(),
        );

        let params = Parameters(ExecuteCommandParams {
            command: command.to_string(),
            cwd: None,
            timeout: Some(15),
            env: None,
            shell: None,
            shell_path: None,
            shell_arg: None,
            working_dir: None,
            stdin: None,
            max_output_chars: Some(max_output_chars),
            async_mode: Some(async_mode),
            description: None,
            disable_timeout: None,
        });
        execute_command(params, temp_dir.path(), state, context).await
    }

    /// First text content of a tool result (empty string when absent).
    fn result_text(result: &CallToolResult) -> String {
        result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default()
    }

    /// Extract the command id from an async start response.
    fn async_command_id(start_text: &str) -> String {
        start_text
            .split("command_id: ")
            .nth(1)
            .and_then(|rest| rest.lines().next())
            .expect("command_id present in async start response")
            .to_string()
    }

    /// Poll the global manager until `command_id` records an exit code.
    async fn wait_for_async_exit(command_id: &str) -> i32 {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            {
                let manager = GLOBAL_ASYNC_COMMANDS.lock().await;
                if let Some(code) = manager.get(command_id).and_then(|state| state.exit_code) {
                    return code;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "async command {} did not finish within 15s",
                command_id
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Run `params` through the tool against a fresh temp working directory.
    async fn run_execute_command_params(
        temp_dir: &tempfile::TempDir,
        params: ExecuteCommandParams,
    ) -> Result<CallToolResult, String> {
        let mut config = AppConfig::create_test_config();
        config.working_dir = temp_dir.path().to_path_buf();
        let state = ServerState::new(config.clone());
        let handler = crate::mcp::handler::McpHandler::new(state.clone(), &config);
        let (server_transport, _client_transport) = tokio::io::duplex(4096);
        let running = rmcp::service::serve_directly(handler, server_transport, None);
        let context = RequestContext::new(
            rmcp::model::NumberOrString::Number(1),
            running.peer().clone(),
        );
        execute_command(Parameters(params), temp_dir.path(), state, context).await
    }

    /// Sync params for `command` with the given timeout.
    fn sync_params(command: &str, timeout: u64) -> ExecuteCommandParams {
        ExecuteCommandParams {
            command: command.to_string(),
            cwd: None,
            timeout: Some(timeout),
            env: None,
            shell: None,
            shell_path: None,
            shell_arg: None,
            working_dir: None,
            stdin: None,
            max_output_chars: Some(50000),
            async_mode: None,
            description: None,
            disable_timeout: None,
        }
    }

    /// S4: the sync non-timeout path is byte-for-byte unchanged.
    #[tokio::test]
    async fn test_sync_path_unchanged_without_timeout() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        #[cfg(windows)]
        let ok_command = "echo sync_ok";
        #[cfg(not(windows))]
        let ok_command = "echo sync_ok";

        let result = run_execute_command_params(&temp_dir, sync_params(ok_command, 15))
            .await
            .expect("sync command runs");
        assert!(!result.is_error.unwrap_or(false), "sync success result");
        // Byte-for-byte contract: exit line, blank line, STDOUT section, no footer.
        #[cfg(windows)]
        let expected_ok = "Exit code: 0\n\nSTDOUT:\nsync_ok\r\n";
        #[cfg(not(windows))]
        let expected_ok = "Exit code: 0\n\nSTDOUT:\nsync_ok\n";
        assert_eq!(result_text(&result), expected_ok);

        // A failing command keeps the error result and the same section layout.
        #[cfg(windows)]
        let fail_command = "echo before_fail& exit /b 3";
        #[cfg(not(windows))]
        let fail_command = "echo before_fail; exit 3";
        let result = run_execute_command_params(&temp_dir, sync_params(fail_command, 15))
            .await
            .expect("sync failing command still returns a result");
        assert!(
            result.is_error.unwrap_or(false),
            "non-zero exit is an error"
        );
        #[cfg(windows)]
        let expected_fail = "Exit code: 3\n\nSTDOUT:\nbefore_fail\r\n";
        #[cfg(not(windows))]
        let expected_fail = "Exit code: 3\n\nSTDOUT:\nbefore_fail\n";
        assert_eq!(result_text(&result), expected_fail);
    }

    /// F5-P2 regression: a **sync** command whose output exceeds the
    /// anonymous-pipe buffer (≈64 KB on Windows) must return normally — with the
    /// truncated text plus the full-output snapshot — instead of being reported
    /// as a 30 s timeout and converted to a background command.
    ///
    /// The payload file is 199 KB (the report reproduced this with 205 KB and
    /// 82 KB); the command itself takes well under the 15 s timeout.
    #[tokio::test]
    async fn f5p2_sync_command_with_large_output_does_not_fake_a_timeout() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        let payload: String = (0..5000)
            .map(|i| format!("payload-line-{:05} padding padding\n", i))
            .collect();
        assert!(payload.len() > 64 * 1024, "fixture must exceed the pipe buffer");
        std::fs::write(temp_dir.path().join("big.txt"), &payload).expect("payload file");

        #[cfg(windows)]
        let command = "type big.txt";
        #[cfg(not(windows))]
        let command = "cat big.txt";

        let mut params = sync_params(command, 15);
        params.max_output_chars = Some(1000);
        let result = run_execute_command_params(&temp_dir, params)
            .await
            .expect("a large sync output must still return synchronously");
        let text = result_text(&result);

        assert!(
            !text.contains("converted to a background command"),
            "a finished command must not be reported as a timeout: {}",
            &text[..text.len().min(400)]
        );
        assert!(text.contains("Exit code: 0"), "{}", &text[..text.len().min(400)]);
        assert!(text.contains("[... Output truncated, total size"), "{}", &text[..text.len().min(400)]);
        assert!(text.contains("[Full output saved]"), "{}", &text[..text.len().min(400)]);

        // The snapshot must hold the complete untruncated output.
        let path_line = text
            .lines()
            .find(|l| l.starts_with("output_path: "))
            .expect("output_path line present");
        let path = std::path::PathBuf::from(path_line.trim_start_matches("output_path: "));
        let saved = std::fs::read_to_string(&path).expect("snapshot readable");
        assert!(
            saved.contains("payload-line-00000") && saved.contains("payload-line-04999"),
            "snapshot holds the whole output (head and tail)"
        );
        assert_eq!(
            saved.matches("payload-line-").count(),
            5000,
            "every payload line appears exactly once"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// F5-P2 plumbing: when a sync run *does* time out and is converted to a
    /// background command, the bytes already read by the concurrent drain are
    /// handed to the monitor lifecycle — the snapshot must hold the whole
    /// pre-timeout output exactly once, with the tail that arrives afterwards.
    #[tokio::test]
    async fn f5p2_converted_run_preserves_pre_timeout_output_exactly() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        let payload: String = (0..5000)
            .map(|i| format!("payload-line-{:05} padding padding\n", i))
            .collect();
        std::fs::write(temp_dir.path().join("big.txt"), &payload).expect("payload file");

        #[cfg(windows)]
        let command = "echo HEAD_MARK & type big.txt & ping -n 4 127.0.0.1 > nul & echo TAIL_MARK";
        #[cfg(not(windows))]
        let command = "echo HEAD_MARK; cat big.txt; sleep 3; echo TAIL_MARK";

        let result = run_execute_command_params(&temp_dir, sync_params(command, 1))
            .await
            .expect("converted run returns a start response");
        let text = result_text(&result);
        assert!(
            text.contains("exceeded the 1s timeout and was converted to a background command"),
            "got: {}",
            &text[..text.len().min(400)]
        );
        let command_id = async_command_id(&text);
        assert_eq!(wait_for_async_exit(&command_id).await, 0);

        let wait = monitor(Parameters(MonitorParams {
            command_id: command_id.clone(),
            operation: Some("wait".to_string()),
            timeout: Some(10),
            signal: None,
            max_lines: None,
        }))
        .await
        .expect("monitor wait");
        // The wait response prints only the last buffered lines, so the head is
        // verified through the snapshot below.
        assert!(
            result_text(&wait).contains("Command completed with exit code: 0"),
            "{}",
            result_text(&wait)
        );

        let path = crate::utils::temp::OutputSnapshotStore::path_for_command(&command_id)
            .expect("converted run produced a snapshot");
        let saved = std::fs::read_to_string(&path).expect("snapshot readable");
        assert!(saved.contains("HEAD_MARK"), "head of the pre-timeout output");
        assert!(
            saved.contains("TAIL_MARK"),
            "output produced after the conversion is still captured"
        );
        assert_eq!(
            saved.matches("payload-line-").count(),
            5000,
            "pre-timeout bytes are neither lost nor duplicated"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// S1 + S2: a sync timeout no longer kills the process — it is handed to
    /// the Monitor machinery, keeps running, and its pre-timeout output is not
    /// lost. This is the A1 conversion contract.
    #[tokio::test]
    async fn test_sync_timeout_converts_to_background_command() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        #[cfg(windows)]
        let command = "echo before_timeout & ping -n 3 127.0.0.1 > nul & exit /b 7";
        #[cfg(not(windows))]
        let command = "echo before_timeout; sleep 2; exit 7";

        let result = run_execute_command_params(&temp_dir, sync_params(command, 1))
            .await
            .expect("converted run returns a start response");
        let text = result_text(&result);
        assert!(
            text.contains("exceeded the 1s timeout and was converted to a background command"),
            "got: {text}"
        );
        let command_id = async_command_id(&text);

        // S1: the process is still alive right after the conversion.
        {
            let manager = GLOBAL_ASYNC_COMMANDS.lock().await;
            let state = manager.get(&command_id).expect("registered state");
            assert!(
                state.exit_code.is_none(),
                "converted process must still be running"
            );
            assert!(state.persistent, "converted command is persistent");
        }

        // S2: output produced before the timeout survives into the monitor.
        let stream = monitor(Parameters(MonitorParams {
            command_id: command_id.clone(),
            operation: Some("stream".to_string()),
            timeout: Some(1),
            signal: None,
            max_lines: None,
        }))
        .await
        .expect("monitor stream");
        assert!(
            result_text(&stream).contains("before_timeout"),
            "pre-timeout output must not be lost: {}",
            result_text(&stream)
        );

        // S1: Monitor observes the real final exit code (no kill happened).
        assert_eq!(wait_for_async_exit(&command_id).await, 7);

        let wait = monitor(Parameters(MonitorParams {
            command_id: command_id.clone(),
            operation: Some("wait".to_string()),
            timeout: Some(5),
            signal: None,
            max_lines: None,
        }))
        .await
        .expect("monitor wait");
        assert!(
            result_text(&wait).contains("exit code: 7"),
            "got: {}",
            result_text(&wait)
        );
    }

    /// E-SYS-08: in async mode the `timeout` is a watchdog — it kills the
    /// process tree, but the output produced before the timeout and an explicit
    /// "timed out" terminal state must both survive (the report saw
    /// `exit code: 1` and no output at all).
    #[tokio::test]
    async fn esys08_async_timeout_watchdog_preserves_output_and_state() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        #[cfg(windows)]
        let command = "echo before-timeout & ping -n 20 127.0.0.1 > nul & echo after-timeout";
        #[cfg(not(windows))]
        let command = "echo before-timeout; sleep 20; echo after-timeout";

        let mut params = sync_params(command, 1);
        params.async_mode = Some(true);
        let result = run_execute_command_params(&temp_dir, params)
            .await
            .expect("async start");
        let command_id = async_command_id(&result_text(&result));

        // Wait for the watchdog to fire and the state to settle.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(19);
        loop {
            let exit = {
                let mgr = GLOBAL_ASYNC_COMMANDS.lock().await;
                mgr.get(&command_id).and_then(|state| state.exit_code)
            };
            if let Some(code) = exit {
                assert_eq!(
                    code, TIMEOUT_EXIT_SENTINEL,
                    "the timeout must be reported through the sentinel, not a bare exit code"
                );
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the async timeout watchdog never fired"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        let wait = monitor(Parameters(MonitorParams {
            command_id: command_id.clone(),
            operation: Some("wait".to_string()),
            timeout: Some(5),
            signal: None,
            max_lines: None,
        }))
        .await
        .expect("monitor wait");
        let text = result_text(&wait);
        assert!(
            text.contains("timed out (killed by the timeout watchdog)"),
            "got: {text}"
        );
        // Output produced before the timeout is preserved...
        assert!(text.contains("before-timeout"), "got: {text}");
        // ...and the reason is visible in the buffered history as well.
        assert!(
            text.contains("Command timed out after 1 seconds"),
            "got: {text}"
        );
        // The post-timeout line never happened.
        assert!(!text.contains("after-timeout"), "got: {text}");
    }

    /// B2: the description is echoed by the async start response and by Monitor.
    #[tokio::test]
    async fn test_bash_description_echoed_by_async_and_monitor() {        let temp_dir = tempfile::tempdir().expect("temp dir");
        let mut params = sync_params("echo described", 15);
        params.async_mode = Some(true);
        params.description = Some("build watcher".to_string());

        let result = run_execute_command_params(&temp_dir, params)
            .await
            .expect("async start");
        let text = result_text(&result);
        assert!(text.ends_with("\ndescription: build watcher"), "{text}");
        let command_id = async_command_id(&text);
        assert_eq!(wait_for_async_exit(&command_id).await, 0);

        let wait = monitor(Parameters(MonitorParams {
            command_id: command_id.clone(),
            operation: Some("wait".to_string()),
            timeout: Some(5),
            signal: None,
            max_lines: None,
        }))
        .await
        .expect("monitor wait");
        let text = result_text(&wait);
        assert!(
            text.starts_with("description: build watcher\n"),
            "got: {text}"
        );
    }

    /// B3: `disable_timeout` removes the process timeout and keeps the state
    /// out of idle cleanup while the command runs.
    #[tokio::test]
    async fn test_bash_disable_timeout_skips_timeout_and_cleanup() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        #[cfg(windows)]
        let command = "echo patient & ping -n 4 127.0.0.1 > nul & exit /b 0";
        #[cfg(not(windows))]
        let command = "echo patient; sleep 3; exit 0";

        let mut params = sync_params(command, 1);
        params.async_mode = Some(true);
        params.disable_timeout = Some(true);

        let result = run_execute_command_params(&temp_dir, params)
            .await
            .expect("async start");
        let command_id = async_command_id(&result_text(&result));

        // The 1s timeout must not fire; the state survives an aggressive
        // cleanup pass while the process is still running.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        {
            let mut manager = GLOBAL_ASYNC_COMMANDS.lock().await;
            assert!(
                manager.get(&command_id).is_some(),
                "running command must still be registered"
            );
            assert!(
                manager.get(&command_id).expect("state").exit_code.is_none(),
                "disable_timeout must not kill the process at the timeout"
            );
            manager.cleanup_expired(0);
            assert!(
                manager.get(&command_id).is_some(),
                "a running persistent command is exempt from cleanup"
            );
        }

        assert_eq!(wait_for_async_exit(&command_id).await, 0);
        // After completion the state ages out normally (bounded memory).
        {
            let mut manager = GLOBAL_ASYNC_COMMANDS.lock().await;
            manager.cleanup_expired(0);
            assert!(
                manager.get(&command_id).is_none(),
                "a finished command is collected again"
            );
        }
    }

    /// M1 (async path): output over `max_output_chars` is snapshotted under
    /// the system temp dir and both Monitor operations point at it.
    #[tokio::test]
    async fn test_async_execute_command_saves_full_output_snapshot() {
        #[cfg(windows)]
        let command = "echo async_snapshot_out && echo async_snapshot_err 1>&2";
        #[cfg(not(windows))]
        let command = "echo async_snapshot_out; echo async_snapshot_err 1>&2";

        let result = run_execute_command_with(command, 10, true)
            .await
            .expect("async command starts");
        let command_id = async_command_id(&result_text(&result));
        assert_eq!(wait_for_async_exit(&command_id).await, 0);

        let path = OutputSnapshotStore::path_for_command(&command_id)
            .expect("snapshot registered for the async command");
        assert!(path.exists(), "snapshot file exists");
        assert!(
            path.starts_with(OutputSnapshotStore::snapshot_dir()),
            "snapshot lives under the system temp dir: {}",
            path.display()
        );
        let saved = std::fs::read_to_string(&path).expect("snapshot readable");
        assert!(
            saved.starts_with("STDOUT:\n"),
            "sync-compatible section format: {:?}",
            saved
        );
        assert!(
            saved.contains("async_snapshot_out"),
            "stdout saved: {:?}",
            saved
        );
        assert!(
            saved.contains("\nSTDERR:\n"),
            "stderr section present: {:?}",
            saved
        );
        assert!(
            saved.contains("async_snapshot_err"),
            "stderr saved: {:?}",
            saved
        );

        for operation in ["wait", "stream"] {
            let monitor_result = monitor(Parameters(MonitorParams {
                command_id: command_id.clone(),
                operation: Some(operation.to_string()),
                timeout: Some(5),
                signal: None,
                max_lines: None,
            }))
            .await
            .unwrap_or_else(|e| panic!("monitor {} failed: {}", operation, e));
            let text = result_text(&monitor_result);
            assert!(
                text.contains("[Full output saved]"),
                "{}: {}",
                operation,
                text
            );
            assert!(
                text.contains(&path.display().to_string()),
                "{} points at the snapshot: {}",
                operation,
                text
            );
            assert!(
                text.contains("delete it yourself once you have read it"),
                "{} carries the cleanup reminder: {}",
                operation,
                text
            );
        }
        let _ = std::fs::remove_file(&path);
    }

    /// M1 (async path): output within `max_output_chars` writes no snapshot.
    #[tokio::test]
    async fn test_async_execute_command_within_limit_saves_no_snapshot() {
        let result = run_execute_command_with("echo async_small_out", 50000, true)
            .await
            .expect("async command starts");
        let command_id = async_command_id(&result_text(&result));
        assert_eq!(wait_for_async_exit(&command_id).await, 0);
        assert!(
            OutputSnapshotStore::path_for_command(&command_id).is_none(),
            "no snapshot for output within the limit"
        );
    }

    /// Payload file written into the command's working directory; the
    /// relative path keeps the fixture simple. Quoting no longer constrains
    /// it — the cmd family receives the command string verbatim (see
    /// [`apply_shell_command`]).
    const TD2_PAYLOAD: &str = "td2_payload.bin";
    #[cfg(windows)]
    const TD2_PAYLOAD_COMMAND: &str = "type td2_payload.bin";
    #[cfg(not(windows))]
    const TD2_PAYLOAD_COMMAND: &str = "cat td2_payload.bin";

    /// Paths currently present in the snapshot directory (empty when absent).
    fn snapshot_dir_entries() -> Vec<std::path::PathBuf> {
        std::fs::read_dir(OutputSnapshotStore::snapshot_dir())
            .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
            .unwrap_or_default()
    }

    /// TD-2 P2-1: output far beyond the in-memory capture limit spills to
    /// disk and the snapshot still holds every byte, with no spool leftovers.
    #[tokio::test]
    async fn test_async_execute_command_spills_large_output_to_snapshot() {
        let giant = "x".repeat(200_000);
        let mut payload = giant.clone().into_bytes();
        payload.extend_from_slice(b"\ntail_marker\n");
        let temp_dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(temp_dir.path().join(TD2_PAYLOAD), &payload).expect("payload written");
        let before = snapshot_dir_entries();

        let result = run_execute_command_in(&temp_dir, TD2_PAYLOAD_COMMAND, 1000, true)
            .await
            .expect("async command starts");
        let command_id = async_command_id(&result_text(&result));
        assert_eq!(wait_for_async_exit(&command_id).await, 0);

        let path = OutputSnapshotStore::path_for_command(&command_id)
            .expect("snapshot registered for oversized async output");
        let saved = std::fs::read_to_string(&path).expect("snapshot readable");
        assert!(
            saved.contains(&giant),
            "the full 200k-char run survives the spill path (len={})",
            saved.len()
        );
        assert!(
            saved.contains("tail_marker"),
            "output after the spill boundary is kept"
        );
        let leftovers: Vec<_> = snapshot_dir_entries()
            .into_iter()
            .filter(|entry| {
                !before.contains(entry) && entry.extension().is_some_and(|ext| ext == "part")
            })
            .collect();
        assert!(leftovers.is_empty(), "spool files consumed: {leftovers:?}");

        // The over-limit marker block still points at the streamed snapshot.
        let monitor_result = monitor(Parameters(MonitorParams {
            command_id: command_id.clone(),
            operation: Some("wait".to_string()),
            timeout: Some(5),
            signal: None,
            max_lines: None,
        }))
        .await
        .expect("monitor wait succeeds");
        let text = result_text(&monitor_result);
        assert!(text.contains("[Full output saved]"), "{text}");
        assert!(text.contains(&path.display().to_string()), "{text}");
        assert!(
            text.contains("delete it yourself once you have read it"),
            "{text}"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// fix2 P2-2: CP936 (GBK) bytes from the child decode back to Chinese
    /// text in the snapshot — the first definite invalid UTF-8 sequence
    /// switches the capture to GBK decoding instead of producing U+FFFD —
    /// and everything after the switch is still captured. The Monitor
    /// history path (one-shot `decode_console_text` per line) is checked
    /// against the same bytes.
    #[tokio::test]
    async fn test_async_execute_command_gbk_output_decoded_in_snapshot() {
        let mut payload = b"before_gbk".to_vec();
        payload.extend_from_slice(&[0xC4, 0xE3, 0xBA, 0xC3]); // GBK 你好
        payload.extend_from_slice(b"after_gbk\ntail_after_newline\n");
        let temp_dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(temp_dir.path().join(TD2_PAYLOAD), &payload).expect("payload written");

        let result = run_execute_command_in(&temp_dir, TD2_PAYLOAD_COMMAND, 5, true)
            .await
            .expect("async command starts");
        let command_id = async_command_id(&result_text(&result));
        assert_eq!(wait_for_async_exit(&command_id).await, 0);

        let path = OutputSnapshotStore::path_for_command(&command_id)
            .expect("snapshot registered for oversized async output");
        let saved = std::fs::read_to_string(&path).expect("snapshot readable");
        assert!(
            saved.contains("before_gbk你好after_gbk"),
            "GBK bytes decode to Chinese text: {saved:?}"
        );
        assert!(
            !saved.contains(char::REPLACEMENT_CHARACTER),
            "a clean GBK tail has no replacement characters: {saved:?}"
        );
        assert!(
            saved.contains("tail_after_newline"),
            "later lines are kept: {saved:?}"
        );

        let monitor_result = monitor(Parameters(MonitorParams {
            command_id: command_id.clone(),
            operation: Some("wait".to_string()),
            timeout: Some(5),
            signal: None,
            max_lines: None,
        }))
        .await
        .expect("monitor wait succeeds");
        let text = result_text(&monitor_result);
        assert!(
            text.contains("before_gbk你好after_gbk"),
            "the history path decodes GBK too: {text:?}"
        );
        assert!(!text.contains(char::REPLACEMENT_CHARACTER), "{text:?}");

        let _ = std::fs::remove_file(&path);
    }

    /// fix2 P2-1 (Windows): the command string must reach `cmd.exe` verbatim —
    /// embedded double quotes used to be escaped to `\"` by the CRT argument
    /// serialization and echoed back literally.
    #[cfg(windows)]
    #[tokio::test]
    async fn test_windows_quoted_argument_reaches_cmd_verbatim() {
        let result = run_execute_command(r#"echo "hello world""#)
            .await
            .expect("quoted echo executes without confirmation");
        let text = result_text(&result);
        assert!(
            text.contains("\"hello world\""),
            "quotes preserved byte-for-byte: {text:?}"
        );
        assert!(
            !text.contains("\\\""),
            "no CRT-style backslash escaping reaches the output: {text:?}"
        );
    }

    /// fix2 P2-2 (Windows): CP936 bytes produced by the child (a `type` of a
    /// GBK payload file, independent of the live console code page) decode
    /// back to Chinese text on the synchronous path.
    #[cfg(windows)]
    #[tokio::test]
    async fn test_windows_gbk_output_decodes_to_chinese() {
        let mut payload = b"before_gbk ".to_vec();
        payload.extend_from_slice(&[0xC4, 0xE3, 0xBA, 0xC3]); // GBK 你好
        payload.push(b'\n');
        let temp_dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(temp_dir.path().join(TD2_PAYLOAD), &payload).expect("payload written");

        let result = run_execute_command_in(&temp_dir, TD2_PAYLOAD_COMMAND, 5000, false)
            .await
            .expect("gbk payload command executes");
        let text = result_text(&result);
        assert!(text.contains("你好"), "GBK decodes to Chinese: {text:?}");
        assert!(
            !text.contains(char::REPLACEMENT_CHARACTER),
            "no replacement characters for a clean GBK payload: {text:?}"
        );
    }

    /// E2E harness: run `command` through `execute_command` with a fresh state.
    async fn run_execute_command(command: &str) -> Result<CallToolResult, String> {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        let mut config = AppConfig::create_test_config();
        config.working_dir = temp_dir.path().to_path_buf();
        let state = ServerState::new(config.clone());
        let handler = crate::mcp::handler::McpHandler::new(state.clone(), &config);
        let (server_transport, _client_transport) = tokio::io::duplex(4096);
        let running = rmcp::service::serve_directly(handler, server_transport, None);
        let context = RequestContext::new(
            rmcp::model::NumberOrString::Number(1),
            running.peer().clone(),
        );

        let params = Parameters(ExecuteCommandParams {
            command: command.to_string(),
            cwd: None,
            timeout: Some(15),
            env: None,
            shell: None,
            shell_path: None,
            shell_arg: None,
            working_dir: None,
            stdin: None,
            max_output_chars: Some(50),
            async_mode: None,
            description: None,
            disable_timeout: None,
        });
        execute_command(params, temp_dir.path(), state, context).await
    }

    /// Assert the two-step confirmation path blocks the command (never executes).
    async fn assert_requires_confirmation(command: &str, expected_fragment: &str) {
        let err = match run_execute_command(command).await {
            Ok(_) => panic!(
                "command {:?} should require confirmation, but was executed",
                command
            ),
            Err(e) => e,
        };
        assert!(
            err.contains("Security Warning"),
            "confirmation warning expected for {:?}, got: {}",
            command,
            err
        );
        assert!(
            err.contains(expected_fragment),
            "expected {:?} for {:?}, got: {}",
            expected_fragment,
            command,
            err
        );
        assert!(
            !err.contains("execute_command"),
            "the warning must name the public tool (Bash), not the internal \
             function, for {:?}: {}",
            command,
            err
        );
    }

    #[tokio::test]
    async fn test_dangerous_command_still_requires_confirmation() {
        // `rm -rf /` must still hit the blacklist two-step confirmation
        // (profile 1) after the injection-pattern chain removal.
        assert_requires_confirmation("rm -rf /", "Security Warning: Dangerous command").await;
    }

    /// H28 (F5-P1): `shell="powershell"` + a **bare** destructive cmdlet must hit
    /// the blacklist two-step confirmation instead of executing directly, and the
    /// confirmed second call (same parameters, same state) must still run it.
    ///
    /// The victim directory is a fresh empty temp directory, so the second call
    /// only ever deletes test-owned data.
    #[cfg(windows)]
    #[tokio::test]
    async fn h28_bare_cmdlet_under_powershell_shell_requires_confirmation() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        let victim = temp_dir.path().join("danger-dir");
        std::fs::create_dir(&victim).expect("victim dir");
        let command = format!(
            "Remove-Item -Recurse -Force '{}'",
            victim.to_string_lossy().replace('\\', "/")
        );

        let make_params = || {
            let mut params = sync_params(&command, 15);
            params.shell = Some("powershell".to_string());
            params
        };

        let mut config = AppConfig::create_test_config();
        config.working_dir = temp_dir.path().to_path_buf();
        let state = ServerState::new(config.clone());
        let handler = crate::mcp::handler::McpHandler::new(state.clone(), &config);
        let (server_transport, _client_transport) = tokio::io::duplex(4096);
        let running = rmcp::service::serve_directly(handler, server_transport, None);
        let peer = running.peer().clone();

        // First call: intercepted, nothing executed.
        let first = execute_command(
            Parameters(make_params()),
            temp_dir.path(),
            state.clone(),
            RequestContext::new(rmcp::model::NumberOrString::Number(1), peer.clone()),
        )
        .await
        .expect_err("a bare destructive cmdlet must not execute without confirmation");
        assert!(first.contains("Security Warning"), "{first}");
        assert!(
            first.contains("PowerShell Remove-Item"),
            "the profile name must be reported: {first}"
        );
        assert!(
            victim.exists(),
            "the first call must not delete anything: {first}"
        );

        // Second call with the same parameters: the pending confirmation matches.
        let second = execute_command(
            Parameters(make_params()),
            temp_dir.path(),
            state,
            RequestContext::new(rmcp::model::NumberOrString::Number(2), peer),
        )
        .await
        .expect("the confirmed call executes");
        assert!(
            !victim.exists(),
            "the confirmed call runs the cmdlet: {}",
            result_text(&second)
        );
    }

    /// fix2 P3-4: the confirmation hint must use the public tool name `Bash`,
    /// never the internal `execute_command` identifier.
    #[tokio::test]
    async fn test_confirmation_hint_names_public_bash_tool() {
        let err = match run_execute_command("rm -rf /").await {
            Ok(_) => panic!("blacklisted command must not execute"),
            Err(e) => e,
        };
        assert!(
            err.contains("please call the Bash tool again"),
            "public tool name in hint: {err}"
        );
        assert!(!err.contains("execute_command"), "{err}");
    }

    #[tokio::test]
    async fn test_eval_substitution_still_requires_confirmation() {
        // `eval $(cmd)` must still hit the blacklist two-step confirmation
        // (profile 7: eval + command substitution) after the chain removal.
        assert_requires_confirmation("eval $(whoami)", "Security Warning: Dangerous command").await;
    }

    #[tokio::test]
    async fn test_script_wrapper_still_requires_confirmation() {
        // Script-wrapping commands must still be blocked by the retained
        // script-execution heuristic chain instead of executing directly.
        #[cfg(not(windows))]
        {
            assert_requires_confirmation("sh evil.sh", "Script execution detected").await;
        }
        #[cfg(windows)]
        {
            assert_requires_confirmation("cmd /C evil.bat", "Script execution detected").await;
        }
    }

    #[tokio::test]
    async fn test_operators_execute_without_confirmation() {
        // D-2③ behavior reversal lock: pipes, chaining, command substitution
        // and redirects must reach execution directly with no confirmation.
        #[cfg(not(windows))]
        let (plain_cmds, redirect_cmd): (&[&str], &str) = (
            &[
                "echo pipe_ok | grep pipe_ok",
                "echo a && echo b",
                "echo $(echo sub_ok)",
            ],
            "echo redirect_ok > /dev/null",
        );
        #[cfg(windows)]
        let (plain_cmds, redirect_cmd): (&[&str], &str) = (
            &[
                "echo pipe_ok | findstr pipe_ok",
                "echo a && echo b",
                "echo $(echo sub_ok)",
            ],
            "echo redirect_ok > NUL",
        );

        for &cmd in plain_cmds {
            let result = run_execute_command(cmd)
                .await
                .unwrap_or_else(|_| panic!("{:?} must execute without confirmation", cmd));
            let text = result
                .content
                .first()
                .and_then(|c| c.as_text())
                .map(|t| t.text.clone())
                .unwrap_or_default();
            assert!(text.contains("Exit code: 0"), "{:?} output: {}", cmd, text);
        }
        let result = run_execute_command(redirect_cmd)
            .await
            .unwrap_or_else(|_| panic!("{:?} must execute without confirmation", redirect_cmd));
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default();
        assert!(
            text.contains("Exit code: 0"),
            "{:?} output: {}",
            redirect_cmd,
            text
        );
    }

    #[tokio::test]
    async fn test_non_first_primitive_executes_without_confirmation() {
        // P2-2 reverse lock: the `;`-joined string class `echo ok; rm -rf /`
        // carries a dangerous-shaped primitive at a non-leading position.
        // After the injection-chain removal this executes directly with no
        // two-step confirmation — the blacklist anchors on the command
        // prefix, so a non-first primitive is out of its reach (D-2③
        // accepted exposure). Body is sanitized to harmless echoes; no
        // destructive primitive is actually invoked.
        #[cfg(not(windows))]
        let cmd = "echo ok; echo harmless";
        #[cfg(windows)]
        let cmd = "echo ok & echo harmless";

        let result = run_execute_command(cmd)
            .await
            .unwrap_or_else(|_| panic!("{:?} must execute without confirmation", cmd));
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default();
        assert!(text.contains("Exit code: 0"), "{:?} output: {}", cmd, text);
        // The non-first segment must actually have run, not just be a
        // tolerated literal in the command string.
        assert!(text.contains("harmless"), "{:?} output: {}", cmd, text);
    }

    #[test]
    fn test_env_blacklist_rejects_blocked_keys() {
        // L-1 retained boundary: env blacklist must keep rejecting blocked keys.
        for key in [
            "LD_PRELOAD",
            "LD_LIBRARY_PATH",
            "PATH",
            "SHELL",
            "IFS",
            "BASH_ENV",
            "HOME",
        ] {
            let v = serde_json::json!("value");
            let err = validate_env_entry(key, &v).unwrap_err();
            assert!(
                err.contains("is not allowed for security reasons"),
                "key {:?} error: {}",
                key,
                err
            );
        }
        let v = serde_json::json!("value");
        assert!(validate_env_entry("MY_SAFE_VAR", &v).is_ok());
        // Non-string values must be rejected regardless of key
        let num = serde_json::json!(42);
        assert!(validate_env_entry("MY_SAFE_VAR", &num).is_err());
    }

    #[test]
    fn test_resolve_shell() {
        #[cfg(windows)]
        {
            assert_eq!(
                resolve_shell(Some("cmd"), None, None, None).unwrap(),
                ("cmd".to_string(), "/C".to_string())
            );
            assert_eq!(
                resolve_shell(Some("powershell"), None, None, None).unwrap(),
                ("powershell.exe".to_string(), "-Command".to_string())
            );
            assert_eq!(
                resolve_shell(None, None, None, None).unwrap(),
                ("cmd".to_string(), "/C".to_string())
            );
            // Custom shell path validation: non-existent path is rejected
            assert!(resolve_shell(None, Some(r"C:\Tools\pwh.exe"), None, None).is_err());
            assert!(resolve_shell(None, Some(r"C:\Tools\mysh.exe"), None, None).is_err());
            // Custom shell arg
            assert_eq!(
                resolve_shell(None, Some(r"C:\Tools\sh.exe"), Some("-c"), None).unwrap(),
                (r"C:\Tools\sh.exe".to_string(), "-c".to_string())
            );
            // shell_arg without shell_path
            assert_eq!(
                resolve_shell(None, None, Some("/C"), None).unwrap(),
                ("cmd".to_string(), "/C".to_string())
            );
            // Dangerous shell_arg rejected
            assert!(resolve_shell(None, None, Some("-c; rm -rf /"), None).is_err());
            // shell_path with dangerous characters rejected
            assert!(resolve_shell(None, Some(r"C:\Tools\evil;calc.exe"), None, None).is_err());
            // shell_path with space rejected
            assert!(resolve_shell(None, Some(r"C:\Tools\my shell.exe"), None, None).is_err());
            // shell_path with tab rejected
            assert!(resolve_shell(None, Some("C:\\Tools\\my\tshell.exe"), None, None).is_err());
            // shell_path with path traversal rejected
            assert!(
                resolve_shell(None, Some(r"C:\Windows\System32\..\evil.exe"), None, None).is_err()
            );
            // shell_path with .. in filename (not traversal) should fail at exists, not traversal
            let err =
                resolve_shell(None, Some(r"C:\Windows\System32\cmd..exe"), None, None).unwrap_err();
            assert!(!err.contains("path traversal"));
            assert!(err.contains("does not exist"));
        }
        #[cfg(not(windows))]
        {
            assert_eq!(
                resolve_shell(Some("sh"), None, None, None).unwrap(),
                ("sh".to_string(), "-c".to_string())
            );
            assert_eq!(
                resolve_shell(Some("bash"), None, None, None).unwrap(),
                ("bash".to_string(), "-c".to_string())
            );
            assert_eq!(
                resolve_shell(None, None, None, None).unwrap(),
                ("sh".to_string(), "-c".to_string())
            );
            // Custom shell path validation: non-existent path is rejected
            assert!(resolve_shell(None, Some("/usr/local/bin/pwh"), None, None).is_err());
            assert!(resolve_shell(None, Some("/usr/local/bin/myshell"), None, None).is_err());
            // Custom shell arg with spaces accepted
            assert_eq!(
                resolve_shell(None, Some("/bin/bash"), Some("--login -c"), None).unwrap(),
                ("/bin/bash".to_string(), "--login -c".to_string())
            );
            // Dangerous shell_arg rejected
            assert!(resolve_shell(None, None, Some("-c; rm -rf /"), None).is_err());
            // shell_path with dangerous characters rejected
            assert!(resolve_shell(None, Some("/tmp/pwned;sh"), None, None).is_err());
            // shell_path with space rejected
            assert!(resolve_shell(None, Some("/bin/my shell"), None, None).is_err());
            // shell_path with tab rejected
            assert!(resolve_shell(None, Some("/bin/my\tshell"), None, None).is_err());
            // shell_path with path traversal rejected
            assert!(resolve_shell(None, Some("/bin/../tmp/pwned"), None, None).is_err());
            // shell_path with .. in filename (not traversal) should fail at exists, not traversal
            let err = resolve_shell(None, Some("/tmp/file..txt"), None, None).unwrap_err();
            assert!(!err.contains("path traversal"));
            assert!(err.contains("does not exist"));
            // System shell path accepted (if it exists)
            let system_shell = "/bin/sh";
            if std::path::Path::new(system_shell).exists() {
                assert!(resolve_shell(None, Some(system_shell), None, None).is_ok());
            }
        }
    }

    /// E-SYS-03: an unknown `shell` name must be rejected explicitly instead of
    /// silently falling back to the platform default shell; the documented names
    /// stay accepted (case-insensitively) and `shell_path`/`shell_arg` still
    /// override `shell`.
    #[test]
    fn esys03_invalid_shell_name_is_rejected() {
        // Names from the other platform are invalid here — that is exactly the
        // typo class that used to run in the wrong interpreter.
        let mut bogus: Vec<&str> = if cfg!(windows) {
            vec!["zsh", "bash", "sh"]
        } else {
            vec!["cmd", "powershell", "pwsh"]
        };
        bogus.extend(["definitely-not-a-shell", "cmd.exe", "C:\\Windows\\cmd.exe"]);
        for name in bogus {
            let err = resolve_shell(Some(name), None, None, None).unwrap_err();
            assert!(err.contains("Invalid shell"), "{} -> {}", name, err);
            assert!(err.contains(name), "{} -> {}", name, err);
            for supported in supported_shell_names() {
                assert!(
                    err.contains(supported),
                    "supported value '{}' missing from: {}",
                    supported,
                    err
                );
            }
        }

        for name in supported_shell_names() {
            // Case-insensitive and whitespace-tolerant.
            let upper = name.to_ascii_uppercase();
            assert!(
                resolve_shell(Some(&upper), None, None, None).is_ok(),
                "uppercase '{}' must resolve",
                upper
            );
            assert!(
                resolve_shell(Some(&format!(" {} ", name)), None, None, None).is_ok(),
                "padded '{}' must resolve",
                name
            );
        }

        // shell_path / shell_arg take precedence and are unaffected by the
        // (ignored) shell value: the override keeps its documented behavior.
        assert_eq!(
            resolve_shell(None, None, Some("/C"), None).unwrap(),
            ("cmd".to_string(), "/C".to_string())
        );
    }

    /// E-SYS-05: a spawn failure names the missing executable and points at PATH
    /// (the report showed a bare "program not found" with no mention of `pwsh`).
    #[test]
    fn esys05_spawn_error_names_program_and_hints_path() {
        let not_found = std::io::Error::new(std::io::ErrorKind::NotFound, "program not found");
        let message = spawn_error("pwsh.exe", &not_found);
        assert!(message.contains("pwsh.exe"), "{}", message);
        assert!(message.contains("PATH"), "{}", message);
        for name in supported_shell_names() {
            assert!(message.contains(name), "{}", message);
        }

        let denied = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "access denied");
        let message = spawn_error("powershell.exe", &denied);
        assert!(message.contains("powershell.exe"), "{}", message);
        assert!(message.contains("access denied"), "{}", message);
    }

    #[test]
    fn test_split_shell_tokens() {
        assert_eq!(split_shell_tokens("sh evil.sh"), vec!["sh", "evil.sh"]);
        assert_eq!(split_shell_tokens("sh\tevil.sh"), vec!["sh", "evil.sh"]);
        assert_eq!(
            split_shell_tokens(r#"sh "evil file.sh""#),
            vec!["sh", "\"evil file.sh\""]
        );
        assert_eq!(
            split_shell_tokens("sh 'evil file.sh'"),
            vec!["sh", "'evil file.sh'"]
        );
        assert_eq!(
            split_shell_tokens(r#"sh ev\"il.sh"#),
            vec!["sh", "ev\\\"il.sh"]
        );
        assert_eq!(split_shell_tokens(""), Vec::<String>::new());
    }

    #[test]
    fn test_scan_command_risk() {
        assert_eq!(scan_command_risk("ls -la"), 0);
        assert!(scan_command_risk("sh\tevil.sh") > 0);
        assert!(scan_command_risk("sh\u{3000}evil.sh") > 0);
        assert!(scan_command_risk("echo $IFS") > 0);
        // Tab inside quotes should not score
        assert_eq!(scan_command_risk("\"hello\tworld\""), 0);
    }

    #[test]
    fn test_has_script_prefix() {
        assert!(has_script_prefix("source evil.sh"));
        assert!(has_script_prefix("source\tevil.sh"));
        assert!(has_script_prefix(". evil.sh"));
        assert!(has_script_prefix(".\tevil.sh"));
        assert!(has_script_prefix("eval rm -rf /"));
        assert!(has_script_prefix("`whoami`"));
        assert!(!has_script_prefix(".hidden/file.sh"));
        assert!(!has_script_prefix("ls -la"));
    }

    #[test]
    fn test_is_script_execution_evasion() {
        #[cfg(not(windows))]
        {
            let (is_script, risk) = is_script_execution("sh\tevil.sh", "sh", "-c");
            assert!(is_script || risk > 0);

            let (is_script2, risk2) = is_script_execution(r#"sh ev\"il.sh"#, "sh", "-c");
            assert!(is_script2 || risk2 > 0);

            let (is_script3, risk3) = is_script_execution("source\tevil.sh", "sh", "-c");
            assert!(is_script3 || risk3 > 0);
        }
        #[cfg(windows)]
        {
            let (is_script, risk) = is_script_execution("cmd /c evil.bat", "cmd", "/C");
            assert!(is_script || risk > 0);

            let (is_script2, risk2) = is_script_execution("cmd /c\tevil.bat", "cmd", "/C");
            assert!(is_script2 || risk2 > 0);

            let (is_script3, risk3) =
                is_script_execution("powershell -File evil.ps1", "powershell.exe", "-Command");
            assert!(is_script3 || risk3 > 0);
        }
    }

    #[tokio::test]
    async fn test_emit_output_line_strips_trailing_cr() {
        // CRLF output: a single trailing '\r' is stripped from the emitted line
        // (matching the previous `lines()`-based reader) while embedded '\r' is
        // preserved. The raw snapshot capture is unaffected.
        let (tx, mut rx) = broadcast::channel(8);
        let missing_command = "td3-no-such-command";

        emit_output_line(&StreamType::Stdout, b"line\r", &tx, missing_command).await;
        assert_eq!(rx.recv().await.expect("line emitted").line, "line");

        emit_output_line(&StreamType::Stdout, b"a\rb\r", &tx, missing_command).await;
        assert_eq!(rx.recv().await.expect("line emitted").line, "a\rb");

        emit_output_line(&StreamType::Stdout, b"no-cr", &tx, missing_command).await;
        assert_eq!(rx.recv().await.expect("line emitted").line, "no-cr");
    }

    /// Harness for cwd classification (fix2 P3-3): run `command` with an
    /// explicit `cwd` parameter and `temp_dir` as the allowed working directory.
    async fn run_execute_command_with_cwd_in(
        temp_dir: &tempfile::TempDir,
        command: &str,
        cwd: &str,
    ) -> Result<CallToolResult, String> {
        let mut config = AppConfig::create_test_config();
        config.working_dir = temp_dir.path().to_path_buf();
        let state = ServerState::new(config.clone());
        let handler = crate::mcp::handler::McpHandler::new(state.clone(), &config);
        let (server_transport, _client_transport) = tokio::io::duplex(4096);
        let running = rmcp::service::serve_directly(handler, server_transport, None);
        let context = RequestContext::new(
            rmcp::model::NumberOrString::Number(1),
            running.peer().clone(),
        );

        let params = Parameters(ExecuteCommandParams {
            command: command.to_string(),
            cwd: Some(cwd.to_string()),
            timeout: Some(15),
            env: None,
            shell: None,
            shell_path: None,
            shell_arg: None,
            working_dir: None,
            stdin: None,
            max_output_chars: Some(5000),
            async_mode: None,
            description: None,
            disable_timeout: None,
        });
        execute_command(params, temp_dir.path(), state, context).await
    }

    /// fix2 P3-3: a cwd inside the working directory that does not exist is
    /// classified as "does not exist" instead of the old misleading "outside".
    #[tokio::test]
    async fn test_cwd_nonexistent_within_working_dir_reports_not_exists() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        let err =
            match run_execute_command_with_cwd_in(&temp_dir, "echo hi", "not-created-yet").await {
                Ok(_) => panic!("a nonexistent cwd must be rejected"),
                Err(e) => e,
            };
        assert!(err.contains("does not exist"), "{err}");
        assert!(!err.contains("outside"), "{err}");
    }

    /// fix2 P3-3: a cwd pointing at an existing file inside the working
    /// directory is reported as "not a directory".
    #[tokio::test]
    async fn test_cwd_file_path_reports_not_a_directory() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(temp_dir.path().join("plain-file.txt"), "x").expect("file written");
        let err =
            match run_execute_command_with_cwd_in(&temp_dir, "echo hi", "plain-file.txt").await {
                Ok(_) => panic!("a file cwd must be rejected"),
                Err(e) => e,
            };
        assert!(err.contains("is not a directory"), "{err}");
        assert!(!err.contains("outside"), "{err}");
    }

    /// fix2 P3-3: a cwd outside the working directory keeps the original
    /// rejection wording, whether or not that directory exists.
    #[tokio::test]
    async fn test_cwd_outside_working_dir_reports_outside() {
        let temp_dir = tempfile::tempdir().expect("temp dir");

        // (a) existing directory outside the working directory
        let outside_existing = temp_dir
            .path()
            .parent()
            .expect("temp dir has a parent")
            .to_string_lossy()
            .to_string();
        let err =
            match run_execute_command_with_cwd_in(&temp_dir, "echo hi", &outside_existing).await {
                Ok(_) => panic!("an outside cwd must be rejected"),
                Err(e) => e,
            };
        assert!(
            err.contains("outside the allowed working directory"),
            "{err}"
        );

        // (b) nonexistent absolute path outside the working directory
        let outside_missing = if cfg!(windows) {
            r"C:\fix2-no-such-outside-cwd"
        } else {
            "/fix2-no-such-outside-cwd"
        };
        let err = match run_execute_command_with_cwd_in(&temp_dir, "echo hi", outside_missing).await
        {
            Ok(_) => panic!("an outside cwd must be rejected"),
            Err(e) => e,
        };
        assert!(
            err.contains("outside the allowed working directory"),
            "{err}"
        );
    }

    /// fix2 P3-3: an existing subdirectory inside the working directory is used
    /// as the child's current directory (the case that must keep working after
    /// the resolution change).
    #[tokio::test]
    async fn test_cwd_existing_subdir_is_used_as_current_dir() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(temp_dir.path().join("fix2-cwd-sub")).expect("subdir");

        let command = if cfg!(windows) { "cd" } else { "pwd" };
        let result = run_execute_command_with_cwd_in(&temp_dir, command, "fix2-cwd-sub")
            .await
            .expect("existing subdir cwd executes");
        let text = result_text(&result);
        assert!(
            text.contains("fix2-cwd-sub"),
            "child process runs in the requested cwd: {text:?}"
        );
    }
}

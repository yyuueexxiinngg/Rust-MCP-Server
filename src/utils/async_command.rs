use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::LazyLock;
use std::time::Instant;
use tokio::sync::{broadcast, watch};

#[cfg(windows)]
use crate::utils::text_encoding::decode_console_text;

#[derive(Debug, Clone)]
pub struct OutputLine {
    pub stream: StreamType,
    pub line: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamType {
    Stdout,
    Stderr,
}

const MAX_OUTPUT_HISTORY: usize = 1000;

/// Exit-code sentinel recorded for a background command that its timeout
/// watchdog killed (E-SYS-08).
///
/// Negative values never collide with real exit codes: Unix reports signal
/// deaths as `128 + N` and Windows exit codes are `DWORD` (0..=4294967295).
/// Monitor maps this value to a "timed out (killed by the timeout watchdog)"
/// terminal state instead of the bare `exit code: 1` a forced kill produces.
pub const TIMEOUT_EXIT_SENTINEL: i32 = -14;

pub struct MonitorState {
    pub last_activity: Instant,
    pub exit_code: Option<i32>,
    pub pid: Option<u32>,
    pub tx: broadcast::Sender<OutputLine>,
    pub output_history: VecDeque<OutputLine>,
    pub exit_tx: watch::Sender<Option<i32>>,
    /// Optional short label supplied by the caller (`Bash.description`).
    pub description: Option<String>,
    /// True for a command that must not be dropped by idle cleanup while it is
    /// still running (`Bash.disable_timeout`, or a sync run converted to the
    /// background after its timeout elapsed).
    pub persistent: bool,
    /// Hold a receiver so the watch channel never closes.
    _exit_rx: watch::Receiver<Option<i32>>,
}

pub struct AsyncCommandManager {
    pub states: HashMap<String, MonitorState>,
    pub max_concurrent: usize,
}

impl AsyncCommandManager {
    pub fn new(max_concurrent: usize) -> Self {
        Self {
            states: HashMap::new(),
            max_concurrent,
        }
    }

    /// Register a command and return the id it was stored under.
    ///
    /// Command ids are millisecond timestamps (`cmd_{millis}`), so two commands
    /// can collide. A collision must never overwrite the running state of the
    /// earlier command: the id is suffixed until it is free, and the caller is
    /// expected to report the id that comes back.
    pub fn register(
        &mut self,
        id: String,
        pid: Option<u32>,
        tx: broadcast::Sender<OutputLine>,
        description: Option<String>,
        persistent: bool,
    ) -> Result<String, String> {
        if self.states.len() >= self.max_concurrent {
            return Err(format!(
                "Maximum concurrent commands reached: {}",
                self.max_concurrent
            ));
        }
        let mut id = id;
        if self.states.contains_key(&id) {
            let mut suffix = 1u32;
            loop {
                let candidate = format!("{}-{}", id, suffix);
                if !self.states.contains_key(&candidate) {
                    id = candidate;
                    break;
                }
                suffix += 1;
            }
        }
        let now = Instant::now();
        let (exit_tx, exit_rx) = watch::channel(None);
        self.states.insert(
            id.clone(),
            MonitorState {
                last_activity: now,
                exit_code: None,
                pid,
                tx,
                output_history: VecDeque::with_capacity(MAX_OUTPUT_HISTORY),
                exit_tx,
                description,
                persistent,
                _exit_rx: exit_rx,
            },
        );
        Ok(id)
    }

    pub fn get(&self, id: &str) -> Option<&MonitorState> {
        self.states.get(id)
    }

    pub fn cleanup_expired(&mut self, timeout_secs: u64) {
        let now = Instant::now();
        self.states.retain(|_, state| {
            // A persistent command must survive cleanup while it is still
            // running (its only other exit is an explicit Monitor signal).
            // Once it has finished, normal expiry applies again so a long
            // session cannot accumulate uncollectable states (register()
            // refuses new commands at max_concurrent).
            if state.persistent && state.exit_code.is_none() {
                return true;
            }
            let elapsed = now.duration_since(state.last_activity).as_secs();
            elapsed < timeout_secs
        });
    }

    /// Sets `exit_code` only if it is currently `None` (first-writer-wins semantics).
    /// Also updates `last_activity` and notifies `exit_tx` watchers.
    /// Returns `true` if the value was newly set.
    pub fn try_set_exit_code(&mut self, id: &str, code: i32) -> bool {
        if let Some(state) = self.states.get_mut(id) {
            if state.exit_code.is_none() {
                state.exit_code = Some(code);
                state.last_activity = Instant::now();
                let _ = state.exit_tx.send(Some(code));
                return true;
            }
        }
        false
    }

    /// Start a background task that periodically cleans up expired command states.
    /// Only starts once; subsequent calls are ignored.
    pub fn start_periodic_cleanup(interval_secs: u64, expire_timeout_secs: u64) {
        static CLEANUP_GUARD: std::sync::Mutex<bool> = std::sync::Mutex::new(false);
        let should_start = {
            if let Ok(mut guard) = CLEANUP_GUARD.lock() {
                if !*guard {
                    *guard = true;
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if !should_start {
            return;
        }
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(tokio::time::Duration::from_secs(interval_secs)).await;
                let mut manager = GLOBAL_ASYNC_COMMANDS.lock().await;
                manager.cleanup_expired(expire_timeout_secs);
            }
        });
    }

    /// Send `signal` to the process tree rooted at `pid`.
    ///
    /// Unix: process-group `kill` first, falling back to the single process on
    /// `ESRCH`. Windows: there is no graceful console-signal channel, so
    /// `terminate`, `kill` and `interrupt` all force-terminate the tree with
    /// `taskkill /T /F`, and a failing `taskkill` is reported as an error.
    pub async fn send_signal(pid: u32, signal: &str) -> Result<(), String> {
        #[cfg(unix)]
        {
            let sig = match signal {
                "terminate" => libc::SIGTERM,
                "kill" => libc::SIGKILL,
                "interrupt" => libc::SIGINT,
                _ => libc::SIGTERM,
            };
            let pid_i32 = pid as i32;
            let (result, errno) = tokio::task::spawn_blocking(move || unsafe {
                // Try process-group kill first (matches setpgid strategy in bash.rs)
                let r = libc::kill(-pid_i32, sig);
                if r != 0 {
                    let err = std::io::Error::last_os_error();
                    if err.raw_os_error() == Some(libc::ESRCH) {
                        // Process group doesn't exist (setpgid likely failed);
                        // fall back to single-process kill.
                        let r2 = libc::kill(pid_i32, sig);
                        let errno2 = if r2 != 0 {
                            std::io::Error::last_os_error().raw_os_error().unwrap_or(-1)
                        } else {
                            0
                        };
                        (r2, errno2)
                    } else {
                        (r, err.raw_os_error().unwrap_or(-1))
                    }
                } else {
                    (r, 0)
                }
            })
            .await
            .map_err(|e| format!("Failed to spawn signal task: {}", e))?;
            if result != 0 {
                return Err(format!(
                    "Failed to send signal {} to pid {}: errno={}",
                    signal, pid, errno
                ));
            }
        }
        #[cfg(windows)]
        {
            // Windows offers no graceful console-signal channel: `taskkill /T`
            // without `/F` cannot stop console processes at all (it exits 128
            // with "only forced termination is possible"), so terminate, kill
            // and interrupt all force-terminate the process tree. The requested
            // signal name therefore selects no distinct taskkill mode here.
            let _ = signal;
            let pid_str = pid.to_string();
            let output = tokio::process::Command::new("taskkill")
                .args(["/PID", &pid_str, "/T", "/F"])
                .output()
                .await
                .map_err(|e| format!("Failed to run taskkill for pid {}: {}", pid, e))?;
            if !output.status.success() {
                return Err(format!(
                    "taskkill failed for pid {}: {}",
                    pid,
                    console_output_summary(&output)
                ));
            }
        }
        Ok(())
    }
}

/// One-line, length-capped summary of a failed `taskkill` run.
///
/// `taskkill` writes its diagnostics in the console code page — GBK on a
/// Chinese Windows — so the bytes go through [`decode_console_text`] before
/// they can reach a user-visible error message. Newlines are collapsed and the
/// result is capped so a single failure cannot flood the response.
#[cfg(windows)]
fn console_output_summary(output: &std::process::Output) -> String {
    const MAX_SUMMARY_CHARS: usize = 300;

    let mut parts = Vec::new();
    for bytes in [&output.stdout, &output.stderr] {
        let collapsed = decode_console_text(bytes)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !collapsed.is_empty() {
            parts.push(collapsed);
        }
    }
    if parts.is_empty() {
        return format!("no output (exit code {:?})", output.status.code());
    }

    let summary = parts.join("; ");
    if summary.chars().count() > MAX_SUMMARY_CHARS {
        let truncated: String = summary.chars().take(MAX_SUMMARY_CHARS).collect();
        return format!("{}...", truncated);
    }
    summary
}

/// Captured output from a spawned command.
#[derive(Debug)]
pub struct CommandOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: Option<i32>,
}

/// Unified command lifecycle helper.
///
/// Provides async and synchronous timeout-based execution wrappers
/// so that `bash.rs`, `monitor.rs`, and `office_converter.rs` share
/// the same kill / grace-period / output-capture semantics.
pub struct CommandRunner;

/// A still-running child handed back when a sync wait hits its timeout.
///
/// A1 semantics: the process keeps running and its pipes stay open so the
/// caller can register it for Monitor tracking without losing the output
/// produced before the timeout — `stdout_pre`/`stderr_pre` carry the bytes the
/// concurrent drain already read (F5-P2), and the remaining pipes deliver the
/// rest.
pub struct PendingChild {
    pub child: tokio::process::Child,
    pub pid: Option<u32>,
    pub stdout: Option<tokio::process::ChildStdout>,
    pub stderr: Option<tokio::process::ChildStderr>,
    /// Bytes read from stdout before the timeout elapsed.
    pub stdout_pre: Vec<u8>,
    /// Bytes read from stderr before the timeout elapsed.
    pub stderr_pre: Vec<u8>,
}

/// Outcome of a sync wait.
pub enum SyncWait {
    /// The child finished inside the timeout; output is captured.
    Finished(CommandOutput),
    /// The timeout elapsed and nothing was killed: the live child is handed
    /// back for background monitoring (A1). Boxed because a live child is much
    /// larger than a finished output.
    TimedOut(Box<PendingChild>),
}

/// One drain step of a sync run.
enum DrainStep {
    /// EOF, a read error or an already-closed pipe: the handle is finished.
    Done,
    /// Bytes were appended to the stream buffer.
    Data,
}

/// Read one chunk from `handle` into `buf`.
///
/// A missing handle reports [`DrainStep::Done`]. Read errors end the stream
/// silently, matching the historical `read_to_end` behavior (the caller still
/// gets the exit code and everything read so far).
async fn drain_once<R>(handle: &mut Option<R>, buf: &mut Vec<u8>) -> DrainStep
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;

    let Some(reader) = handle.as_mut() else {
        return DrainStep::Done;
    };
    let mut chunk = [0u8; 8192];
    match reader.read(&mut chunk).await {
        Ok(0) | Err(_) => DrainStep::Done,
        Ok(n) => {
            buf.extend_from_slice(&chunk[..n]);
            DrainStep::Data
        }
    }
}

impl CommandRunner {
    /// Run a `tokio::process::Command` with a timeout, capturing stdout/stderr.
    ///
    /// Both pipes are drained **concurrently with the wait** (F5-P2): a child
    /// whose output exceeds the anonymous-pipe buffer (≈64 KB on Windows)
    /// blocks on its write end and never exits while nobody reads, which made a
    /// 0.2 s command with a 205 KB output look like a 30 s timeout and get
    /// converted to a background command. The deadline covers the whole drain,
    /// so a pipe held open by a detached grandchild can no longer stall the call
    /// past its timeout.
    ///
    /// Unlike the historical kill-on-timeout helper, a timeout here is
    /// **non-destructive**: the still-running child (and its pipe handles) is
    /// returned as [`SyncWait::TimedOut`] so the caller can hand it to the
    /// Monitor machinery (A1: sync timeout converts to a background command).
    /// Everything read before the timeout travels with it in
    /// [`PendingChild::stdout_pre`]/`stderr_pre`, so no byte is lost and none is
    /// read twice. `Err` is reserved for spawn/stdin failures.
    pub async fn run_with_timeout(
        cmd: &mut tokio::process::Command,
        timeout_secs: u64,
        stdin_content: Option<&str>,
    ) -> Result<SyncWait, String> {
        use tokio::io::AsyncWriteExt;

        if stdin_content.is_some() {
            cmd.stdin(std::process::Stdio::piped());
        }

        let mut child = cmd.spawn().map_err(|e| {
            // E-SYS-05: name the executable and add a PATH hint so "program not
            // found" from a missing shell (e.g. `shell="pwsh"`) is actionable.
            format!(
                "Failed to spawn command '{}': {}. Check that the executable is installed and available on PATH.",
                cmd.as_std().get_program().to_string_lossy(),
                e
            )
        })?;

        if let Some(content) = stdin_content {
            if let Some(mut stdin) = child.stdin.take() {
                stdin
                    .write_all(content.as_bytes())
                    .await
                    .map_err(|e| format!("Failed to write to stdin: {}", e))?;
            }
        }

        let pid = child.id();
        let mut stdout_handle = child.stdout.take();
        let mut stderr_handle = child.stderr.take();
        let mut stdout_pre: Vec<u8> = Vec::new();
        let mut stderr_pre: Vec<u8> = Vec::new();
        let mut status: Option<std::process::ExitStatus> = None;

        let deadline = tokio::time::sleep(tokio::time::Duration::from_secs(timeout_secs));
        tokio::pin!(deadline);

        // `read` and `Child::wait` are both documented cancel-safe, so an
        // abandoned branch never loses a byte or an exit status.
        enum Step {
            Timeout,
            StdoutDone,
            StderrDone,
            Exited(std::process::ExitStatus),
            Progress,
        }

        loop {
            if status.is_some() && stdout_handle.is_none() && stderr_handle.is_none() {
                break;
            }

            // Only plain values leave this block: the handles and the child stay
            // borrowed inside it, so the timeout branch below can still move
            // them into `PendingChild`.
            let step = {
                tokio::select! {
                    biased;
                    _ = &mut deadline => Step::Timeout,
                    drained = drain_once(&mut stdout_handle, &mut stdout_pre),
                        if stdout_handle.is_some() => match drained {
                            DrainStep::Done => Step::StdoutDone,
                            DrainStep::Data => Step::Progress,
                        },
                    drained = drain_once(&mut stderr_handle, &mut stderr_pre),
                        if stderr_handle.is_some() => match drained {
                            DrainStep::Done => Step::StderrDone,
                            DrainStep::Data => Step::Progress,
                        },
                    waited = child.wait(), if status.is_none() => match waited {
                        Ok(exit_status) => Step::Exited(exit_status),
                        Err(e) => return Err(format!("Failed to execute command: {}", e)),
                    },
                }
            };

            match step {
                Step::Timeout => {
                    // Timeout: hand the live child back instead of killing it.
                    return Ok(SyncWait::TimedOut(Box::new(PendingChild {
                        child,
                        pid,
                        stdout: stdout_handle,
                        stderr: stderr_handle,
                        stdout_pre,
                        stderr_pre,
                    })));
                }
                Step::StdoutDone => stdout_handle = None,
                Step::StderrDone => stderr_handle = None,
                Step::Exited(exit_status) => status = Some(exit_status),
                Step::Progress => {}
            }
        }

        Ok(SyncWait::Finished(CommandOutput {
            stdout: stdout_pre,
            stderr: stderr_pre,
            exit_code: status.and_then(|status| status.code()),
        }))
    }

    /// Synchronous wrapper for `std::process::Command` with timeout polling.
    ///
    /// Extracted from `office_converter.rs` so that all blocking command
    /// execution lives in one place and shares the same timeout/kill
    /// semantics (kill on timeout, 200 ms polling interval).
    pub fn run_sync_with_timeout(
        cmd: &mut std::process::Command,
        timeout_secs: u64,
    ) -> Result<std::process::Output, String> {
        let mut child = cmd.spawn().map_err(|e| {
            format!(
                "Failed to spawn command '{}': {}. Check that the executable is installed and available on PATH.",
                cmd.get_program().to_string_lossy(),
                e
            )
        })?;

        let start = std::time::Instant::now();
        let timeout = std::time::Duration::from_secs(timeout_secs);

        loop {
            match child.try_wait() {
                Ok(Some(_)) => {
                    return child
                        .wait_with_output()
                        .map_err(|e| format!("Failed to get output: {}", e));
                }
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(format!("Command timed out after {} seconds", timeout_secs));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                Err(e) => return Err(format!("Failed to wait for command: {}", e)),
            }
        }
    }

    /// Wrapper around `AsyncCommandManager::send_signal`.
    pub async fn send_signal(pid: u32, signal: &str) -> Result<(), String> {
        AsyncCommandManager::send_signal(pid, signal).await
    }
}

pub static GLOBAL_ASYNC_COMMANDS: LazyLock<tokio::sync::Mutex<AsyncCommandManager>> =
    LazyLock::new(|| tokio::sync::Mutex::new(AsyncCommandManager::new(16)));

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::os::windows::process::ExitStatusExt;

    /// Build a synthetic `taskkill` result so the summary helper can be
    /// exercised without spawning anything.
    fn fake_taskkill_output(stdout: &[u8], stderr: &[u8], code: u32) -> std::process::Output {
        std::process::Output {
            status: std::process::ExitStatus::from_raw(code),
            stdout: stdout.to_vec(),
            stderr: stderr.to_vec(),
        }
    }

    /// P2-3: taskkill diagnostics are console bytes (GBK on a Chinese Windows)
    /// and must come out decoded onto a single line.
    #[test]
    fn test_console_output_summary_decodes_gbk_to_single_line() {
        // "错误: 没有找到进程 "999999999"。" with a trailing CRLF, as GBK bytes.
        let stderr = [
            0xB4, 0xED, 0xCE, 0xF3, 0x3A, 0x20, 0xC3, 0xBB, 0xD3, 0xD0, 0xD5, 0xD2, 0xB5, 0xBD,
            0xBD, 0xF8, 0xB3, 0xCC, 0x20, 0x22, 0x39, 0x39, 0x39, 0x39, 0x39, 0x39, 0x39, 0x39,
            0x39, 0x22, 0xA1, 0xA3, 0x0D, 0x0A,
        ];
        let summary = console_output_summary(&fake_taskkill_output(b"", &stderr, 128));
        assert_eq!(summary, "错误: 没有找到进程 \"999999999\"。");
        assert!(!summary.contains(char::REPLACEMENT_CHARACTER));
    }

    #[test]
    fn test_console_output_summary_combines_streams() {
        let output = fake_taskkill_output(b"out part", b"err part", 1);
        assert_eq!(console_output_summary(&output), "out part; err part");
    }

    #[test]
    fn test_console_output_summary_caps_length() {
        let stdout = vec![b'x'; 400];
        let summary = console_output_summary(&fake_taskkill_output(&stdout, b"tail part", 1));
        assert!(summary.ends_with("..."), "{summary}");
        assert_eq!(summary.chars().count(), 303);
        assert!(!summary.contains("tail part"), "summary must be capped");
    }

    #[test]
    fn test_console_output_summary_without_output_reports_exit_code() {
        let summary = console_output_summary(&fake_taskkill_output(b"", b"", 5));
        assert_eq!(summary, "no output (exit code Some(5))");
    }

    /// P2-3 failure path against the real taskkill: a pid that cannot exist
    /// must produce an error carrying taskkill's decoded reason, not a
    /// swallowed failure.
    #[tokio::test]
    async fn test_send_signal_reports_taskkill_failure_with_decoded_summary() {
        let pid = 999_999_999_u32;
        let err = AsyncCommandManager::send_signal(pid, "kill")
            .await
            .expect_err("taskkill must fail for a pid that does not exist");
        assert!(
            err.contains(&format!("taskkill failed for pid {}", pid)),
            "{err}"
        );
        let (_, summary) = err.split_once(": ").expect("summary after the colon");
        assert!(!summary.is_empty(), "{err}");
        assert!(
            !summary.contains(char::REPLACEMENT_CHARACTER),
            "taskkill output must be decoded, not lossy: {err}"
        );
        assert!(
            !summary.contains('\n') && !summary.contains('\r'),
            "summary must be a single line: {err}"
        );
        // taskkill names the pid it could not find; that text only survives
        // decoding, which is exactly what this regression pins down.
        assert!(summary.contains(&pid.to_string()), "{err}");
    }
}

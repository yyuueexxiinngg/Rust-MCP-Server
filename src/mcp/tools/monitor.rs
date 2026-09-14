use crate::utils::async_command::{CommandRunner, OutputLine, StreamType, GLOBAL_ASYNC_COMMANDS};
use crate::utils::temp::OutputSnapshotStore;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::JsonSchema;
use serde::Deserialize;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MonitorParams {
    #[schemars(description = "Command ID returned by Bash tool when executed with async=true")]
    pub command_id: String,
    #[schemars(description = "Operation: stream, wait, or signal. Default: wait")]
    pub operation: Option<String>,
    #[schemars(description = "Timeout in seconds (default: 60 for wait, 30 for stream)")]
    pub timeout: Option<u64>,
    #[schemars(
        description = "Signal to send: terminate, kill, or interrupt (for signal operation). On Windows all three force-terminate the process tree (taskkill /T /F), because console processes cannot be stopped gracefully; signalling fails with an error when no process id was recorded or the signal name is unknown"
    )]
    pub signal: Option<String>,
    #[schemars(description = "Maximum output lines to return in stream mode (default: 100)")]
    pub max_lines: Option<usize>,
}

pub async fn monitor(params: Parameters<MonitorParams>) -> Result<CallToolResult, String> {
    let params = params.0;
    let op = params.operation.as_deref().unwrap_or("wait");

    match op {
        "stream" => {
            // Lock, extract rx and history, drop guard before awaits
            let (mut rx, max_lines, timeout_secs, history, description, exit_code) = {
                let manager = GLOBAL_ASYNC_COMMANDS.lock().await;
                let state = manager
                    .get(&params.command_id)
                    .ok_or_else(|| format!("Command not found: {}", params.command_id))?;
                let history: Vec<_> = state.output_history.iter().cloned().collect();
                (
                    state.tx.subscribe(),
                    params.max_lines.unwrap_or(100),
                    params.timeout.unwrap_or(30),
                    history,
                    state.description.clone(),
                    state.exit_code,
                )
            };

            let mut lines = Vec::new();
            if let Some(description) = &description {
                lines.push(description_line(description));
            }
            let timeout = tokio::time::Duration::from_secs(timeout_secs);

            // Replay historical output first; truncation of the buffered
            // history is announced explicitly instead of staying silent.
            if history.len() > max_lines {
                lines.push(format!(
                    "[Truncated: showing first {} of {} buffered lines — raise max_lines for more]",
                    max_lines,
                    history.len()
                ));
            }
            for line in history.iter().take(max_lines) {
                lines.push(format_output_line(line));
            }

            // E-SYS-04: a command that already recorded an exit code can never
            // produce another line, so streaming it must return its terminal
            // state and the buffered output immediately instead of blocking
            // until the caller's timeout elapses.
            if let Some(code) = exit_code {
                if lines.len() < max_lines {
                    lines.push(format!(
                        "[completed] Command already completed with {}; no further output can arrive.",
                        describe_exit_code(code)
                    ));
                } else {
                    lines.push(format!(
                        "[completed] Command already completed with {}.",
                        describe_exit_code(code)
                    ));
                }
                return stream_result(&params.command_id, lines);
            }

            let needs_stream = lines.len() < max_lines;
            let completed = if needs_stream {
                tokio::time::timeout(timeout, async {
                    loop {
                        match rx.recv().await {
                            Ok(line) => {
                                lines.push(format_output_line(&line));
                                if lines.len() >= max_lines {
                                    break;
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                })
                .await
            } else {
                Ok(())
            };

            if completed.is_err() {
                if lines.is_empty() {
                    lines.push("[timeout] Monitor timed out with no output".to_string());
                } else {
                    lines.push(format!(
                        "[timeout] Monitor timed out after {} lines",
                        lines.len()
                    ));
                }
            }

            stream_result(&params.command_id, lines)
        }
        "wait" => {
            let timeout = tokio::time::Duration::from_secs(params.timeout.unwrap_or(60));
            let deadline = tokio::time::Instant::now() + timeout;

            // Subscribe under the manager lock while capturing any
            // already-known exit code.
            let (mut rx, mut completed) = {
                let mgr = GLOBAL_ASYNC_COMMANDS.lock().await;
                let state = mgr.get(&params.command_id).ok_or_else(|| {
                    format!("Command '{}' has been cleaned up", params.command_id)
                })?;
                let known = *state.exit_tx.borrow();
                let rx = state.exit_tx.subscribe();
                (rx, known)
            };

            // After subscribing, check the current value once more.
            // If the process completed between the first borrow() and subscribe(),
            // the new receiver already sees the updated value, but changed() won't
            // fire until the next update. This closes the get-subscribe race window.
            if completed.is_none() {
                completed = *rx.borrow();
            }
            if let Some(code) = completed {
                return wait_completed_result(&params.command_id, code).await;
            }

            let wait_fut = async {
                while rx.changed().await.is_ok() {
                    if let Some(code) = *rx.borrow() {
                        return Some(code);
                    }
                }
                None
            };

            match tokio::time::timeout(deadline - tokio::time::Instant::now(), wait_fut).await {
                Ok(Some(code)) => wait_completed_result(&params.command_id, code).await,
                _ => Err("Monitor wait timed out".to_string()),
            }
        }
        "signal" => {
            let signal = params.signal.as_deref().unwrap_or("terminate");
            // Negative sentinel exit codes used to record the signal type.
            // On Unix, real signal-kill exit codes are 128+N, so negative values
            // never conflict. On Windows, exit codes are DWORD (0..=4294967295),
            // so negative sentinel values are also safe there.
            let sentinel_code = match signal {
                "kill" => -9,
                "terminate" => -15,
                "interrupt" => -2,
                other => {
                    return Err(format!(
                        "Unknown signal '{}'. Use: terminate, kill, or interrupt",
                        other
                    ))
                }
            };
            let (pid, exit_code, description) = {
                let manager = GLOBAL_ASYNC_COMMANDS.lock().await;
                let state = manager
                    .get(&params.command_id)
                    .ok_or_else(|| format!("Command not found: {}", params.command_id))?;
                (state.pid, state.exit_code, state.description.clone())
            };

            // P2-2 (批 7): a command that already recorded an exit code is done.
            // Report its final state instead of signalling — this also removes
            // the chance that a stale pid, meanwhile reused by an unrelated
            // process, would be terminated by taskkill.
            if let Some(code) = exit_code {
                let mut msg = String::new();
                if let Some(description) = &description {
                    msg.push_str(&description_line(description));
                    msg.push('\n');
                }
                msg.push_str(&format!(
                    "Command '{}' has already completed with {}; no signal was sent.",
                    params.command_id,
                    describe_exit_code(code)
                ));
                return Ok(CallToolResult::success(vec![
                    rmcp::model::ContentBlock::text(msg),
                ]));
            }

            let Some(pid) = pid else {
                return Err(format!(
                    "Cannot signal command '{}': no process id recorded",
                    params.command_id
                ));
            };

            // A failed signal is reported as an error: no sentinel, no success
            // wording — the process is still running and wait/stream must show
            // its real lifecycle rather than a fabricated completion.
            CommandRunner::send_signal(pid, signal).await.map_err(|e| {
                format!(
                    "Failed to signal command '{}' (pid {}): {}",
                    params.command_id, pid, e
                )
            })?;

            // try_set_exit_code ensures we never overwrite a value already
            // set by the bash.rs async task (natural exit / timeout).
            let mut manager = GLOBAL_ASYNC_COMMANDS.lock().await;
            manager.try_set_exit_code(&params.command_id, sentinel_code);

            let msg = match &description {
                Some(description) => format!(
                    "{}\nSent signal {} to the process tree of command {} (pid {}). On Windows signals force-terminate the process tree. Use wait operation to confirm the final state.",
                    description_line(description),
                    signal,
                    params.command_id,
                    pid
                ),
                None => format!(
                    "Sent signal {} to the process tree of command {} (pid {}). On Windows signals force-terminate the process tree. Use wait operation to confirm the final state.",
                    signal, params.command_id, pid
                ),
            };
            Ok(CallToolResult::success(vec![
                rmcp::model::ContentBlock::text(msg),
            ]))
        }
        _ => Err(format!(
            "Unknown operation: {}. Use: stream, wait, signal",
            op
        )),
    }
}

/// Maximum number of buffered output lines attached to a successful wait result.
const WAIT_TAIL_LINES: usize = 50;

/// Finish a `stream` response: join the collected lines and append the
/// `[Full output saved]` block when the runner persisted one.
fn stream_result(command_id: &str, lines: Vec<String>) -> Result<CallToolResult, String> {
    let mut text = lines.join("\n");
    if text.is_empty() {
        text = "(no output yet)".to_string();
    }
    if let Some(block) = saved_output_block(command_id) {
        text.push_str("\n\n");
        text.push_str(&block);
    }
    Ok(CallToolResult::success(vec![
        rmcp::model::ContentBlock::text(text),
    ]))
}

/// `description: …` header line echoed for a command started with
/// `Bash.description` (B2). Monitor never invents a description.
fn description_line(description: &str) -> String {
    format!("description: {}", description)
}

/// Format one buffered output line with its stream origin tag.
fn format_output_line(line: &OutputLine) -> String {
    format!(
        "[{}] {}",
        if matches!(line.stream, StreamType::Stderr) {
            "stderr"
        } else {
            "stdout"
        },
        line.line
    )
}

/// Translate an exit code into a human-readable terminal state description.
///
/// Negative sentinel values (recorded by the `signal` operation) map to the
/// signal that stopped the process; normal codes keep the historical
/// `exit code: N` wording.
fn describe_exit_code(code: i32) -> String {
    match code {
        -9 => "stopped by kill signal".to_string(),
        -15 => "stopped by terminate signal".to_string(),
        -2 => "interrupted".to_string(),
        crate::utils::async_command::TIMEOUT_EXIT_SENTINEL => {
            "timed out (killed by the timeout watchdog)".to_string()
        }
        n => format!("exit code: {}", n),
    }
}

/// Build the success response for a completed wait: the terminal state plus
/// the last buffered output lines, so callers can inspect the result without
/// a follow-up stream call. When the async runner persisted a full-output
/// snapshot, its `[Full output saved]` block is appended.
async fn wait_completed_result(command_id: &str, code: i32) -> Result<CallToolResult, String> {
    let tail = output_tail(command_id, WAIT_TAIL_LINES).await;
    let description = {
        let mgr = GLOBAL_ASYNC_COMMANDS.lock().await;
        mgr.get(command_id)
            .and_then(|state| state.description.clone())
    };
    let mut text = match &description {
        Some(description) => format!(
            "{}\nCommand completed with {}",
            description_line(description),
            describe_exit_code(code)
        ),
        None => format!("Command completed with {}", describe_exit_code(code)),
    };
    if !tail.is_empty() {
        text.push_str(&format!(
            "\n[output tail, last {} lines]\n{}",
            tail.len(),
            tail.join("\n")
        ));
    }
    if let Some(block) = saved_output_block(command_id) {
        text.push_str("\n\n");
        text.push_str(&block);
    }
    Ok(CallToolResult::success(vec![
        rmcp::model::ContentBlock::text(text),
    ]))
}

/// `[Full output saved]` block for a command whose full output was persisted
/// by the async runner, when that snapshot still exists on disk.
fn saved_output_block(command_id: &str) -> Option<String> {
    OutputSnapshotStore::path_for_command(command_id)
        .map(|path| OutputSnapshotStore::saved_block(&path))
}

/// Snapshot the last `max` buffered output lines of `command_id`.
async fn output_tail(command_id: &str, max: usize) -> Vec<String> {
    let mgr = GLOBAL_ASYNC_COMMANDS.lock().await;
    match mgr.get(command_id) {
        Some(state) => state
            .output_history
            .iter()
            .rev()
            .take(max)
            .rev()
            .map(format_output_line)
            .collect(),
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::broadcast;

    #[test]
    fn test_monitor_params_deserialization() {
        let json = r#"{"command_id":"cmd-123","operation":"stream","timeout":10,"max_lines":50}"#;
        let params: MonitorParams = serde_json::from_str(json).unwrap();
        assert_eq!(params.command_id, "cmd-123");
        assert_eq!(params.operation, Some("stream".to_string()));
        assert_eq!(params.timeout, Some(10));
        assert_eq!(params.max_lines, Some(50));
        assert!(params.signal.is_none());
    }

    #[test]
    fn test_monitor_params_defaults() {
        let json = r#"{"command_id":"cmd-456"}"#;
        let params: MonitorParams = serde_json::from_str(json).unwrap();
        assert_eq!(params.command_id, "cmd-456");
        assert_eq!(params.operation, None);
        assert_eq!(params.timeout, None);
        assert_eq!(params.signal, None);
        assert_eq!(params.max_lines, None);
    }

    #[tokio::test]
    async fn test_monitor_unknown_operation() {
        let (tx, _rx) = broadcast::channel(16);
        let cmd_id = "test-unknown-op-1".to_string();
        {
            let mut mgr = GLOBAL_ASYNC_COMMANDS.lock().await;
            mgr.register(cmd_id.clone(), None, tx, None, false).unwrap();
        }

        let params = Parameters(MonitorParams {
            command_id: cmd_id,
            operation: Some("invalid_op".to_string()),
            timeout: None,
            signal: None,
            max_lines: None,
        });
        let result = monitor(params).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("Unknown operation"));
    }

    /// Register `cmd_id` in the global manager with the given recorded pid.
    async fn register_command(cmd_id: &str, pid: Option<u32>) {
        let (tx, _rx) = broadcast::channel(16);
        let mut mgr = GLOBAL_ASYNC_COMMANDS.lock().await;
        mgr.register(cmd_id.to_string(), pid, tx, None, false)
            .unwrap();
    }

    /// Register `cmd_id` with a description line (B2).
    async fn register_described_command(cmd_id: &str, description: &str) {
        let (tx, _rx) = broadcast::channel(16);
        let mut mgr = GLOBAL_ASYNC_COMMANDS.lock().await;
        mgr.register(
            cmd_id.to_string(),
            None,
            tx,
            Some(description.to_string()),
            false,
        )
        .unwrap();
    }

    /// Recorded exit code for `cmd_id`, or `None` while it is still running.
    async fn recorded_exit_code(cmd_id: &str) -> Option<i32> {
        let mgr = GLOBAL_ASYNC_COMMANDS.lock().await;
        mgr.get(cmd_id).and_then(|state| state.exit_code)
    }

    /// E-SYS-04: `stream` on an already-finished command must return its
    /// terminal state and buffered output immediately — it used to block for the
    /// whole caller timeout and then print a misleading "[timeout]" line.
    #[tokio::test]
    async fn esys04_stream_on_completed_command_returns_immediately() {
        let cmd_id = "test-stream-completed-1";
        register_command(cmd_id, None).await;
        {
            let mut mgr = GLOBAL_ASYNC_COMMANDS.lock().await;
            let state = mgr.states.get_mut(cmd_id).expect("registered");
            state.output_history.push_back(OutputLine {
                stream: StreamType::Stdout,
                line: "done-line".to_string(),
            });
            assert!(mgr.try_set_exit_code(cmd_id, 0));
        }

        let started = tokio::time::Instant::now();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            monitor(Parameters(MonitorParams {
                command_id: cmd_id.to_string(),
                operation: Some("stream".to_string()),
                // Deliberately long: the terminal state must short-circuit it.
                timeout: Some(600),
                signal: None,
                max_lines: None,
            })),
        )
        .await
        .expect("stream on a finished command must not block")
        .expect("stream result");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "stream took {:?}",
            started.elapsed()
        );

        let text = result_text(&result);
        assert!(text.contains("[stdout] done-line"), "{text}");
        assert!(
            text.contains("[completed] Command already completed with exit code: 0"),
            "{text}"
        );
        assert!(!text.contains("[timeout]"), "{text}");
    }

    /// E-SYS-08 companion: the timeout sentinel gets its own terminal wording.
    #[test]
    fn esys04_timeout_sentinel_wording() {
        assert_eq!(
            describe_exit_code(crate::utils::async_command::TIMEOUT_EXIT_SENTINEL),
            "timed out (killed by the timeout watchdog)"
        );
    }

    fn signal_params(cmd_id: &str, signal: &str) -> Parameters<MonitorParams> {
        Parameters(MonitorParams {
            command_id: cmd_id.to_string(),
            operation: Some("signal".to_string()),
            timeout: None,
            signal: Some(signal.to_string()),
            max_lines: None,
        })
    }

    fn result_text(result: &CallToolResult) -> String {
        result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone()
    }

    /// Spawn a console process tree that stays alive for about a minute:
    /// `cmd /C ping -n 60 127.0.0.1` on Windows, `sh -c "sleep 60"` elsewhere.
    ///
    /// stdout/stderr stay piped so that `wait_with_output` only reaches EOF
    /// once every process holding those pipes — including the grandchild — is
    /// gone.
    fn spawn_long_running_tree() -> tokio::process::Child {
        #[cfg(windows)]
        let mut cmd = {
            let mut cmd = tokio::process::Command::new("cmd");
            cmd.args(["/C", "ping", "-n", "60", "127.0.0.1"]);
            cmd
        };
        #[cfg(unix)]
        let mut cmd = {
            let mut cmd = tokio::process::Command::new("sh");
            cmd.args(["-c", "sleep 60"]);
            cmd
        };
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());
        cmd.kill_on_drop(true);
        cmd.spawn().expect("spawn long-running child")
    }

    /// P2-3 real regression: after `signal`, the process tree must actually be
    /// gone. With the old `taskkill /PID <pid> /T` form (no `/F`) the console
    /// process survived the signal for the whole 60 pings while the tool
    /// reported success.
    async fn assert_signal_terminates_tree(signal: &str, cmd_id: &str, sentinel: i32) {
        let mut child = spawn_long_running_tree();
        let pid = child.id().expect("child is alive, so it has a pid");
        register_command(cmd_id, Some(pid)).await;
        assert!(
            child.try_wait().expect("try_wait").is_none(),
            "the spawned tree must still be running before the signal"
        );

        let result = monitor(signal_params(cmd_id, signal)).await.unwrap();
        assert!(!result.is_error.unwrap_or(false));
        let text = result_text(&result);
        assert!(text.contains(&format!("Sent signal {}", signal)), "{text}");
        assert!(text.contains(&format!("(pid {})", pid)), "{text}");
        assert_eq!(recorded_exit_code(cmd_id).await, Some(sentinel));

        // Process-tree fact, not just a return value: `wait_with_output`
        // finishes only when the child exited *and* the inherited stdout /
        // stderr pipes are closed, so a surviving ping.exe would keep it
        // pending. A 60-ping run takes ~60 s, so finishing within 5 s can only
        // mean the tree was terminated.
        tokio::time::timeout(std::time::Duration::from_secs(5), child.wait_with_output())
            .await
            .unwrap_or_else(|_| panic!("signal {} did not terminate the process tree", signal))
            .expect("wait_with_output");
    }

    #[tokio::test]
    async fn test_monitor_signal_terminate() {
        assert_signal_terminates_tree("terminate", "test-signal-term-1", -15).await;
    }

    #[tokio::test]
    async fn test_monitor_signal_kill() {
        assert_signal_terminates_tree("kill", "test-signal-kill-1", -9).await;
    }

    /// P2-3: a failing signal is an error — the old code answered
    /// "Sent signal …" while the process kept running.
    #[tokio::test]
    async fn test_monitor_signal_failure_returns_error_without_sentinel() {
        let cmd_id = "test-signal-failure-1";
        // A pid that cannot exist, so the signal really fails.
        register_command(cmd_id, Some(999_999_999)).await;

        let err = monitor(signal_params(cmd_id, "terminate"))
            .await
            .expect_err("a failing signal must not be reported as success");
        assert!(err.contains("Failed to signal command"), "{err}");
        assert!(err.contains(cmd_id), "{err}");
        assert_eq!(
            recorded_exit_code(cmd_id).await,
            None,
            "a failed signal must not record a sentinel exit code"
        );
    }

    /// P2-3: a command without a recorded pid cannot be signalled, and the
    /// attempt must not fabricate completion.
    #[tokio::test]
    async fn test_monitor_signal_without_pid_returns_error() {
        let cmd_id = "test-signal-no-pid-1";
        register_command(cmd_id, None).await;

        let err = monitor(signal_params(cmd_id, "terminate"))
            .await
            .expect_err("signalling without a pid must fail");
        assert!(err.contains("no process id recorded"), "{err}");
        assert_eq!(recorded_exit_code(cmd_id).await, None);
    }

    /// P2-3: an unknown signal name is rejected instead of silently defaulting
    /// to terminate.
    #[tokio::test]
    async fn test_monitor_signal_unknown_name_returns_error() {
        let err = monitor(signal_params("test-signal-unknown-1", "sigterm"))
            .await
            .expect_err("an unknown signal name must fail");
        assert!(err.contains("Unknown signal 'sigterm'"), "{err}");
        assert!(err.contains("terminate, kill, or interrupt"), "{err}");
    }

    #[tokio::test]
    async fn test_monitor_signal_not_found() {
        let params = Parameters(MonitorParams {
            command_id: "nonexistent-cmd".to_string(),
            operation: Some("signal".to_string()),
            timeout: None,
            signal: Some("terminate".to_string()),
            max_lines: None,
        });
        let result = monitor(params).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("Command not found"));
    }

    /// 批 7（监控审查 P2-2）：对已终止命令再 signal 必须给出确定性文案且不再
    /// 触碰 taskkill。注册的 pid 不可能存在——若实现改为先发信号，taskkill
    /// 会失败（Err），本用例即会失败。
    #[tokio::test]
    async fn test_monitor_signal_on_completed_command_reports_final_state() {
        let cmd_id = "test-signal-completed-1";
        register_command(cmd_id, Some(999_999_996)).await;
        {
            let mut mgr = GLOBAL_ASYNC_COMMANDS.lock().await;
            assert!(mgr.try_set_exit_code(cmd_id, 0));
        }

        let result = monitor(signal_params(cmd_id, "terminate")).await.unwrap();
        assert!(!result.is_error.unwrap_or(false));
        let text = result_text(&result);
        assert!(text.contains("already completed"), "{text}");
        assert!(text.contains("exit code: 0"), "{text}");
        assert!(text.contains("no signal was sent"), "{text}");
        // The recorded value stays the natural exit code, not the -15 sentinel.
        assert_eq!(recorded_exit_code(cmd_id).await, Some(0));
    }

    #[tokio::test]
    async fn test_monitor_wait_completed() {
        let (tx, _rx) = broadcast::channel(16);
        let cmd_id = "test-wait-completed-1".to_string();
        {
            let mut mgr = GLOBAL_ASYNC_COMMANDS.lock().await;
            mgr.register(cmd_id.clone(), None, tx, None, false).unwrap();
            mgr.try_set_exit_code(&cmd_id, 0);
        }

        let params = Parameters(MonitorParams {
            command_id: cmd_id,
            operation: Some("wait".to_string()),
            timeout: Some(5),
            signal: None,
            max_lines: None,
        });
        let result = monitor(params).await.unwrap();
        assert!(!result.is_error.unwrap_or(false));
    }

    /// P2-1: a duplicate command id must never overwrite a tracked state —
    /// the manager suffixes the id and reports what it stored.
    #[tokio::test]
    async fn test_register_avoids_duplicate_command_ids() {
        let mut mgr = crate::utils::async_command::AsyncCommandManager::new(16);
        let (tx, _rx) = broadcast::channel(16);

        let first = mgr
            .register("cmd_same".to_string(), Some(11), tx.clone(), None, false)
            .expect("first registration");
        let second = mgr
            .register("cmd_same".to_string(), Some(22), tx, None, false)
            .expect("second registration");

        assert_eq!(first, "cmd_same");
        assert_eq!(second, "cmd_same-1");
        assert_eq!(mgr.states.len(), 2, "both commands stay tracked");
        assert_eq!(mgr.get("cmd_same").expect("first state").pid, Some(11));
        assert_eq!(mgr.get("cmd_same-1").expect("second state").pid, Some(22));
    }

    /// B2: wait/stream/signal echo the `description` registered by Bash and
    /// omit the line entirely when the command has none.
    #[tokio::test]
    async fn test_monitor_echoes_description() {
        let described = "test-monitor-described";
        register_described_command(described, "build watcher").await;

        let wait = monitor(Parameters(MonitorParams {
            command_id: described.to_string(),
            operation: Some("wait".to_string()),
            timeout: Some(1),
            signal: None,
            max_lines: None,
        }))
        .await;
        // No exit code yet: the wait times out, but the register call must have
        // succeeded, which is what the stream/signal checks below rely on.
        assert!(wait.is_err(), "wait times out for a running command");

        let stream = monitor(Parameters(MonitorParams {
            command_id: described.to_string(),
            operation: Some("stream".to_string()),
            timeout: Some(1),
            signal: None,
            max_lines: None,
        }))
        .await
        .expect("stream");
        assert!(
            result_text(&stream).starts_with("description: build watcher\n"),
            "got: {}",
            result_text(&stream)
        );

        let signal = monitor(Parameters(MonitorParams {
            command_id: described.to_string(),
            operation: Some("signal".to_string()),
            timeout: None,
            signal: Some("kill".to_string()),
            max_lines: None,
        }))
        .await;
        // No pid was recorded, so signalling fails — after echoing the label.
        assert!(signal.is_err());

        // A command without a description keeps the historical shapes.
        register_command("test-monitor-undescribed", None).await;
        let stream = monitor(Parameters(MonitorParams {
            command_id: "test-monitor-undescribed".to_string(),
            operation: Some("stream".to_string()),
            timeout: Some(1),
            signal: None,
            max_lines: None,
        }))
        .await
        .expect("stream");
        assert!(
            !result_text(&stream).contains("description:"),
            "got: {}",
            result_text(&stream)
        );
    }

    /// Register a command with a canned buffered output history.
    async fn register_with_history(cmd_id: &str, line_prefix: &str, count: usize) {
        let (tx, _rx) = broadcast::channel(16);
        let mut mgr = GLOBAL_ASYNC_COMMANDS.lock().await;
        mgr.register(cmd_id.to_string(), None, tx, None, false)
            .unwrap();
        let state = mgr.states.get_mut(cmd_id).unwrap();
        for i in 0..count {
            state.output_history.push_back(OutputLine {
                stream: StreamType::Stdout,
                line: format!("{} line {}", line_prefix, i + 1),
            });
        }
        mgr.try_set_exit_code(cmd_id, 0);
    }

    /// E1: wait attaches the last buffered lines, capped at 50.
    #[tokio::test]
    async fn test_monitor_wait_output_tail_cap_50() {
        let cmd_id = "test-wait-tail-cap";
        register_with_history(cmd_id, "tail", 60).await;

        let params = Parameters(MonitorParams {
            command_id: cmd_id.to_string(),
            operation: Some("wait".to_string()),
            timeout: Some(5),
            signal: None,
            max_lines: None,
        });
        let result = monitor(params).await.unwrap();
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        assert!(text.starts_with("Command completed with exit code: 0"));
        assert!(text.contains("[output tail, last 50 lines]"));
        let tail_block = text.split("[output tail, last 50 lines]\n").nth(1).unwrap();
        assert_eq!(tail_block.lines().count(), 50);
        assert!(text.contains("[stdout] tail line 60"));
        assert!(!text.contains("tail line 10"));
    }

    /// E1: fewer buffered lines than the cap are all included.
    #[tokio::test]
    async fn test_monitor_wait_output_tail_few_lines() {
        let cmd_id = "test-wait-tail-few";
        register_with_history(cmd_id, "short", 3).await;

        let params = Parameters(MonitorParams {
            command_id: cmd_id.to_string(),
            operation: Some("wait".to_string()),
            timeout: Some(5),
            signal: None,
            max_lines: None,
        });
        let result = monitor(params).await.unwrap();
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        assert!(text.contains("[output tail, last 3 lines]"));
        assert!(text.contains("[stdout] short line 1"));
        assert!(text.contains("[stdout] short line 3"));
    }

    /// E2: sentinel exit codes translate to terminal-state wording; normal
    /// codes keep the historical wording.
    #[test]
    fn test_describe_exit_code_sentinels() {
        assert_eq!(describe_exit_code(-9), "stopped by kill signal");
        assert_eq!(describe_exit_code(-15), "stopped by terminate signal");
        assert_eq!(describe_exit_code(-2), "interrupted");
        assert_eq!(describe_exit_code(7), "exit code: 7");
    }

    /// E2: the wait response carries the translated sentinel wording.
    #[tokio::test]
    async fn test_monitor_wait_sentinel_translation() {
        let cmd_id = "test-wait-sentinel";
        let (tx, _rx) = broadcast::channel(16);
        {
            let mut mgr = GLOBAL_ASYNC_COMMANDS.lock().await;
            mgr.register(cmd_id.to_string(), None, tx, None, false)
                .unwrap();
            mgr.try_set_exit_code(cmd_id, -15);
        }

        let params = Parameters(MonitorParams {
            command_id: cmd_id.to_string(),
            operation: Some("wait".to_string()),
            timeout: Some(5),
            signal: None,
            max_lines: None,
        });
        let result = monitor(params).await.unwrap();
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        assert!(text.starts_with("Command completed with stopped by terminate signal"));
    }

    /// E3: stream replay beyond max_lines announces truncation in the first line.
    #[tokio::test]
    async fn test_monitor_stream_truncation_banner() {
        let cmd_id = "test-stream-trunc";
        let (tx, _rx) = broadcast::channel(16);
        {
            let mut mgr = GLOBAL_ASYNC_COMMANDS.lock().await;
            mgr.register(cmd_id.to_string(), None, tx, None, false)
                .unwrap();
            let state = mgr.states.get_mut(cmd_id).unwrap();
            for i in 0..10 {
                state.output_history.push_back(OutputLine {
                    stream: StreamType::Stderr,
                    line: format!("buffered line {}", i + 1),
                });
            }
        }

        let params = Parameters(MonitorParams {
            command_id: cmd_id.to_string(),
            operation: Some("stream".to_string()),
            timeout: Some(1),
            signal: None,
            max_lines: Some(5),
        });
        let result = monitor(params).await.unwrap();
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let mut lines = text.lines();
        assert_eq!(
            lines.next().unwrap(),
            "[Truncated: showing first 5 of 10 buffered lines \u{2014} raise max_lines for more]"
        );
        assert_eq!(lines.count(), 5);
        assert!(text.contains("[stderr] buffered line 5"));
        assert!(!text.contains("buffered line 6"));
    }
}

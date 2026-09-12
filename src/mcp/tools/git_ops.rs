use super::git_libgit2;
use crate::utils::file_utils::{resolve_path, strip_unc_prefix};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::JsonSchema;
use serde::Deserialize;
use std::path::Path;
use std::process::Stdio;
use std::sync::LazyLock;
use tokio::process::Command;
use tokio::time::{timeout, Duration};

static PATH_REDACT_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    // Two separate patterns to handle Windows and Unix absolute paths.
    // The leading (^|\s) ensures we only match paths that start at the
    // beginning of the string or after whitespace, preventing partial
    // matches inside relative paths like src/main.rs.
    //
    // Windows: drive letter + colon + backslash, then path segments.
    //   Middle segments use [^\\\n]*\\ to allow spaces but stop at backslash.
    //   Final segment uses [^\\\s\n]* to stop at whitespace, preserving
    //   the error message that follows the path.
    // Unix: starts with /, segments separated by /.
    //   Middle segments use [^/\n]+ to allow spaces.
    //   Final segment uses [^/\s\n]+ to stop at whitespace.
    regex::Regex::new(r"(^|\s)([A-Za-z]:\\(?:[^\\\n]*\\)*[^\\\s\n]*|/(?:[^/\n]+/)*[^/\s\n]+)")
        .unwrap()
});

/// Strip URL userinfo (`scheme://user:pass@host/...` → `scheme://[REDACTED]@host/...`)
/// so credentials never reach error text, logs or the MCP response.
/// The pattern is a literal and cannot fail to compile (`unwrap` is infallible here).
static URL_USERINFO_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"([A-Za-z][A-Za-z0-9+.-]*://)[^/@\s]+@").unwrap());

/// Sanitize Git error text: redact absolute paths (Windows and Unix) plus URL
/// userinfo, while preserving the core error message (e.g. "file not found",
/// "merge conflict"). Relative paths are intentionally left untouched.
pub(crate) fn sanitize_git_error(text: &str) -> String {
    let without_userinfo = URL_USERINFO_RE.replace_all(text, "${1}[REDACTED]@");
    PATH_REDACT_RE
        .replace_all(&without_userinfo, |caps: &regex::Captures| {
            format!("{}[REDACTED]", &caps[1])
        })
        .into_owned()
}

/// Redact URL userinfo only (`scheme://user:pass@host` → `scheme://[REDACTED]@host`).
///
/// Used for values that are normally displayed verbatim — remote labels, remote
/// URLs and clone sources: a local path (or a plain remote name) must stay
/// readable, while credentials embedded in a URL never reach output, errors or
/// commit messages. Idempotent (an already-redacted userinfo matches again and
/// is replaced by the same text).
pub(crate) fn redact_url_userinfo(text: &str) -> String {
    URL_USERINFO_RE
        .replace_all(text, "${1}[REDACTED]@")
        .into_owned()
}

const MAX_OUTPUT_SIZE: usize = 100 * 1024; // 100KB output limit

/// Truncate tool output to [`MAX_OUTPUT_SIZE`] characters with an explicit marker.
fn truncate_output(text: &str) -> String {
    if text.len() > MAX_OUTPUT_SIZE {
        let trunc_point = text
            .char_indices()
            .nth(MAX_OUTPUT_SIZE)
            .map(|(i, _)| i)
            .unwrap_or(text.len());
        format!(
            "{}\n\n[... Output truncated, total size {} characters, limit {} characters ...]",
            &text[..trunc_point],
            text.chars().count(),
            MAX_OUTPUT_SIZE
        )
    } else {
        text.to_string()
    }
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct GitOpsParams {
    /// Git repository path (default: the server's working directory)
    #[schemars(description = "Git repository path (default: the server's working directory)")]
    pub repo_path: Option<String>,
    /// Git action: status, diff, log, show, branch, tag, blame (read)
    /// or init, add, commit, config, checkout, merge, reset, stash (write;
    /// requires the git_allow_write gate)
    #[schemars(
        description = "Git action: status, diff, log, show, branch, tag, blame (read) or init, add, commit, config, checkout, merge, reset, stash (write; requires the git_allow_write gate)"
    )]
    pub action: String,
    /// Additional options for the git command (e.g. ["--oneline", "-n", "10"])
    #[schemars(description = "Additional options for the git command")]
    pub options: Option<Vec<String>>,
    /// Limit git operations to a specific file path
    #[schemars(description = "Limit git operations to a specific file path")]
    pub path: Option<String>,
    /// Maximum number of commits for log action
    #[schemars(description = "Maximum number of commits for log action")]
    pub max_count: Option<usize>,
    /// Engine for read actions: auto (default; system git when installed, otherwise the built-in libgit2 engine), libgit2, or system
    #[schemars(
        description = "Engine for read actions: auto (default), libgit2, or system. Writes and network actions always use the built-in libgit2 engine."
    )]
    pub engine: Option<String>,
    /// Revision for diff, log, show, and blame (default: HEAD)
    #[schemars(description = "Revision for diff, log, show, and blame (default: HEAD)")]
    pub rev: Option<String>,
    /// Output format: status default|porcelain; log oneline|medium
    #[schemars(description = "Output format: status default|porcelain; log oneline|medium")]
    pub format: Option<String>,
    /// Show a diffstat summary instead of the full patch (diff, show)
    #[schemars(description = "Show a diffstat summary instead of the full patch (diff, show)")]
    pub stat: Option<bool>,
    /// Diff the staged changes against HEAD (diff)
    #[schemars(description = "Diff the staged changes against HEAD (diff)")]
    pub cached: Option<bool>,
    /// Context lines for diff (default: 3, max: 20)
    #[schemars(description = "Context lines for diff (default: 3, max: 20)")]
    pub context_lines: Option<usize>,
    /// Maximum characters returned by diff and show
    #[schemars(description = "Maximum characters returned by diff and show")]
    pub max_chars: Option<usize>,
    /// Include remote-tracking branches in the branch list (branch, default: true);
    /// stage every change (add); stage tracked changes before committing (commit)
    #[schemars(
        description = "branch list: include remote-tracking branches (default: true); add: stage all changes; commit: stage tracked changes first"
    )]
    pub all: Option<bool>,
    /// File path for blame (required)
    #[schemars(description = "File path for blame (required)")]
    pub file_path: Option<String>,
    /// First line for blame (1-based)
    #[schemars(description = "First line for blame (1-based)")]
    pub start_line: Option<usize>,
    /// Last line for blame (1-based)
    #[schemars(description = "Last line for blame (1-based)")]
    pub end_line: Option<usize>,
    /// Branch or tag name (branch create/delete, tag create/delete)
    #[schemars(description = "Branch or tag name (branch create/delete, tag create/delete)")]
    pub name: Option<String>,
    /// Create the branch (branch; omit for the read-only list)
    #[schemars(description = "Create the branch (branch; omit for the read-only list)")]
    pub create: Option<bool>,
    /// Delete a branch or tag (branch, tag)
    #[schemars(description = "Delete a branch or tag (branch, tag)")]
    pub delete: Option<bool>,
    /// Force a branch move or tag replace (branch, tag)
    #[schemars(description = "Force a branch move or tag replace (branch, tag)")]
    pub force: Option<bool>,
    /// Start point revision for branch creation (default: HEAD)
    #[schemars(description = "Start point revision for branch creation (default: HEAD)")]
    pub start_point: Option<String>,
    /// Initial branch name for init (default: the engine's default branch)
    #[schemars(
        description = "Initial branch name for init (default: the engine's default branch)"
    )]
    pub initial_branch: Option<String>,
    /// Paths to stage, repository-relative or absolute inside the repository (add)
    #[schemars(
        description = "Paths to stage, repository-relative or absolute inside the repository (add)"
    )]
    pub paths: Option<Vec<String>>,
    /// Commit message (commit) or tag message (annotated tag when present)
    #[schemars(
        description = "Commit message (commit) or tag message (annotated tag when present)"
    )]
    pub message: Option<String>,
    /// Author and committer name override (commit, annotated tag)
    #[schemars(description = "Author and committer name override (commit, annotated tag)")]
    pub author_name: Option<String>,
    /// Author and committer email override (commit, annotated tag)
    #[schemars(description = "Author and committer email override (commit, annotated tag)")]
    pub author_email: Option<String>,
    /// Sub-action: config get (default) or set
    #[schemars(description = "Sub-action: config get (default) or set")]
    pub sub_action: Option<String>,
    /// Config key (config; writable keys: user.name, user.email)
    #[schemars(description = "Config key (config; writable keys: user.name, user.email)")]
    pub key: Option<String>,
    /// Config value (config)
    #[schemars(description = "Config value (config)")]
    pub value: Option<String>,
    /// Checkout target: branch name or revision (checkout)
    #[schemars(description = "Checkout target: branch name or revision (checkout)")]
    pub target: Option<String>,
    /// Reset mode: soft | mixed (default) | hard (reset)
    #[schemars(description = "Reset mode: soft | mixed (default) | hard (reset)")]
    pub mode: Option<String>,
    /// Reinstate the index when applying a stash (stash pop/apply)
    #[schemars(description = "Reinstate the index when applying a stash (stash pop/apply)")]
    pub index: Option<bool>,
    /// Always create a merge commit even when a fast-forward is possible (merge)
    #[schemars(
        description = "Always create a merge commit even when a fast-forward is possible (merge)"
    )]
    pub no_ff: Option<bool>,
    /// Deprecated alias for merge sub_action="abort"
    #[schemars(description = "Deprecated alias for merge sub_action=\"abort\"")]
    pub abort: Option<bool>,
    /// Clone source URL (https:// or a local path; clone sources may be any local path)
    #[schemars(description = "Clone source URL (https:// or a local path)")]
    pub url: Option<String>,
    /// Clone destination directory (must be inside the working directory)
    #[schemars(description = "Clone destination directory (must be inside the working directory)")]
    pub dest: Option<String>,
    /// Remote name (default: origin) or a remote URL/local path (fetch/pull/push)
    #[schemars(
        description = "Remote name (default: origin) or a remote URL/local path (fetch/pull/push/remote)"
    )]
    pub remote: Option<String>,
    /// Branch name (clone --branch; pull remote branch)
    #[schemars(description = "Branch name (clone --branch; pull remote branch)")]
    pub branch: Option<String>,
    /// Explicit push refspecs, e.g. ["refs/heads/main:refs/heads/main"]
    #[schemars(description = "Explicit push refspecs, e.g. [\"refs/heads/main:refs/heads/main\"]")]
    pub refspecs: Option<Vec<String>>,
    /// Only allow fast-forward on pull
    #[schemars(description = "Only allow fast-forward on pull")]
    pub ff_only: Option<bool>,
    /// Credentials for https remotes (never echoed back)
    #[schemars(description = "Credentials for https remotes (never echoed back)")]
    pub auth: Option<GitAuth>,
    /// Operation timeout in seconds (default: 30 read / 60 write; max: 3600)
    #[schemars(
        description = "Operation timeout in seconds (default: 30 read / 60 write / 300 network; max: 3600)"
    )]
    pub timeout_secs: Option<u64>,
}

/// Credentials for network actions. The password (token/PAT) is never echoed
/// back in results, errors or logs.
#[derive(Clone, Deserialize, JsonSchema)]
pub struct GitAuth {
    /// Username for the remote (use "git" for token-only https endpoints)
    #[schemars(
        description = "Username for the remote (use \"git\" for token-only https endpoints)"
    )]
    pub username: String,
    /// Password or personal access token
    #[schemars(description = "Password or personal access token")]
    pub password: String,
}

/// Hand-written so a stray `{:?}` can never print the password.
impl std::fmt::Debug for GitAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitAuth")
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

/// Engine selection for a Git action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GitEngine {
    Auto,
    Libgit2,
    System,
}

fn parse_engine(raw: Option<&str>) -> Result<GitEngine, String> {
    match raw.map(|s| s.trim().to_ascii_lowercase()) {
        None => Ok(GitEngine::Auto),
        Some(s) if s.is_empty() || s == "auto" => Ok(GitEngine::Auto),
        Some(s) if s == "libgit2" => Ok(GitEngine::Libgit2),
        Some(s) if s == "system" => Ok(GitEngine::System),
        Some(other) => Err(format!(
            "Invalid engine '{}'. Use auto, libgit2, or system.",
            other
        )),
    }
}

/// Read-only actions exposed by the `Git` tool (all served by the built-in engine).
const READ_ACTIONS: &[&str] = &[
    "status", "diff", "log", "show", "branch", "tag", "blame", "remote",
];

/// Opt-in gates for the Git tool's write/network actions (D2: disabled by
/// default; the handler resolves them from the server config).
#[derive(Debug, Clone, Default)]
pub struct GitGates {
    pub allow_write: bool,
    pub allow_network: bool,
    /// `git_allowed_hosts`: when set, https remotes must match this list (D6).
    pub allowed_hosts: Option<Vec<String>>,
}

/// Action class driving engine choice, path restrictions and the opt-in gates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GitActionClass {
    Read,
    Write,
    Network,
}

/// Classify a Git action.
///
/// `branch` and `tag` switch between their read-only list form and their write
/// form based on the parameters that only make sense for modifications.
pub(crate) fn classify_git_action(
    action: &str,
    params: &GitOpsParams,
) -> Result<GitActionClass, String> {
    match action {
        "status" | "diff" | "log" | "show" | "blame" => Ok(GitActionClass::Read),
        "branch" => {
            if params.create.unwrap_or(false) || params.delete.unwrap_or(false) {
                Ok(GitActionClass::Write)
            } else {
                Ok(GitActionClass::Read)
            }
        }
        "tag" => {
            if params.delete.unwrap_or(false) || params.name.is_some() {
                Ok(GitActionClass::Write)
            } else {
                Ok(GitActionClass::Read)
            }
        }
        "remote" => {
            if params.sub_action.as_deref() == Some("add") || params.url.is_some() {
                Ok(GitActionClass::Network)
            } else {
                Ok(GitActionClass::Read)
            }
        }
        "init" | "add" | "commit" | "config" | "checkout" | "merge" | "reset" | "stash" => {
            Ok(GitActionClass::Write)
        }
        "clone" | "fetch" | "pull" | "push" => Ok(GitActionClass::Network),
        other => Err(format!(
            "Invalid git action '{}'. Use status, diff, log, show, branch, tag, blame, init, add, commit, config, checkout, merge, reset, stash, remote, clone, fetch, pull, or push.",
            other
        )),
    }
}

/// Default and maximum operation timeouts per action class. The libgit2 call
/// runs on the blocking pool with no cancellation point: when the timeout
/// fires the caller returns, but the underlying operation may still finish.
fn action_timeout_secs(class: GitActionClass, params: &GitOpsParams) -> u64 {
    let default = match class {
        GitActionClass::Read => 30,
        GitActionClass::Write => 60,
        GitActionClass::Network => 300,
    };
    params.timeout_secs.unwrap_or(default).clamp(1, 3600)
}

/// Error for a write action while the `git_allow_write` gate is off.
fn write_disabled_error(action: &str) -> String {
    format!(
        "Git write action '{}' is disabled. Enable Git writes with --git-allow-write, \
         the MCP_GIT_ALLOW_WRITE environment variable, or \"git_allow_write\": true in config.json. \
         Read actions are unaffected.",
        action
    )
}

/// Error for a network action while the `git_allow_network` gate is off.
fn network_disabled_error(action: &str) -> String {
    format!(
        "Git network action '{}' is disabled. Enable Git network access with --git-allow-network, \
         the MCP_GIT_ALLOW_NETWORK environment variable, or \"git_allow_network\": true in config.json. \
         Read actions are unaffected.",
        action
    )
}

/// Tracks blocking Git calls that outlived their timeout and are still running
/// (they may still hold the repository lock). The count is decremented when the
/// task finally finishes.
static STUCK_GIT_TASKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Maximum number of stuck write/network tasks before new ones are refused.
const MAX_STUCK_GIT_TASKS: usize = 3;

/// Minimal stuck-task guard for write/network actions: wait up to 10s for a
/// stuck task to finish, then refuse the new call.
async fn git_capacity_gate() -> Result<(), String> {
    use std::sync::atomic::Ordering;
    if STUCK_GIT_TASKS.load(Ordering::SeqCst) >= MAX_STUCK_GIT_TASKS {
        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if STUCK_GIT_TASKS.load(Ordering::SeqCst) < MAX_STUCK_GIT_TASKS {
                return Ok(());
            }
        }
        let stuck = STUCK_GIT_TASKS.load(Ordering::SeqCst);
        return Err(format!(
            "Too many stuck Git operations ({} >= {}). A previous write or network call is still running after its timeout (it may hold the repository lock); retry later.",
            stuck, MAX_STUCK_GIT_TASKS
        ));
    }
    Ok(())
}

/// Resolve the network action's target (repository/remote config only, no
/// network I/O) so the egress preflight can run before the blocking call.
async fn resolve_network_target(
    action: &str,
    params: &GitOpsParams,
    working_dir: &Path,
) -> Result<git_libgit2::net::RemoteTarget, String> {
    let action = action.to_string();
    let params = params.clone();
    let working_dir = working_dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        git_libgit2::net::resolve_remote_target(&action, &params, &working_dir)
    })
    .await
    .map_err(|e| format!("Git task failed: {}", e))?
}

/// Subset of the read actions the system (git CLI) subprocess path implements.
/// Actions outside this subset are always served by the built-in libgit2 engine,
/// so `engine=auto` never regresses them on machines that do have a system git.
const SYSTEM_ENGINE_ACTIONS: &[&str] = &["status", "diff", "log", "branch", "show"];

/// Engine that will actually serve the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EngineChoice {
    Libgit2,
    System,
}

/// Pick the engine for a read action.
///
/// `libgit2` and `system` are explicit choices (except that a system request for
/// an action the subprocess path does not implement fails with a pointer to the
/// built-in engine instead of a misleading "invalid action" error); `auto`
/// prefers system git when it is installed *and* can serve the action.
fn choose_engine(
    engine: GitEngine,
    action: &str,
    system_git_available: bool,
) -> Result<EngineChoice, String> {
    let system_capable = SYSTEM_ENGINE_ACTIONS.contains(&action);
    match engine {
        GitEngine::Libgit2 => Ok(EngineChoice::Libgit2),
        GitEngine::System => {
            if system_capable {
                Ok(EngineChoice::System)
            } else if READ_ACTIONS.contains(&action) {
                Err(format!(
                    "Action '{}' is not supported by the system engine. Use engine=\"libgit2\" or engine=\"auto\" to run it with the built-in engine.",
                    action
                ))
            } else {
                // Unknown action: keep the legacy system path so the existing
                // "Invalid git action" error (with its action list) is returned.
                Ok(EngineChoice::System)
            }
        }
        GitEngine::Auto => {
            if system_git_available && system_capable {
                Ok(EngineChoice::System)
            } else {
                Ok(EngineChoice::Libgit2)
            }
        }
    }
}

/// Process-cached probe for a system `git` binary; failures are silent so the
/// caller can fall back to the built-in engine.
fn system_git_available() -> bool {
    static AVAILABLE: LazyLock<bool> = LazyLock::new(|| {
        std::process::Command::new("git")
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    });
    *AVAILABLE
}

/// Run an action through the built-in libgit2 engine.
///
/// git2 is a blocking library: the call runs on the blocking pool under an
/// action timeout so the async runtime is never blocked. The timeout only
/// unblocks the caller — the blocking task may still be finishing and can hold
/// the repository lock (see the plan's timeout semantics).
async fn run_libgit2_action(
    action: &str,
    params: &GitOpsParams,
    working_dir: &Path,
    timeout_secs: u64,
) -> Result<CallToolResult, String> {
    let text = run_libgit2_with_timeout(
        action.to_string(),
        params.clone(),
        working_dir.to_path_buf(),
        timeout_secs,
        false,
    )
    .await?;
    Ok(CallToolResult::success(vec![
        rmcp::model::ContentBlock::text(truncate_output(&text)),
    ]))
}

/// Write/network variant: a task that outlives its timeout stays counted as
/// stuck until it finishes, so a growing pile of leaked blocking calls makes
/// later write/network calls fail fast instead of piling up further.
async fn run_libgit2_tracked(
    action: String,
    params: GitOpsParams,
    working_dir: std::path::PathBuf,
    timeout_secs: u64,
) -> Result<String, String> {
    run_libgit2_with_timeout(action, params, working_dir, timeout_secs, true).await
}

async fn run_libgit2_with_timeout(
    action: String,
    params: GitOpsParams,
    working_dir: std::path::PathBuf,
    timeout_secs: u64,
    track_stuck: bool,
) -> Result<String, String> {
    use std::sync::atomic::Ordering;
    let mut handle =
        tokio::task::spawn_blocking(move || git_libgit2::execute(&action, &params, &working_dir));
    match timeout(Duration::from_secs(timeout_secs), &mut handle).await {
        Ok(joined) => match joined {
            Ok(text) => text,
            Err(e) => Err(format!("Git task failed: {}", e)),
        },
        Err(_) => {
            if track_stuck {
                STUCK_GIT_TASKS.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    // 阻塞任务真正结束时把计数减回（无论成败）。
                    let _ = handle.await;
                    STUCK_GIT_TASKS.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(format!(
                "Git operation timed out after {} seconds; the underlying operation may still be finishing (it can hold the repository lock).",
                timeout_secs
            ))
        }
    }
}

/// Strict allow-list of safe git options per action.
fn is_allowed_git_option(action: &str, opt: &str) -> bool {
    if !opt.starts_with('-') {
        return false;
    }
    let before_eq = opt.split('=').next().unwrap_or(opt);
    match action {
        "status" => matches!(
            before_eq,
            "--short"
                | "--branch"
                | "--porcelain"
                | "-u"
                | "--untracked-files"
                | "--ignored"
                | "--renames"
                | "--no-renames"
        ),
        "diff" => matches!(
            before_eq,
            "--stat"
                | "--numstat"
                | "--shortstat"
                | "--dirstat"
                | "--summary"
                | "--name-only"
                | "--name-status"
                | "--color"
                | "--no-color"
                | "-p"
                | "-u"
                | "--patch"
                | "--raw"
                | "--minimal"
                | "--patience"
                | "--histogram"
                | "--diff-filter"
                | "--find-renames"
                | "--find-copies"
        ),
        "log" => matches!(
            before_eq,
            "--oneline"
                | "--stat"
                | "--shortstat"
                | "--numstat"
                | "--name-only"
                | "--name-status"
                | "--format"
                | "--pretty"
                | "-n"
                | "--max-count"
                | "--skip"
                | "--reverse"
                | "--no-walk"
                | "--graph"
                | "--decorate"
                | "--all"
                | "--branches"
                | "--tags"
                | "--remotes"
                | "--author"
                | "--committer"
                | "--grep"
                | "--since"
                | "--after"
                | "--until"
                | "--before"
                | "--merges"
                | "--no-merges"
                | "--first-parent"
        ),
        "branch" => matches!(
            before_eq,
            "-a" | "--all"
                | "-r"
                | "--remotes"
                | "-l"
                | "--list"
                | "-v"
                | "--verbose"
                | "--merged"
                | "--no-merged"
                | "--contains"
                | "--no-contains"
        ),
        "show" => matches!(
            before_eq,
            "--stat"
                | "--shortstat"
                | "--numstat"
                | "--name-only"
                | "--name-status"
                | "--format"
                | "--pretty"
                | "--patch"
                | "--no-patch"
                | "-p"
                | "-s"
                | "--quiet"
        ),
        _ => false,
    }
}

pub async fn git_ops(
    params: Parameters<GitOpsParams>,
    working_dir: &Path,
    gates: GitGates,
) -> Result<CallToolResult, String> {
    let params = params.0;
    let repo_path = params.repo_path.as_deref().unwrap_or(".");
    let repo_path_buf = Path::new(repo_path);
    let action = params.action.to_lowercase();

    let engine = parse_engine(params.engine.as_deref())?;
    let class = classify_git_action(&action, &params)?;

    // Write actions are opt-in (D2) and always run on the built-in engine:
    // there is exactly one implementation, so no write path escapes the
    // working-directory restriction enforced inside the libgit2 engine.
    if class == GitActionClass::Write {
        if !gates.allow_write {
            return Err(write_disabled_error(&action));
        }
        if engine == GitEngine::System {
            return Err(format!(
                "The system engine cannot run write action '{}' in this version. Use engine=\"libgit2\" or engine=\"auto\".",
                action
            ));
        }
        git_capacity_gate().await?;
        let timeout_secs = action_timeout_secs(class, &params);
        let text = run_libgit2_tracked(
            action.clone(),
            params.clone(),
            working_dir.to_path_buf(),
            timeout_secs,
        )
        .await?;
        return Ok(CallToolResult::success(vec![
            rmcp::model::ContentBlock::text(truncate_output(&text)),
        ]));
    }

    // Network actions are opt-in as well (D2) and additionally go through the
    // egress preflight: scheme check → https SSRF validation → git_allowed_hosts
    // (D6), all before the blocking libgit2 call starts.
    if class == GitActionClass::Network {
        if !gates.allow_network {
            return Err(network_disabled_error(&action));
        }
        if engine == GitEngine::System {
            return Err(format!(
                "The system engine cannot run network action '{}' in this version. Use engine=\"libgit2\" or engine=\"auto\".",
                action
            ));
        }
        git_capacity_gate().await?;
        let target = resolve_network_target(&action, &params, working_dir).await?;
        git_libgit2::net::validate_remote_target(
            &action,
            &target,
            &params,
            working_dir,
            gates.allowed_hosts.as_deref(),
        )
        .await?;
        let timeout_secs = action_timeout_secs(class, &params);
        let text = run_libgit2_tracked(
            action.clone(),
            params.clone(),
            working_dir.to_path_buf(),
            timeout_secs,
        )
        .await?;
        return Ok(CallToolResult::success(vec![
            rmcp::model::ContentBlock::text(truncate_output(&text)),
        ]));
    }

    // Read actions default to system git when it is installed *and* implements
    // the action (zero behaviour change on development machines for the
    // pre-existing action set); everything else is served by the built-in
    // libgit2 engine, so the tool also works on machines without git and the
    // newer read actions (tag/blame) never hit the CLI-only subprocess path.
    match choose_engine(engine, &action, system_git_available())? {
        EngineChoice::Libgit2 => {
            return run_libgit2_action(
                &action,
                &params,
                working_dir,
                action_timeout_secs(class, &params),
            )
            .await
        }
        EngineChoice::System => {}
    }

    // Resolve repo path without working directory restriction (read-only git operations)
    let canonical_repo = resolve_path(repo_path_buf, working_dir)?;

    if !canonical_repo.exists() {
        return Err(format!("Repository path '{}' does not exist", repo_path));
    }

    // Build git command
    let mut cmd = Command::new("git");
    cmd.arg("--no-pager");
    cmd.current_dir(&canonical_repo);
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    // Disable global and system git config to prevent hook execution and
    // untrusted configuration in attacker-controlled repositories.
    let null_device = if cfg!(windows) { "nul" } else { "/dev/null" };
    cmd.env("GIT_CONFIG_GLOBAL", null_device);
    cmd.env("GIT_CONFIG_SYSTEM", null_device);

    match action.as_str() {
        "status" => {
            cmd.arg("status");
        }
        "diff" => {
            cmd.arg("diff").arg("--no-ext-diff");
        }
        "log" => {
            cmd.arg("log");
            let max_count = params.max_count.map(|m| m.min(1000)).unwrap_or(50);
            cmd.arg("-n").arg(max_count.to_string());
        }
        "branch" => {
            cmd.arg("branch").arg("-a");
        }
        "show" => {
            cmd.arg("show");
        }
        _ => {
            return Err(format!(
                "Invalid git action '{}'. Use status, diff, log, branch, or show.",
                params.action
            ));
        }
    }

    // Add user options (with strict allow-list filtering)
    if let Some(options) = params.options {
        for opt in options {
            if !is_allowed_git_option(&action, &opt) {
                return Err(format!(
                    "Git option '{}' is not allowed for action '{}'.",
                    opt, params.action
                ));
            }
            cmd.arg(&opt);
        }
    }

    // Append path filter for commands that support it
    if let Some(ref path) = params.path {
        if matches!(action.as_str(), "log" | "diff" | "show") {
            let resolved_path = resolve_path(Path::new(path), &canonical_repo)?;
            if !resolved_path.starts_with(&canonical_repo) {
                return Err(format!(
                    "Access denied: path '{}' is outside the repository '{}'",
                    path,
                    canonical_repo.display()
                ));
            }
            let relative = resolved_path
                .strip_prefix(&canonical_repo)
                .map(|p| {
                    if p.as_os_str().is_empty() {
                        Path::new(".")
                    } else {
                        p
                    }
                })
                .unwrap_or(Path::new(path));
            cmd.arg("--").arg(relative);
        }
    }

    // Set GIT_WORK_TREE to restrict git to the repo directory
    let repo_str = strip_unc_prefix(&canonical_repo.to_string_lossy());
    cmd.env("GIT_WORK_TREE", &repo_str);
    // Do not set GIT_DIR — let git auto-detect the .git directory.
    // This preserves compatibility with git worktrees, submodules, and bare repos.

    let output = timeout(Duration::from_secs(30), cmd.output())
        .await
        .map_err(|_| "Git command timed out after 30 seconds".to_string())?
        .map_err(|e| {
            format!(
                "Failed to execute git command: {}. Make sure git is installed.",
                e
            )
        })?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    if !output.status.success() {
        let mut err_msg = format!(
            "Git command failed with exit code: {:?}",
            output.status.code()
        );
        if !stderr.is_empty() {
            let sanitized = sanitize_git_error(&stderr);
            err_msg.push_str(&format!("\n{}", sanitized));
        }
        if !stdout.is_empty() {
            err_msg.push_str(&format!(
                "\n[stdout]\n{}",
                &stdout[..stdout.len().min(2000)]
            ));
        }
        return Err(err_msg);
    }

    let mut response = String::new();
    if !stdout.is_empty() {
        response.push_str(&truncate_output(&stdout));
    }
    if !stderr.is_empty() {
        if !response.is_empty() {
            response.push('\n');
        }
        response.push_str("[stderr]\n");
        response.push_str(&sanitize_git_error(&stderr));
    }

    Ok(CallToolResult::success(vec![
        rmcp::model::ContentBlock::text(response),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as StdCommand;
    use tempfile::TempDir;

    fn init_git_repo(path: &std::path::Path) {
        StdCommand::new("git")
            .arg("init")
            .current_dir(path)
            .output()
            .expect("git init failed");
        StdCommand::new("git")
            .args(["config", "user.email", "test@test.com"])
            .current_dir(path)
            .output()
            .expect("git config failed");
        StdCommand::new("git")
            .args(["config", "user.name", "Test User"])
            .current_dir(path)
            .output()
            .expect("git config failed");
    }

    #[tokio::test]
    async fn test_git_status() {
        let temp_dir = TempDir::new().unwrap();
        init_git_repo(temp_dir.path());

        let params = GitOpsParams {
            repo_path: Some(temp_dir.path().to_string_lossy().to_string()),
            action: "status".to_string(),
            options: None,
            path: None,
            max_count: None,
            ..Default::default()
        };

        let result = git_ops(Parameters(params), temp_dir.path(), GitGates::default()).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_git_branch() {
        let temp_dir = TempDir::new().unwrap();
        init_git_repo(temp_dir.path());

        let params = GitOpsParams {
            repo_path: Some(temp_dir.path().to_string_lossy().to_string()),
            action: "branch".to_string(),
            options: None,
            path: None,
            max_count: None,
            ..Default::default()
        };

        let result = git_ops(Parameters(params), temp_dir.path(), GitGates::default()).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_git_invalid_action() {
        let temp_dir = TempDir::new().unwrap();

        let params = GitOpsParams {
            repo_path: Some(temp_dir.path().to_string_lossy().to_string()),
            action: "invalid".to_string(),
            options: None,
            path: None,
            max_count: None,
            ..Default::default()
        };

        let result = git_ops(Parameters(params), temp_dir.path(), GitGates::default()).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_git_disallowed_option() {
        let temp_dir = TempDir::new().unwrap();
        init_git_repo(temp_dir.path());

        let params = GitOpsParams {
            repo_path: Some(temp_dir.path().to_string_lossy().to_string()),
            action: "status".to_string(),
            options: Some(vec!["--output=/etc/passwd".to_string()]),
            path: None,
            max_count: None,
            ..Default::default()
        };

        let result = git_ops(Parameters(params), temp_dir.path(), GitGates::default()).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("not allowed"));
    }

    #[test]
    fn test_sanitize_git_error_windows_with_spaces() {
        let input = r"fatal: C:\Users\Test User\project\file.rs: file not found";
        let out = sanitize_git_error(input);
        // Trailing colon attached to the path is consumed as part of the match.
        assert_eq!(out, "fatal: [REDACTED] file not found");
    }

    #[test]
    fn test_sanitize_git_error_unix_with_spaces() {
        let input = "fatal: /home/test user/project/file.rs: file not found";
        let out = sanitize_git_error(input);
        assert_eq!(out, "fatal: [REDACTED] file not found");
    }

    #[test]
    fn test_sanitize_git_error_no_cross_line_match() {
        let input = "fatal: /home/user/project\nother line C:\\Windows\\System32";
        let out = sanitize_git_error(input);
        // Each path on its own line should be redacted; no single match spanning the newline.
        assert_eq!(out, "fatal: [REDACTED]\nother line [REDACTED]");
    }

    #[test]
    fn test_sanitize_git_error_relative_path_preserved() {
        let input = "error: src/main.rs: unmerged";
        let out = sanitize_git_error(input);
        // Relative paths must NOT be redacted.
        assert_eq!(out, "error: src/main.rs: unmerged");
    }

    #[test]
    fn test_sanitize_git_error_multiple_paths() {
        let input = r"diff /home/a/file.txt C:\Users\b\file.txt";
        let out = sanitize_git_error(input);
        assert_eq!(out, "diff [REDACTED] [REDACTED]");
    }

    #[tokio::test]
    async fn test_git_path_empty_after_strip_prefix() {
        let temp_dir = TempDir::new().unwrap();
        init_git_repo(temp_dir.path());

        // Create a commit so git log has something to show
        std::fs::write(temp_dir.path().join("test.txt"), "hello").unwrap();
        StdCommand::new("git")
            .args(["add", "."])
            .current_dir(temp_dir.path())
            .output()
            .expect("git add failed");
        StdCommand::new("git")
            .args(["commit", "-m", "init", "--no-verify"])
            .current_dir(temp_dir.path())
            .output()
            .expect("git commit failed");

        // Use the absolute repo path as the path filter so that strip_prefix
        // succeeds but returns an empty path. This verifies the empty-path
        // handling (mapped to ".") rather than the resolve_path behaviour for ".".
        let repo_path_str = temp_dir.path().to_string_lossy().to_string();
        let params = GitOpsParams {
            repo_path: Some(repo_path_str.clone()),
            action: "log".to_string(),
            path: Some(repo_path_str),
            max_count: Some(1),
            ..Default::default()
        };

        let result = git_ops(Parameters(params), temp_dir.path(), GitGates::default()).await;
        if let Err(ref e) = result {
            eprintln!("git_ops error: {}", e);
        }
        assert!(
            result.is_ok(),
            "Empty path after strip_prefix should be handled as current directory"
        );
    }

    #[test]
    fn test_parse_engine_variants() {
        assert_eq!(parse_engine(None).unwrap(), GitEngine::Auto);
        assert_eq!(parse_engine(Some("")).unwrap(), GitEngine::Auto);
        assert_eq!(parse_engine(Some("AUTO")).unwrap(), GitEngine::Auto);
        assert_eq!(parse_engine(Some("libgit2")).unwrap(), GitEngine::Libgit2);
        assert_eq!(parse_engine(Some("System")).unwrap(), GitEngine::System);
        let err = parse_engine(Some("bogus")).unwrap_err();
        assert!(err.contains("Invalid engine"), "{}", err);
    }

    #[test]
    fn test_sanitize_git_error_strips_url_userinfo() {
        let input =
            "fatal: unable to access 'https://user:secret-token@example.com/repo.git/': 403";
        let out = sanitize_git_error(input);
        assert!(!out.contains("secret-token"), "{}", out);
        assert!(
            out.contains("https://[REDACTED]@example.com/repo.git/"),
            "{}",
            out
        );
    }

    #[test]
    fn test_sanitize_git_error_keeps_plain_urls() {
        let input = "fatal: repository 'https://example.com/repo.git/' not found";
        let out = sanitize_git_error(input);
        assert_eq!(out, input);
    }

    /// P1-1 regression (pure decision logic): `engine=auto` must not send the
    /// newer read actions (tag/blame) to the CLI-only subprocess path when a
    /// system git is installed, and an explicit `engine=system` request for
    /// them must explain the engine gap instead of reporting a bogus action.
    #[test]
    fn test_choose_engine_read_action_matrix() {
        // auto + system git installed: the CLI subset stays on system git...
        for action in ["status", "diff", "log", "branch", "show"] {
            assert_eq!(
                choose_engine(GitEngine::Auto, action, true).unwrap(),
                EngineChoice::System,
                "action {}",
                action
            );
        }
        // ...while tag/blame are forced onto the built-in engine.
        for action in ["tag", "blame"] {
            assert_eq!(
                choose_engine(GitEngine::Auto, action, true).unwrap(),
                EngineChoice::Libgit2,
                "action {}",
                action
            );
            // No git binary at all: everything falls back to the built-in engine.
            assert_eq!(
                choose_engine(GitEngine::Auto, action, false).unwrap(),
                EngineChoice::Libgit2,
                "action {}",
                action
            );
        }
        assert_eq!(
            choose_engine(GitEngine::Auto, "status", false).unwrap(),
            EngineChoice::Libgit2
        );

        // Explicit choices.
        assert_eq!(
            choose_engine(GitEngine::Libgit2, "status", true).unwrap(),
            EngineChoice::Libgit2
        );
        assert_eq!(
            choose_engine(GitEngine::System, "status", true).unwrap(),
            EngineChoice::System
        );
        let err = choose_engine(GitEngine::System, "tag", true).unwrap_err();
        assert!(
            err.contains("not supported by the system engine"),
            "{}",
            err
        );
        assert!(err.contains("libgit2"), "{}", err);

        // Unknown actions under `auto` go to the built-in engine, whose error
        // lists the full read-action set (the system path's list is a subset and
        // would also degrade to "git is not installed" on git-less machines).
        assert_eq!(
            choose_engine(GitEngine::Auto, "bogus", true).unwrap(),
            EngineChoice::Libgit2
        );
        // An explicit `engine=system` keeps the legacy subprocess path, so the
        // pre-existing "Invalid git action" error is preserved there.
        assert_eq!(
            choose_engine(GitEngine::System, "bogus", true).unwrap(),
            EngineChoice::System
        );
    }

    /// P1-1 regression (end-to-end): `engine=auto` serves tag and blame on this
    /// machine whether or not a system git is installed — with git present the
    /// dispatch must route them to the built-in engine, without git it falls
    /// back to it.
    #[tokio::test]
    async fn test_git_ops_auto_tag_and_blame() {
        let temp = TempDir::new().unwrap();
        let repo = git2::Repository::init(temp.path()).unwrap();
        {
            let mut config = repo.config().unwrap();
            config.set_str("user.name", "Test User").unwrap();
            config.set_str("user.email", "test@example.com").unwrap();
        }
        std::fs::write(temp.path().join("a.txt"), "one\ntwo\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("a.txt")).unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let signature = git2::Signature::now("Test User", "test@example.com").unwrap();
        let oid = repo
            .commit(Some("HEAD"), &signature, &signature, "init", &tree, &[])
            .unwrap();
        let commit = repo.find_commit(oid).unwrap();
        repo.tag_lightweight("v0.0.1", commit.as_object(), false)
            .unwrap();

        let repo_path = temp.path().to_string_lossy().to_string();
        let tag_params = GitOpsParams {
            repo_path: Some(repo_path.clone()),
            action: "tag".to_string(),
            ..Default::default()
        };
        let tag = git_ops(Parameters(tag_params), temp.path(), GitGates::default())
            .await
            .expect("engine=auto tag must succeed");
        let tag_text = tag.content[0].as_text().unwrap().text.clone();
        assert!(tag_text.contains("v0.0.1"), "{}", tag_text);

        let blame_params = GitOpsParams {
            repo_path: Some(repo_path),
            action: "blame".to_string(),
            file_path: Some("a.txt".to_string()),
            ..Default::default()
        };
        let blame = git_ops(Parameters(blame_params), temp.path(), GitGates::default())
            .await
            .expect("engine=auto blame must succeed");
        let blame_text = blame.content[0].as_text().unwrap().text.clone();
        assert!(blame_text.contains("Test User"), "{}", blame_text);

        // engine=system cannot serve these actions: the message must point at
        // the built-in engine rather than claim the action is invalid.
        let system_params = GitOpsParams {
            repo_path: Some(temp.path().to_string_lossy().to_string()),
            action: "tag".to_string(),
            engine: Some("system".to_string()),
            ..Default::default()
        };
        let err = git_ops(Parameters(system_params), temp.path(), GitGates::default())
            .await
            .unwrap_err();
        assert!(
            err.contains("not supported by the system engine"),
            "{}",
            err
        );
    }

    /// D2 (batch 3): write actions are gated at dispatch; the error explains how
    /// to enable them, and enabling the gate must not affect read actions.
    #[tokio::test]
    async fn test_git_ops_write_gate_and_read_unaffected() {
        let temp = TempDir::new().unwrap();
        let _repo = git2::Repository::init(temp.path()).unwrap();
        std::fs::write(temp.path().join("a.txt"), "one\n").unwrap();

        let params = GitOpsParams {
            repo_path: Some(temp.path().to_string_lossy().to_string()),
            action: "add".to_string(),
            all: Some(true),
            ..Default::default()
        };
        let err = git_ops(Parameters(params.clone()), temp.path(), GitGates::default())
            .await
            .unwrap_err();
        assert!(err.contains("disabled"), "{}", err);
        assert!(err.contains("--git-allow-write"), "{}", err);
        assert!(err.contains("MCP_GIT_ALLOW_WRITE"), "{}", err);

        // 开启写门后同一调用成功；只读面不受门控影响。
        let gates = GitGates {
            allow_write: true,
            allow_network: false,
            allowed_hosts: None,
        };
        let ok = git_ops(Parameters(params), temp.path(), gates.clone()).await;
        assert!(ok.is_ok(), "{:?}", ok.err());

        let read_params = GitOpsParams {
            repo_path: Some(temp.path().to_string_lossy().to_string()),
            action: "status".to_string(),
            ..Default::default()
        };
        assert!(
            git_ops(Parameters(read_params), temp.path(), GitGates::default())
                .await
                .is_ok()
        );
    }

    /// D2 (batch 5): network actions are gated at dispatch; the error explains
    /// how to enable them, and read actions stay unaffected.
    #[tokio::test]
    async fn test_git_ops_network_gate() {
        let temp = TempDir::new().unwrap();
        let _repo = git2::Repository::init(temp.path()).unwrap();
        let params = GitOpsParams {
            repo_path: Some(temp.path().to_string_lossy().to_string()),
            action: "fetch".to_string(),
            ..Default::default()
        };
        let err = git_ops(Parameters(params), temp.path(), GitGates::default())
            .await
            .unwrap_err();
        assert!(err.contains("disabled"), "{}", err);
        assert!(err.contains("--git-allow-network"), "{}", err);
        assert!(err.contains("MCP_GIT_ALLOW_NETWORK"), "{}", err);

        // engine=system 的写/网络请求被明确拒绝
        let params = GitOpsParams {
            repo_path: Some(temp.path().to_string_lossy().to_string()),
            action: "push".to_string(),
            engine: Some("system".to_string()),
            ..Default::default()
        };
        let err = git_ops(
            Parameters(params),
            temp.path(),
            GitGates {
                allow_write: false,
                allow_network: true,
                allowed_hosts: None,
            },
        )
        .await
        .unwrap_err();
        assert!(
            err.contains("system engine cannot run network action"),
            "{}",
            err
        );
    }

    /// P3（修正轮）：engine=system + remote(list) 给能力文案而非误导的
    /// "Invalid git action"；`GitAuth` 的 Debug 不泄漏 password；userinfo-only
    /// 脱敏不动本地路径与远程名。
    #[test]
    fn test_system_engine_remote_message_and_git_auth_debug() {
        let err = choose_engine(GitEngine::System, "remote", true).unwrap_err();
        assert!(
            err.contains("not supported by the system engine"),
            "{}",
            err
        );
        assert!(err.contains("libgit2"), "{}", err);

        let auth = GitAuth {
            username: "git".to_string(),
            password: "secret-token".to_string(),
        };
        let debug = format!("{:?}", auth);
        assert!(!debug.contains("secret-token"), "{}", debug);
        assert!(debug.contains("[REDACTED]"), "{}", debug);

        assert_eq!(
            redact_url_userinfo("https://user:tok@host/x.git"),
            "https://[REDACTED]@host/x.git"
        );
        assert_eq!(redact_url_userinfo(r"C:\repos\x.git"), r"C:\repos\x.git");
        assert_eq!(redact_url_userinfo("origin"), "origin");
        // 幂等：已脱敏的串再脱敏不变
        assert_eq!(
            redact_url_userinfo("https://[REDACTED]@host/x.git"),
            "https://[REDACTED]@host/x.git"
        );
    }

    /// D2 (batch 3): the system engine cannot run write actions.
    #[tokio::test]
    async fn test_git_ops_write_with_system_engine_rejected() {
        let temp = TempDir::new().unwrap();
        let _repo = git2::Repository::init(temp.path()).unwrap();
        let params = GitOpsParams {
            repo_path: Some(temp.path().to_string_lossy().to_string()),
            action: "init".to_string(),
            engine: Some("system".to_string()),
            ..Default::default()
        };
        let err = git_ops(
            Parameters(params),
            temp.path(),
            GitGates {
                allow_write: true,
                allow_network: false,
                allowed_hosts: None,
            },
        )
        .await
        .unwrap_err();
        assert!(
            err.contains("system engine cannot run write action"),
            "{}",
            err
        );
    }

    /// 分类与超时：branch/tag 的读写形态由参数切换；timeout_secs 有默认值与上限。
    #[test]
    fn test_classify_actions_and_timeout_resolution() {
        let read_branch = GitOpsParams {
            action: "branch".into(),
            ..Default::default()
        };
        assert_eq!(
            classify_git_action("branch", &read_branch).unwrap(),
            GitActionClass::Read
        );
        let write_branch = GitOpsParams {
            action: "branch".into(),
            create: Some(true),
            ..Default::default()
        };
        assert_eq!(
            classify_git_action("branch", &write_branch).unwrap(),
            GitActionClass::Write
        );
        let delete_tag = GitOpsParams {
            action: "tag".into(),
            delete: Some(true),
            ..Default::default()
        };
        assert_eq!(
            classify_git_action("tag", &delete_tag).unwrap(),
            GitActionClass::Write
        );
        let create_tag = GitOpsParams {
            action: "tag".into(),
            name: Some("v1".into()),
            ..Default::default()
        };
        assert_eq!(
            classify_git_action("tag", &create_tag).unwrap(),
            GitActionClass::Write
        );
        let list_tag = GitOpsParams {
            action: "tag".into(),
            ..Default::default()
        };
        assert_eq!(
            classify_git_action("tag", &list_tag).unwrap(),
            GitActionClass::Read
        );
        assert!(classify_git_action("bogus", &list_tag)
            .unwrap_err()
            .contains("Invalid git action"));
        for action in [
            "init", "add", "commit", "config", "checkout", "merge", "reset", "stash",
        ] {
            let params = GitOpsParams {
                action: action.into(),
                ..Default::default()
            };
            assert_eq!(
                classify_git_action(action, &params).unwrap(),
                GitActionClass::Write,
                "{}",
                action
            );
        }
        for action in ["clone", "fetch", "pull", "push"] {
            let params = GitOpsParams {
                action: action.into(),
                ..Default::default()
            };
            assert_eq!(
                classify_git_action(action, &params).unwrap(),
                GitActionClass::Network,
                "{}",
                action
            );
        }
        // remote：列表只读，带 url / sub_action=add 时按网络动作处理
        let remote_list = GitOpsParams {
            action: "remote".into(),
            ..Default::default()
        };
        assert_eq!(
            classify_git_action("remote", &remote_list).unwrap(),
            GitActionClass::Read
        );
        let remote_add = GitOpsParams {
            action: "remote".into(),
            sub_action: Some("add".into()),
            ..Default::default()
        };
        assert_eq!(
            classify_git_action("remote", &remote_add).unwrap(),
            GitActionClass::Network
        );

        let default_read = GitOpsParams {
            action: "status".into(),
            ..Default::default()
        };
        assert_eq!(action_timeout_secs(GitActionClass::Read, &default_read), 30);
        let default_write = GitOpsParams {
            action: "add".into(),
            ..Default::default()
        };
        assert_eq!(
            action_timeout_secs(GitActionClass::Write, &default_write),
            60
        );
        let custom = GitOpsParams {
            action: "add".into(),
            timeout_secs: Some(5),
            ..Default::default()
        };
        assert_eq!(action_timeout_secs(GitActionClass::Write, &custom), 5);
        let capped = GitOpsParams {
            action: "add".into(),
            timeout_secs: Some(99_999),
            ..Default::default()
        };
        assert_eq!(action_timeout_secs(GitActionClass::Write, &capped), 3600);
    }

    /// 端到端本地写闭环（不依赖系统 git）：init → config → add → commit 经 `git_ops` 派发。
    #[tokio::test]
    async fn test_git_ops_local_write_flow_end_to_end() {
        let temp = TempDir::new().unwrap();
        let gates = GitGates {
            allow_write: true,
            allow_network: false,
            allowed_hosts: None,
        };
        let repo_path = temp.path().to_string_lossy().to_string();

        let init_params = GitOpsParams {
            repo_path: Some(repo_path.clone()),
            action: "init".to_string(),
            ..Default::default()
        };
        let out = git_ops(Parameters(init_params), temp.path(), gates.clone())
            .await
            .unwrap();
        assert!(out.content[0]
            .as_text()
            .unwrap()
            .text
            .contains("Initialized repository"));

        // 无系统 git 时的身份持久化路径：config action 写仓库级身份。
        for (key, value) in [
            ("user.name", "Flow User"),
            ("user.email", "flow@example.com"),
        ] {
            let params = GitOpsParams {
                repo_path: Some(repo_path.clone()),
                action: "config".to_string(),
                sub_action: Some("set".to_string()),
                key: Some(key.to_string()),
                value: Some(value.to_string()),
                ..Default::default()
            };
            assert!(git_ops(Parameters(params), temp.path(), gates.clone())
                .await
                .is_ok());
        }

        std::fs::write(temp.path().join("hello.txt"), "hi\n").unwrap();
        let add_params = GitOpsParams {
            repo_path: Some(repo_path.clone()),
            action: "add".to_string(),
            all: Some(true),
            ..Default::default()
        };
        git_ops(Parameters(add_params), temp.path(), gates.clone())
            .await
            .unwrap();

        let commit_params = GitOpsParams {
            repo_path: Some(repo_path.clone()),
            action: "commit".to_string(),
            message: Some("initial commit".to_string()),
            ..Default::default()
        };
        let out = git_ops(Parameters(commit_params), temp.path(), gates.clone())
            .await
            .unwrap();
        let text = out.content[0].as_text().unwrap().text.clone();
        assert!(text.contains("Committed "), "{}", text);

        let status_params = GitOpsParams {
            repo_path: Some(repo_path),
            action: "status".to_string(),
            engine: Some("libgit2".to_string()),
            ..Default::default()
        };
        let out = git_ops(Parameters(status_params), temp.path(), GitGates::default())
            .await
            .unwrap();
        let text = out.content[0].as_text().unwrap().text.clone();
        assert!(text.contains("On branch"), "{}", text);
    }
}

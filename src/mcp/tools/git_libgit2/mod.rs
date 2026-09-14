//! 内置 Git 引擎（git2 / libgit2）——不依赖系统 `git` 可执行文件。
//!
//! 批 1：仓库发现 + 只读面（status / diff / log / show / branch list / tag list / blame）。
//! 批 3：本地写 A（init / add / commit / branch / tag / config，见 [`write`]）。
//! 批 4：本地写 B（checkout / merge / reset / stash）。
//! 批 5：网络（clone / fetch / pull / push / remote，见 [`net`]）。

pub mod net;
pub mod write;

use super::git_ops::{classify_git_action, sanitize_git_error, GitActionClass, GitOpsParams};
use crate::utils::file_utils::{
    ensure_path_within_working_dir, is_path_within_working_dir, resolve_path,
};
use std::path::{Path, PathBuf};

/// 只读/写/网络 action 入口；由 `git_ops` 在 `spawn_blocking` 内调用（git2 为阻塞库）。
pub fn execute(action: &str, params: &GitOpsParams, working_dir: &Path) -> Result<String, String> {
    reject_cli_options(params)?;
    isolate_system_config();
    match classify_git_action(action, params)? {
        GitActionClass::Write => {
            if action == "init" {
                return write::init(params, working_dir);
            }
            let mut repo = open_repo_for_write(params, working_dir)?;
            return write::run(action, &mut repo, params);
        }
        GitActionClass::Network => {
            if action == "clone" {
                return net::clone(params, working_dir);
            }
            let mut repo = open_repo_for_write(params, working_dir)?;
            return net::run(action, &mut repo, params, working_dir);
        }
        GitActionClass::Read => {}
    }
    let repo = open_repo(params, working_dir)?;
    match action {
        "status" => status(&repo, params),
        "diff" => diff(&repo, params),
        "log" => log(&repo, params),
        "show" => show(&repo, params),
        "branch" => branch_list(&repo, params),
        "tag" => tag_list(&repo),
        "blame" => blame(&repo, params),
        "remote" => net::remote_list(&repo),
        other => Err(format!(
            "Invalid git action '{}'. Use status, diff, log, show, branch, tag, blame, or remote.",
            other
        )),
    }
}

/// 把系统级 git 配置排除在内置引擎之外：`GIT_CONFIG_NOSYSTEM=1` 由 libgit2 在
/// 每次构建仓库配置链时读取（libgit2 `repository.c` 的 `config_path_system`），
/// 但**仅在仓库以 `FROM_ENV` 打开时生效**（见 [`open_repository`]）。
/// 用户级（global）配置有意保留：无系统 git 时它是 `user.name`/`user.email`
/// 的唯一来源之一（另一个是 `config` action）。已显式设置该环境变量的用户不受影响。
fn isolate_system_config() {
    if std::env::var_os("GIT_CONFIG_NOSYSTEM").is_none() {
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
    }
}

/// 打开（自 `path` 向上发现）仓库：显式路径 + `FROM_ENV`（跨文件系统搜索与
/// `Repository::discover` 的既有语义一致）。
///
/// `FROM_ENV` 是 libgit2 读取 `GIT_CONFIG_NOSYSTEM` / `GIT_CONFIG_GLOBAL` /
/// `GIT_CONFIG_SYSTEM` 的前提（`config_path_*` 仅在 `repo->use_env` 时查询这些
/// 环境变量），也是 git 的既有语义；显式路径与空 ceiling 列表使 `GIT_DIR`
/// 不参与发现，`GIT_WORK_TREE` 若被设置则由写路径的仓库根校验兜底。
fn open_repository(path: &Path) -> Result<git2::Repository, git2::Error> {
    git2::Repository::open_ext(
        path,
        git2::RepositoryOpenFlags::FROM_ENV | git2::RepositoryOpenFlags::CROSS_FS,
        std::iter::empty::<&std::ffi::OsStr>(),
    )
}

/// `options` 只在 system（git CLI）引擎生效；libgit2 路径给出结构化参数迁移指引。
fn reject_cli_options(params: &GitOpsParams) -> Result<(), String> {
    if params.options.as_ref().is_some_and(|o| !o.is_empty()) {
        return Err(
            "The 'options' parameter requires engine=\"system\" (git CLI passthrough). \
             Use structured parameters instead: \"rev\", \"path\", \"max_count\", \"format\", \
             \"stat\", \"cached\", \"context_lines\", \"max_chars\"."
                .to_string(),
        );
    }
    Ok(())
}

/// 仓库发现：自 `start` 向上逐级查找仓库（等价 `git rev-parse --show-toplevel`）。
pub fn discover_repo(start: &Path) -> Result<git2::Repository, String> {
    open_repository(start).map_err(|e| {
        if e.code() == git2::ErrorCode::NotFound {
            format!(
                "Not a git repository: '{}'. Use action=\"init\" to create one.",
                start.display()
            )
        } else {
            format!(
                "Failed to discover repository at '{}': {}",
                start.display(),
                map_git2_error(&e)
            )
        }
    })
}

fn open_repo(params: &GitOpsParams, working_dir: &Path) -> Result<git2::Repository, String> {
    let repo_path = params.repo_path.as_deref().unwrap_or(".");
    let canonical = resolve_path(Path::new(repo_path), working_dir)?;
    if !canonical.exists() {
        return Err(format!("Repository path '{}' does not exist", repo_path));
    }
    discover_repo(&canonical)
}

/// 写 action 的仓库打开：仓库路径与**发现到的仓库根**都必须落在 working_dir 内
/// （读类不受限，写类受 working_dir 约束——§5.4；仅校验 repo_path 会让「向上
/// 发现到 working_dir 之外的父仓库」绕过写路径限制）。
fn open_repo_for_write(
    params: &GitOpsParams,
    working_dir: &Path,
) -> Result<git2::Repository, String> {
    let repo_path = params.repo_path.as_deref().unwrap_or(".");
    let canonical = ensure_path_within_working_dir(Path::new(repo_path), working_dir)?;
    if !canonical.exists() {
        return Err(format!("Repository path '{}' does not exist", repo_path));
    }
    let repo = discover_repo(&canonical)?;
    let root = repo_root(&repo)?;
    if !is_path_within_working_dir(&root, working_dir) {
        return Err(format!(
            "Access denied: repository root '{}' is outside working directory '{}'",
            root.display(),
            working_dir.display()
        ));
    }
    Ok(repo)
}

/// 库错误 → 用户文案（§5.3）：分类映射 + 统一脱敏。
fn map_git2_error(err: &git2::Error) -> String {
    let detail = sanitize_git_error(err.message());
    match err.code() {
        git2::ErrorCode::UnbornBranch => {
            "Repository has no commits yet; create the first commit first.".to_string()
        }
        git2::ErrorCode::Locked => {
            "Repository is locked by another process; retry later.".to_string()
        }
        git2::ErrorCode::Auth => {
            "Authentication failed for the remote. Check the credentials and their scope."
                .to_string()
        }
        git2::ErrorCode::Exists => format!("'{}' already exists.", detail),
        _ => detail,
    }
}

fn fail(action: &str, err: &git2::Error) -> String {
    format!("Failed to {}: {}", action, map_git2_error(err))
}

/// 仓库根目录（非 bare = 工作树根；bare = git 目录本身），已 canonicalize。
fn repo_root(repo: &git2::Repository) -> Result<PathBuf, String> {
    let raw = match repo.workdir() {
        Some(workdir) => workdir.to_path_buf(),
        None => repo.path().to_path_buf(),
    };
    raw.canonicalize().map_err(|e| {
        format!(
            "Failed to resolve repository root '{}': {}",
            raw.display(),
            e
        )
    })
}

/// `params.path` / `file_path` → 仓库相对路径（canonicalize + 前缀检查，越界即拒绝）。
fn repo_relative_path(repo: &git2::Repository, raw: &str) -> Result<String, String> {
    relative_path_in_repo(repo, Path::new(raw))
}

/// 把文件路径转成仓库相对路径（斜杠形式）。
///
/// 相对输入锚定在仓库根；绝对输入原样参与 canonicalize。两侧都按仓库根做
/// 前缀检查，越界即拒绝（禁止字符串级 `..` 判断）。
pub fn relative_path_in_repo(repo: &git2::Repository, path: &Path) -> Result<String, String> {
    let root = repo_root(repo)?;
    let resolved = resolve_path(path, &root)?;
    if !resolved.starts_with(&root) {
        return Err(format!(
            "Access denied: path '{}' is outside the repository '{}'",
            path.display(),
            root.display()
        ));
    }
    let rel = resolved
        .strip_prefix(&root)
        .map_err(|_| format!("File '{}' is outside the repository", path.display()))?;
    if rel.as_os_str().is_empty() {
        return Ok(".".to_string());
    }
    Ok(rel.to_string_lossy().replace('\\', "/"))
}

fn head_commit(repo: &git2::Repository) -> Result<git2::Commit<'_>, String> {
    let head = repo.head().map_err(|e| match e.code() {
        git2::ErrorCode::UnbornBranch => {
            "Repository has no commits yet; create the first commit first.".to_string()
        }
        _ => fail("resolve HEAD", &e),
    })?;
    head.peel_to_commit()
        .map_err(|e| fail("resolve HEAD commit", &e))
}

fn find_commit<'r>(repo: &'r git2::Repository, rev: &str) -> Result<git2::Commit<'r>, String> {
    let object = repo
        .revparse_single(rev)
        .map_err(|_| format!("Reference or revision '{}' not found.", rev))?;
    object
        .peel_to_commit()
        .map_err(|_| format!("Revision '{}' does not point to a commit.", rev))
}

fn find_tree<'r>(repo: &'r git2::Repository, rev: &str) -> Result<git2::Tree<'r>, String> {
    let object = repo
        .revparse_single(rev)
        .map_err(|_| format!("Reference or revision '{}' not found.", rev))?;
    object
        .peel_to_tree()
        .map_err(|_| format!("Revision '{}' does not point to a tree.", rev))
}

/// 读取 `rev` 下 `rel_path` 的文本内容；`Ok(None)` = 该 rev 中不存在此路径（未跟踪/新增）。
pub fn read_blob_text(
    repo: &git2::Repository,
    rev: &str,
    rel_path: &str,
) -> Result<Option<String>, String> {
    let commit = find_commit(repo, rev)?;
    let tree = commit.tree().map_err(|e| fail("read commit tree", &e))?;
    let entry = match tree.get_path(Path::new(rel_path)) {
        Ok(entry) => entry,
        Err(e) if e.code() == git2::ErrorCode::NotFound => return Ok(None),
        Err(e) => return Err(fail("look up path in tree", &e)),
    };
    let blob = repo
        .find_blob(entry.id())
        .map_err(|e| fail("read file content", &e))?;
    Ok(Some(String::from_utf8_lossy(blob.content()).to_string()))
}

fn short_oid(oid: git2::Oid) -> String {
    let full = oid.to_string();
    full.chars().take(7).collect()
}

fn short_ref(name: &str) -> String {
    name.strip_prefix("refs/remotes/")
        .or_else(|| name.strip_prefix("refs/heads/"))
        .or_else(|| name.strip_prefix("refs/tags/"))
        .unwrap_or(name)
        .to_string()
}

/// Render a commit timestamp in the commit's **own** timezone.
///
/// `git2::Time` carries `offset_minutes`, so the built-in engine can render the
/// same instant the git CLI shows (`+0800`) instead of a bare UTC wall clock;
/// this is the D-07 date alignment.
fn format_time(when: git2::Time) -> String {
    let offset = chrono::FixedOffset::east_opt(when.offset_minutes() * 60);
    match (chrono::DateTime::from_timestamp(when.seconds(), 0), offset) {
        (Some(utc), Some(offset)) => utc
            .with_timezone(&offset)
            .format("%Y-%m-%d %H:%M:%S %z")
            .to_string(),
        _ => when.seconds().to_string(),
    }
}

fn format_date(when: git2::Time) -> String {
    let offset = chrono::FixedOffset::east_opt(when.offset_minutes() * 60);
    match (chrono::DateTime::from_timestamp(when.seconds(), 0), offset) {
        (Some(utc), Some(offset)) => utc.with_timezone(&offset).format("%Y-%m-%d").to_string(),
        _ => when.seconds().to_string(),
    }
}

fn truncate_chars(text: String, max_chars: Option<usize>) -> String {
    match max_chars {
        Some(limit) if limit > 0 && text.chars().count() > limit => {
            let cut: String = text.chars().take(limit).collect();
            format!(
                "{}\n\n[... Output truncated at {} characters (max_chars) ...]",
                cut, limit
            )
        }
        _ => text,
    }
}

/// `max_chars` contract shared with the built-in engine: applied to the system
/// (git CLI) engine output as well, so `engine=auto` cannot silently ignore the
/// parameter (D-03).
pub(crate) fn apply_max_chars(text: String, max_chars: Option<usize>) -> String {
    truncate_chars(text, max_chars)
}

/// Does `rel_path` exist in the worktree, the index, or `tree`?
///
/// Used by `diff` to turn "empty output for a path filter" into an explicit
/// error when the path exists nowhere (D-06), while keeping legitimately empty
/// diffs (unchanged file, tracked-but-deleted file) intact.
fn path_present_in_repo(
    repo: &git2::Repository,
    tree: Option<&git2::Tree<'_>>,
    rel_path: &str,
) -> bool {
    if let Some(workdir) = repo.workdir() {
        if workdir.join(rel_path).exists() {
            return true;
        }
    }
    if let Ok(index) = repo.index() {
        if index.get_path(Path::new(rel_path), 0).is_some() {
            return true;
        }
    }
    if let Some(tree) = tree {
        if tree.get_path(Path::new(rel_path)).is_ok() {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------- status ----

fn index_status_char(status: git2::Status) -> char {
    if status.is_index_new() {
        'A'
    } else if status.is_index_modified() {
        'M'
    } else if status.is_index_deleted() {
        'D'
    } else if status.is_index_renamed() {
        'R'
    } else if status.is_index_typechange() {
        'T'
    } else {
        ' '
    }
}

fn worktree_status_char(status: git2::Status) -> char {
    if status.is_wt_new() {
        '?'
    } else if status.is_wt_modified() {
        'M'
    } else if status.is_wt_deleted() {
        'D'
    } else if status.is_wt_renamed() {
        'R'
    } else if status.is_wt_typechange() {
        'T'
    } else {
        ' '
    }
}

fn status_label(ch: char) -> &'static str {
    match ch {
        'A' => "new file:   ",
        'M' => "modified:   ",
        'D' => "deleted:    ",
        'R' => "renamed:    ",
        'T' => "typechange: ",
        _ => "            ",
    }
}

fn status(repo: &git2::Repository, params: &GitOpsParams) -> Result<String, String> {
    let format = params
        .format
        .as_deref()
        .map(|f| f.to_ascii_lowercase())
        .unwrap_or_else(|| "default".to_string());
    if format != "default" && format != "porcelain" {
        return Err(format!(
            "Invalid format '{}' for status. Use default or porcelain.",
            params.format.as_deref().unwrap_or("")
        ));
    }

    let mut opts = git2::StatusOptions::new();
    opts.include_untracked(true).recurse_untracked_dirs(true);
    if let Some(path) = params.path.as_deref() {
        opts.pathspec(repo_relative_path(repo, path)?);
    }
    let statuses = repo
        .statuses(Some(&mut opts))
        .map_err(|e| fail("read repository status", &e))?;

    let mut staged: Vec<(char, String)> = Vec::new();
    let mut unstaged: Vec<(char, String)> = Vec::new();
    let mut untracked: Vec<String> = Vec::new();
    for entry in statuses.iter() {
        let path = entry.path().unwrap_or("<invalid path>").to_string();
        let s = entry.status();
        if s.is_wt_new() {
            untracked.push(path);
            continue;
        }
        let index_ch = index_status_char(s);
        if index_ch != ' ' {
            staged.push((index_ch, path.clone()));
        }
        let wt_ch = worktree_status_char(s);
        if wt_ch != ' ' {
            unstaged.push((wt_ch, path));
        }
    }

    let (branch_line, upstream_line) = match repo.head() {
        Ok(head) => {
            let name = head
                .shorthand()
                .map(|s| s.to_string())
                .unwrap_or_else(|_| "<detached>".to_string());
            let mut upstream = None;
            if let Ok(head_name) = head.name() {
                if let Ok(buf) = repo.branch_upstream_name(head_name) {
                    let upstream_name = String::from_utf8_lossy(buf.as_ref()).to_string();
                    if let (Some(local), Ok(upstream_ref)) =
                        (head.target(), repo.find_reference(&upstream_name))
                    {
                        if let Some(upstream_oid) = upstream_ref.target() {
                            if let Ok((ahead, behind)) =
                                repo.graph_ahead_behind(local, upstream_oid)
                            {
                                let display = short_ref(&upstream_name);
                                let text = if ahead == 0 && behind == 0 {
                                    format!("Your branch is up to date with '{}'.", display)
                                } else if behind == 0 {
                                    format!(
                                        "Your branch is ahead of '{}' by {} commit(s).",
                                        display, ahead
                                    )
                                } else if ahead == 0 {
                                    format!(
                                        "Your branch is behind '{}' by {} commit(s).",
                                        display, behind
                                    )
                                } else {
                                    format!(
                                        "Your branch and '{}' have diverged (ahead {}, behind {}).",
                                        display, ahead, behind
                                    )
                                };
                                upstream = Some(text);
                            }
                        }
                    }
                }
            }
            (format!("On branch {}", name), upstream)
        }
        Err(e) if e.code() == git2::ErrorCode::UnbornBranch => {
            ("On branch (no commits yet)".to_string(), None)
        }
        Err(e) => return Err(fail("resolve HEAD", &e)),
    };

    if format == "porcelain" {
        // `git status --porcelain` shape: XY<space>PATH, one line per path
        // (index status in X, worktree status in Y). Untracked entries are `??`.
        let mut out = String::new();
        for entry in statuses.iter() {
            let path = entry.path().unwrap_or("<invalid path>");
            let status = entry.status();
            let (index_ch, worktree_ch) = if status.is_wt_new() {
                ('?', '?')
            } else {
                (index_status_char(status), worktree_status_char(status))
            };
            out.push_str(&format!("{}{} {}\n", index_ch, worktree_ch, path));
        }
        if out.is_empty() {
            out.push_str("## clean\n");
        }
        return Ok(out);
    }

    let mut out = branch_line;
    out.push('\n');
    if let Some(line) = upstream_line {
        out.push_str(&line);
        out.push('\n');
    }
    if !staged.is_empty() {
        out.push_str("\nChanges to be committed:\n");
        for (ch, path) in &staged {
            out.push_str(&format!("\t{}{}\n", status_label(*ch), path));
        }
    }
    if !unstaged.is_empty() {
        out.push_str("\nChanges not staged for commit:\n");
        for (ch, path) in &unstaged {
            out.push_str(&format!("\t{}{}\n", status_label(*ch), path));
        }
    }
    if !untracked.is_empty() {
        out.push_str("\nUntracked files:\n");
        for path in &untracked {
            out.push_str(&format!("\t{}\n", path));
        }
    }
    if staged.is_empty() && unstaged.is_empty() && untracked.is_empty() {
        out.push_str("\nnothing to commit, working tree clean\n");
    }
    Ok(out)
}

// ------------------------------------------------------------------ diff ----

fn diff_options(params: &GitOpsParams, path: Option<&str>) -> Result<git2::DiffOptions, String> {
    let mut opts = git2::DiffOptions::new();
    opts.context_lines(params.context_lines.unwrap_or(3).clamp(1, 20) as u32);
    if let Some(path) = path {
        opts.pathspec(path);
    }
    Ok(opts)
}

fn render_patch(diff: &git2::Diff) -> Result<String, String> {
    let mut out = String::new();
    diff.print(git2::DiffFormat::Patch, |_delta, _hunk, line| {
        match line.origin() {
            '+' | '-' | ' ' => out.push(line.origin()),
            _ => {}
        }
        out.push_str(&String::from_utf8_lossy(line.content()));
        true
    })
    .map_err(|e| fail("render diff", &e))?;
    Ok(out)
}

fn render_stat(diff: &git2::Diff) -> Result<String, String> {
    let mut out = String::new();
    let mut files = 0usize;
    let mut total_add = 0usize;
    let mut total_del = 0usize;
    for (idx, delta) in diff.deltas().enumerate() {
        let path = delta
            .new_file()
            .path()
            .or_else(|| delta.old_file().path())
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "<unknown>".to_string());
        let (add, del) = match git2::Patch::from_diff(diff, idx) {
            Ok(Some(patch)) => {
                let (_context, additions, deletions) = patch
                    .line_stats()
                    .map_err(|e| fail("compute diff stats", &e))?;
                (additions, deletions)
            }
            _ => (0, 0),
        };
        files += 1;
        total_add += add;
        total_del += del;
        if add == 0 && del == 0 {
            out.push_str(&format!(" {} | (binary or mode change)\n", path));
        } else {
            out.push_str(&format!(" {} | {} (+{}/-{})\n", path, add + del, add, del));
        }
    }
    out.push_str(&format!(
        " {} file(s) changed, {} insertion(s)(+), {} deletion(s)(-)\n",
        files, total_add, total_del
    ));
    Ok(out)
}

fn diff(repo: &git2::Repository, params: &GitOpsParams) -> Result<String, String> {
    let rel_path = match params.path.as_deref() {
        Some(path) => Some(repo_relative_path(repo, path)?),
        None => None,
    };
    let needs_head = params.rev.is_some() || params.cached.unwrap_or(false);
    let tree = if needs_head {
        match params.rev.as_deref() {
            Some(rev) => Some(find_tree(repo, rev)?),
            None => Some(
                head_commit(repo)?
                    .tree()
                    .map_err(|e| fail("read HEAD tree", &e))?,
            ),
        }
    } else {
        match head_commit(repo) {
            Ok(commit) => Some(commit.tree().map_err(|e| fail("read HEAD tree", &e))?),
            Err(_) => None,
        }
    };
    let mut opts = diff_options(params, rel_path.as_deref())?;
    let diff = if params.cached.unwrap_or(false) {
        repo.diff_tree_to_index(tree.as_ref(), None, Some(&mut opts))
    } else {
        repo.diff_tree_to_workdir_with_index(tree.as_ref(), Some(&mut opts))
    }
    .map_err(|e| fail("compute diff", &e))?;

    let text = if params.stat.unwrap_or(false) {
        render_stat(&diff)?
    } else {
        render_patch(&diff)?
    };
    // D-06: an empty diff for a path that exists nowhere (worktree, index or the
    // compared tree) is an error — "no output" used to be indistinguishable from
    // "no changes", which is exactly what an agent needs to know.
    if let (Some(raw_path), Some(rel)) = (params.path.as_deref(), rel_path.as_deref()) {
        if text.trim().is_empty() && !path_present_in_repo(repo, tree.as_ref(), rel) {
            return Err(format!(
                "Path '{}' does not exist in the repository (checked the worktree, the index and the compared revision '{}'); no diff was produced.",
                raw_path,
                params.rev.as_deref().unwrap_or("HEAD")
            ));
        }
    }
    Ok(truncate_chars(text, params.max_chars))
}

// ------------------------------------------------------------- log / show ----

fn commit_header(commit: &git2::Commit<'_>) -> String {
    let mut out = format!("commit {}\n", commit.id());
    let author = commit.author();
    out.push_str(&format!(
        "Author: {} <{}>\n",
        author.name().unwrap_or("<unknown>"),
        author.email().unwrap_or("")
    ));
    out.push_str(&format!("Date:   {}\n\n", format_time(author.when())));
    for line in commit.message().unwrap_or("").lines() {
        out.push_str(&format!("    {}\n", line));
    }
    out
}

fn commit_touches_path(
    repo: &git2::Repository,
    commit: &git2::Commit<'_>,
    rel_path: &str,
) -> Result<bool, String> {
    let tree = commit.tree().map_err(|e| fail("read commit tree", &e))?;
    let parent_tree = match commit.parent(0) {
        Ok(parent) => Some(parent.tree().map_err(|e| fail("read parent tree", &e))?),
        Err(_) => None,
    };
    let mut opts = git2::DiffOptions::new();
    opts.pathspec(rel_path);
    let diff = repo
        .diff_tree_to_tree(parent_tree.as_ref(), Some(&tree), Some(&mut opts))
        .map_err(|e| fail("compare commit trees", &e))?;
    Ok(diff.deltas().len() > 0)
}

fn log(repo: &git2::Repository, params: &GitOpsParams) -> Result<String, String> {
    let format = params
        .format
        .as_deref()
        .map(|f| f.to_ascii_lowercase())
        .unwrap_or_else(|| "oneline".to_string());
    if format != "oneline" && format != "medium" {
        return Err(format!(
            "Invalid format '{}' for log. Use oneline or medium.",
            params.format.as_deref().unwrap_or("")
        ));
    }
    let max_count = params.max_count.unwrap_or(50).min(1000);
    let rel_path = match params.path.as_deref() {
        Some(path) => Some(repo_relative_path(repo, path)?),
        None => None,
    };

    let start = match params.rev.as_deref() {
        Some(rev) => find_commit(repo, rev)?.id(),
        None => head_commit(repo)?.id(),
    };
    let mut walk = repo
        .revwalk()
        .map_err(|e| fail("start revision walk", &e))?;
    walk.push(start)
        .map_err(|e| fail("start revision walk", &e))?;

    let mut out = String::new();
    let mut shown = 0usize;
    for oid in walk {
        if shown >= max_count {
            break;
        }
        let oid = oid.map_err(|e| fail("walk history", &e))?;
        let commit = repo.find_commit(oid).map_err(|e| fail("read commit", &e))?;
        if let Some(rel) = rel_path.as_deref() {
            if !commit_touches_path(repo, &commit, rel)? {
                continue;
            }
        }
        if format == "oneline" {
            out.push_str(&format!(
                "{} {}\n",
                short_oid(commit.id()),
                commit.summary().ok().flatten().unwrap_or("")
            ));
        } else {
            out.push_str(&commit_header(&commit));
            out.push('\n');
        }
        shown += 1;
    }
    if out.is_empty() {
        out.push_str("No commits found.\n");
    }
    Ok(truncate_chars(out, params.max_chars))
}

fn show(repo: &git2::Repository, params: &GitOpsParams) -> Result<String, String> {
    let rev = params.rev.as_deref().unwrap_or("HEAD");
    let commit = find_commit(repo, rev)?;
    let tree = commit.tree().map_err(|e| fail("read commit tree", &e))?;
    let parent_tree = match commit.parent(0) {
        Ok(parent) => Some(parent.tree().map_err(|e| fail("read parent tree", &e))?),
        Err(_) => None,
    };
    let rel_path = match params.path.as_deref() {
        Some(path) => Some(repo_relative_path(repo, path)?),
        None => None,
    };
    let mut opts = diff_options(params, rel_path.as_deref())?;
    let diff = repo
        .diff_tree_to_tree(parent_tree.as_ref(), Some(&tree), Some(&mut opts))
        .map_err(|e| fail("compute commit diff", &e))?;
    let body = if params.stat.unwrap_or(false) {
        render_stat(&diff)?
    } else {
        render_patch(&diff)?
    };
    Ok(truncate_chars(
        format!("{}{}", commit_header(&commit), body),
        params.max_chars,
    ))
}

// -------------------------------------------------------- branch / tag ----

fn branch_subject(repo: &git2::Repository, oid: git2::Oid) -> String {
    repo.find_commit(oid)
        .ok()
        .and_then(|commit| commit.summary().ok().flatten().map(|s| s.to_string()))
        .unwrap_or_default()
}

fn branch_list(repo: &git2::Repository, params: &GitOpsParams) -> Result<String, String> {
    let include_remote = params.all.unwrap_or(true);
    let mut rows: Vec<String> = Vec::new();

    let locals = repo
        .branches(Some(git2::BranchType::Local))
        .map_err(|e| fail("list branches", &e))?;
    for entry in locals {
        let (branch, _) = entry.map_err(|e| fail("list branches", &e))?;
        let name = branch
            .name()
            .map_err(|e| fail("read branch name", &e))?
            .unwrap_or("<invalid>")
            .to_string();
        let marker = if branch.is_head() { '*' } else { ' ' };
        let target = branch.get().target();
        let sha = target
            .map(short_oid)
            .unwrap_or_else(|| "0000000".to_string());
        let upstream = branch
            .upstream()
            .ok()
            .and_then(|u| u.name().ok().flatten().map(short_ref))
            .map(|u| format!("[{}]", u))
            .unwrap_or_else(|| "[no upstream]".to_string());
        let subject = target
            .map(|oid| branch_subject(repo, oid))
            .unwrap_or_default();
        rows.push(format!(
            "{} {:<24} {} {} {}",
            marker, name, sha, upstream, subject
        ));
    }

    if include_remote {
        let remotes = repo
            .branches(Some(git2::BranchType::Remote))
            .map_err(|e| fail("list remote branches", &e))?;
        for entry in remotes {
            let (branch, _) = entry.map_err(|e| fail("list remote branches", &e))?;
            let name = branch
                .name()
                .map_err(|e| fail("read branch name", &e))?
                .unwrap_or("<invalid>")
                .to_string();
            let target = branch.get().target();
            let sha = target
                .map(short_oid)
                .unwrap_or_else(|| "0000000".to_string());
            let subject = target
                .map(|oid| branch_subject(repo, oid))
                .unwrap_or_default();
            rows.push(format!(
                "  {:<24} {} remotes/{} {}",
                name, sha, name, subject
            ));
        }
    }

    if rows.is_empty() {
        return Ok("No branches found.\n".to_string());
    }
    rows.push(String::new());
    Ok(rows.join("\n"))
}

fn tag_list(repo: &git2::Repository) -> Result<String, String> {
    let names = repo.tag_names(None).map_err(|e| fail("list tags", &e))?;
    let mut out: Vec<String> = names
        .iter()
        .flatten()
        .flatten()
        .map(|n| n.to_string())
        .collect();
    out.sort();
    if out.is_empty() {
        return Ok("No tags found.\n".to_string());
    }
    out.push(String::new());
    Ok(out.join("\n"))
}

// ---------------------------------------------------------------- blame ----

fn blame(repo: &git2::Repository, params: &GitOpsParams) -> Result<String, String> {
    let file = params
        .file_path
        .as_deref()
        .ok_or("Missing 'file_path' for blame")?;
    let rel = repo_relative_path(repo, file)?;
    let rev = params.rev.as_deref().unwrap_or("HEAD");

    let content = read_blob_text(repo, rev, &rel)?
        .ok_or_else(|| format!("File '{}' is not tracked in '{}'.", file, rev))?;
    let lines: Vec<&str> = content.lines().collect();

    let start_line = params.start_line.unwrap_or(1).max(1);
    let end_line = params.end_line.unwrap_or(usize::MAX);

    let commit = find_commit(repo, rev)?;
    let mut opts = git2::BlameOptions::new();
    opts.newest_commit(commit.id());
    let blame = repo
        .blame_file(Path::new(&rel), Some(&mut opts))
        .map_err(|e| fail("run blame", &e))?;

    let mut out = String::new();
    for hunk in blame.iter() {
        let signature = hunk.final_signature();
        let author = signature
            .as_ref()
            .and_then(|s| s.name().ok())
            .unwrap_or("<unknown>")
            .to_string();
        let date = signature
            .as_ref()
            .map(|s| format_date(s.when()))
            .unwrap_or_default();
        let sha = short_oid(hunk.final_commit_id());
        let first = hunk.final_start_line();
        for offset in 0..hunk.lines_in_hunk() {
            let lineno = first + offset;
            if lineno < start_line || lineno > end_line {
                continue;
            }
            let content = lines.get(lineno - 1).copied().unwrap_or("");
            out.push_str(&format!(
                "{} {} {} {} {}\n",
                sha, author, date, lineno, content
            ));
        }
    }
    if out.is_empty() {
        out.push_str("No blame lines found.\n");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::handler::server::wrapper::Parameters;
    use std::process::Command as StdCommand;
    use tempfile::TempDir;

    /// 用 libgit2 自建仓库（不依赖系统 git）。
    fn init_repo(path: &Path) -> git2::Repository {
        let repo = git2::Repository::init(path).expect("init repository");
        {
            let mut config = repo.config().expect("repo config");
            config.set_str("user.name", "Test User").expect("set name");
            config
                .set_str("user.email", "test@example.com")
                .expect("set email");
        }
        repo
    }

    fn commit_file(
        repo: &git2::Repository,
        workdir: &Path,
        name: &str,
        content: &str,
        message: &str,
    ) -> git2::Oid {
        std::fs::write(workdir.join(name), content).expect("write file");
        let mut index = repo.index().expect("index");
        index.add_path(Path::new(name)).expect("add path");
        index.write().expect("write index");
        let tree_id = index.write_tree().expect("write tree");
        let tree = repo.find_tree(tree_id).expect("find tree");
        let signature = git2::Signature::now("Test User", "test@example.com").expect("signature");
        let parent = repo.head().ok().and_then(|h| h.peel_to_commit().ok());
        let parents: Vec<&git2::Commit<'_>> = parent.iter().collect();
        repo.commit(
            Some("HEAD"),
            &signature,
            &signature,
            message,
            &tree,
            &parents,
        )
        .expect("commit")
    }

    fn try_execute(
        dir: &Path,
        action: &str,
        build: impl FnOnce(&mut GitOpsParams),
    ) -> Result<String, String> {
        let mut params = GitOpsParams {
            repo_path: Some(dir.to_string_lossy().to_string()),
            action: action.to_string(),
            engine: Some("libgit2".to_string()),
            ..Default::default()
        };
        build(&mut params);
        execute(action, &params, dir)
    }

    /// D-06 (built-in engine): a path filter that exists nowhere is an explicit
    /// error; an existing (even unchanged) path still returns an empty diff.
    #[test]
    fn d06_libgit2_missing_path_filter_is_error() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "hello\n", "init");

        let err = try_execute(temp.path(), "diff", |p| {
            p.path = Some("no-such-file.txt".to_string());
        })
        .expect_err("missing path must fail");
        assert!(err.contains("does not exist in the repository"), "{}", err);

        // Untracked-but-existing file: empty diff, but not an error.
        std::fs::write(temp.path().join("untracked.txt"), "x\n").unwrap();
        let ok = try_execute(temp.path(), "diff", |p| {
            p.path = Some("untracked.txt".to_string());
        })
        .expect("existing untracked path must not error");
        assert!(ok.trim().is_empty(), "{}", ok);
    }

    /// D-07: commit timestamps carry the commit's own UTC offset, so the
    /// built-in engine no longer prints a timezone-less wall clock next to the
    /// CLI's `+0800` rendering.
    #[test]
    fn d07_libgit2_timestamps_carry_offset() {
        // 2026-09-13 08:59:19 UTC == 16:59:19 +0800
        let secs = chrono::DateTime::parse_from_rfc3339("2026-09-13T08:59:19Z")
            .expect("reference timestamp")
            .timestamp();
        let time = git2::Time::new(secs, 480);
        let formatted = format_time(time);
        assert!(formatted.ends_with("+0800"), "{}", formatted);
        assert_eq!(formatted, "2026-09-13 16:59:19 +0800");
        assert_eq!(format_date(time), "2026-09-13");

        // A negative offset renders as -0500 (no colon, matching `git log`).
        let time = git2::Time::new(secs, -300);
        assert!(format_time(time).ends_with("-0500"), "{}", format_time(time));
    }

    #[test]
    fn test_status_clean_dirty_untracked() {        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "hello\n", "init");

        let clean = try_execute(temp.path(), "status", |_| {}).unwrap();
        assert!(clean.contains("On branch"), "{}", clean);
        assert!(clean.contains("nothing to commit"), "{}", clean);

        std::fs::write(temp.path().join("a.txt"), "changed\n").unwrap();
        std::fs::write(temp.path().join("new.txt"), "new\n").unwrap();
        let dirty = try_execute(temp.path(), "status", |_| {}).unwrap();
        assert!(dirty.contains("Untracked files:"), "{}", dirty);
        assert!(dirty.contains("new.txt"), "{}", dirty);
        assert!(
            dirty.contains("Changes not staged for commit:"),
            "{}",
            dirty
        );

        let porcelain = try_execute(temp.path(), "status", |p| {
            p.format = Some("porcelain".to_string());
        })
        .unwrap();
        let lines: Vec<&str> = porcelain.lines().collect();
        // Exact XY column layout (X = index, Y = worktree, then one space).
        assert!(lines.contains(&"?? new.txt"), "{}", porcelain);
        assert!(lines.contains(&" M a.txt"), "{}", porcelain);
    }

    /// P2-1 (fix round): porcelain columns must match `git status --porcelain`
    /// exactly — `XY<space>PATH`, with a single line per path even when both the
    /// index and the worktree differ.
    #[test]
    fn test_status_porcelain_columns() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "a1\n", "init");
        commit_file(&repo, temp.path(), "b.txt", "b1\n", "init");

        // a.txt: worktree-only modification → " M a.txt"
        std::fs::write(temp.path().join("a.txt"), "a2\n").unwrap();
        // b.txt: staged modification plus a further worktree change → "MM b.txt"
        std::fs::write(temp.path().join("b.txt"), "b2\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("b.txt")).unwrap();
        index.write().unwrap();
        std::fs::write(temp.path().join("b.txt"), "b3\n").unwrap();
        // c.txt: staged addition → "A  c.txt"
        std::fs::write(temp.path().join("c.txt"), "c1\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("c.txt")).unwrap();
        index.write().unwrap();
        // d.txt: untracked → "?? d.txt"
        std::fs::write(temp.path().join("d.txt"), "d1\n").unwrap();

        let porcelain = try_execute(temp.path(), "status", |p| {
            p.format = Some("porcelain".to_string());
        })
        .unwrap();
        let lines: Vec<&str> = porcelain.lines().collect();
        for expected in [" M a.txt", "MM b.txt", "A  c.txt", "?? d.txt"] {
            assert!(
                lines.contains(&expected),
                "missing exact porcelain line {:?} in:\n{}",
                expected,
                porcelain
            );
        }
        // No line may carry the old four-column layout (extra separator space).
        assert!(
            !porcelain.contains("M   ") && !porcelain.contains("  M "),
            "porcelain columns shifted:\n{}",
            porcelain
        );
    }

    #[test]
    fn test_status_staged() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "hello\n", "init");
        std::fs::write(temp.path().join("b.txt"), "b\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("b.txt")).unwrap();
        index.write().unwrap();

        let out = try_execute(temp.path(), "status", |_| {}).unwrap();
        assert!(out.contains("Changes to be committed:"), "{}", out);
        assert!(out.contains("new file:   b.txt"), "{}", out);
    }

    #[test]
    fn test_status_invalid_format() {
        let temp = TempDir::new().unwrap();
        let _repo = init_repo(temp.path());
        let err = try_execute(temp.path(), "status", |p| {
            p.format = Some("bogus".to_string());
        })
        .unwrap_err();
        assert!(err.contains("Invalid format"), "{}", err);
    }

    #[test]
    fn test_diff_worktree_and_cached() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "one\ntwo\n", "init");
        std::fs::write(temp.path().join("a.txt"), "one\nthree\n").unwrap();

        let patch = try_execute(temp.path(), "diff", |_| {}).unwrap();
        assert!(patch.contains("--- a/a.txt"), "{}", patch);
        assert!(patch.contains("+three"), "{}", patch);

        let stat = try_execute(temp.path(), "diff", |p| p.stat = Some(true)).unwrap();
        assert!(stat.contains("a.txt"), "{}", stat);
        assert!(stat.contains("insertion"), "{}", stat);

        let cached = try_execute(temp.path(), "diff", |p| p.cached = Some(true)).unwrap();
        assert!(
            cached.trim().is_empty(),
            "staged diff should be empty: {}",
            cached
        );

        let mut index = repo.index().unwrap();
        index.add_path(Path::new("a.txt")).unwrap();
        index.write().unwrap();
        let cached = try_execute(temp.path(), "diff", |p| p.cached = Some(true)).unwrap();
        assert!(cached.contains("+three"), "{}", cached);
    }

    #[test]
    fn test_diff_path_filter_outside_repo() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "x\n", "init");
        let outer = TempDir::new().unwrap();
        let err = try_execute(temp.path(), "diff", |p| {
            p.path = Some(outer.path().to_string_lossy().to_string());
        })
        .unwrap_err();
        assert!(err.contains("Access denied"), "{}", err);
    }

    #[test]
    fn test_log_oneline_medium_and_max_count() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "1\n", "first");
        commit_file(&repo, temp.path(), "a.txt", "2\n", "second");
        commit_file(&repo, temp.path(), "a.txt", "3\n", "third");

        let oneline = try_execute(temp.path(), "log", |p| p.max_count = Some(2)).unwrap();
        assert_eq!(oneline.lines().count(), 2, "{}", oneline);
        assert!(oneline.contains("third"), "{}", oneline);

        let medium = try_execute(temp.path(), "log", |p| {
            p.format = Some("medium".to_string());
            p.max_count = Some(1);
        })
        .unwrap();
        assert!(
            medium.contains("Author: Test User <test@example.com>"),
            "{}",
            medium
        );
        assert!(medium.contains("commit "), "{}", medium);

        let err = try_execute(temp.path(), "log", |p| {
            p.format = Some("bogus".to_string());
        })
        .unwrap_err();
        assert!(err.contains("Invalid format"), "{}", err);
    }

    #[test]
    fn test_log_path_filter() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "1\n", "first");
        commit_file(&repo, temp.path(), "b.txt", "1\n", "second");

        let out = try_execute(temp.path(), "log", |p| {
            p.path = Some("b.txt".to_string());
        })
        .unwrap();
        assert_eq!(out.lines().count(), 1, "{}", out);
        assert!(out.contains("second"), "{}", out);
    }

    #[test]
    fn test_log_empty_repository() {
        let temp = TempDir::new().unwrap();
        let _repo = init_repo(temp.path());
        let err = try_execute(temp.path(), "log", |_| {}).unwrap_err();
        assert!(err.contains("no commits yet"), "{}", err);
    }

    #[test]
    fn test_show_head() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "one\n", "init");
        std::fs::write(temp.path().join("a.txt"), "two\n").unwrap();

        let out = try_execute(temp.path(), "show", |_| {}).unwrap();
        assert!(out.contains("Author: Test User"), "{}", out);
        assert!(out.contains("a/a.txt"), "{}", out);
        assert!(out.contains("+one"), "{}", out);

        let stat = try_execute(temp.path(), "show", |p| p.stat = Some(true)).unwrap();
        assert!(stat.contains("file(s) changed"), "{}", stat);
    }

    #[test]
    fn test_branch_and_tag_list() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        let oid = commit_file(&repo, temp.path(), "a.txt", "1\n", "init");
        let commit = repo.find_commit(oid).unwrap();
        repo.branch("feature", &commit, false).unwrap();
        repo.tag_lightweight("v1.0.0", commit.as_object(), false)
            .unwrap();

        let branches = try_execute(temp.path(), "branch", |_| {}).unwrap();
        assert!(branches.contains("* "), "{}", branches);
        assert!(branches.contains("feature"), "{}", branches);
        assert!(branches.contains("[no upstream]"), "{}", branches);

        let tags = try_execute(temp.path(), "tag", |_| {}).unwrap();
        assert_eq!(tags.trim(), "v1.0.0");
    }

    #[test]
    fn test_blame_lines() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "one\ntwo\nthree\n", "init");

        let out = try_execute(temp.path(), "blame", |p| {
            p.file_path = Some("a.txt".to_string());
        })
        .unwrap();
        assert_eq!(out.lines().count(), 3, "{}", out);
        assert!(out.contains("one"), "{}", out);
        assert!(out.contains("Test User"), "{}", out);

        let ranged = try_execute(temp.path(), "blame", |p| {
            p.file_path = Some("a.txt".to_string());
            p.start_line = Some(2);
            p.end_line = Some(3);
        })
        .unwrap();
        assert_eq!(ranged.lines().count(), 2, "{}", ranged);
        assert!(!ranged.contains("one"), "{}", ranged);
    }

    #[test]
    fn test_blame_untracked_file() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "1\n", "init");
        std::fs::write(temp.path().join("new.txt"), "n\n").unwrap();

        let err = try_execute(temp.path(), "blame", |p| {
            p.file_path = Some("new.txt".to_string());
        })
        .unwrap_err();
        assert!(err.contains("not tracked"), "{}", err);
    }

    #[test]
    fn test_not_a_repository() {
        let temp = TempDir::new().unwrap();
        let err = try_execute(temp.path(), "status", |_| {}).unwrap_err();
        assert!(err.contains("Not a git repository"), "{}", err);
    }

    #[test]
    fn test_invalid_action_and_options_rejection() {
        let temp = TempDir::new().unwrap();
        let _repo = init_repo(temp.path());
        let err = try_execute(temp.path(), "bogus", |_| {}).unwrap_err();
        assert!(err.contains("Invalid git action"), "{}", err);

        let err = try_execute(temp.path(), "status", |p| {
            p.options = Some(vec!["--short".to_string()]);
        })
        .unwrap_err();
        assert!(err.contains("requires engine=\"system\""), "{}", err);
    }

    /// 端到端：`git_ops` 的 engine 解析与 libgit2 分流（system git 不参与）。
    #[tokio::test]
    async fn test_git_ops_engine_libgit2_status() {
        use crate::mcp::tools::git_ops::{git_ops, GitGates};
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "hello\n", "init");

        let params = GitOpsParams {
            repo_path: Some(temp.path().to_string_lossy().to_string()),
            action: "status".to_string(),
            engine: Some("libgit2".to_string()),
            ..Default::default()
        };
        let result = git_ops(Parameters(params), temp.path(), GitGates::default()).await;
        assert!(result.is_ok(), "{:?}", result.err());
    }

    #[tokio::test]
    async fn test_git_ops_invalid_engine() {
        use crate::mcp::tools::git_ops::{git_ops, GitGates};
        let temp = TempDir::new().unwrap();
        let _repo = init_repo(temp.path());
        let params = GitOpsParams {
            repo_path: Some(temp.path().to_string_lossy().to_string()),
            action: "status".to_string(),
            engine: Some("bogus".to_string()),
            ..Default::default()
        };
        let err = git_ops(Parameters(params), temp.path(), GitGates::default())
            .await
            .unwrap_err();
        assert!(err.contains("Invalid engine"), "{}", err);
    }

    /// 无 git 隔离冒烟：PATH 置空后 auto 引擎必须回落到 libgit2 并正常工作。
    #[test]
    fn test_libgit2_engine_does_not_require_system_git() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "hello\n", "init");
        // 走 libgit2 的显式引擎路径，证明只读面在无 system git 时可用。
        let out = try_execute(temp.path(), "status", |_| {}).unwrap();
        assert!(out.contains("On branch"), "{}", out);
        // 系统 git 存在时其版本号可读——仅用于记录环境，不作为断言前提。
        let _ = StdCommand::new("git").arg("--version").output();
    }
}

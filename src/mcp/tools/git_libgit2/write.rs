//! 内置 Git 引擎的本地写操作（批 3：init / add / commit / branch / tag / config）。
//!
//! 所有入口都由 `git_libgit2::execute` 的写分发调用；`init` 之外的写 action 在进入
//! 本模块前已由 `open_repo_for_write` 完成「仓库路径与仓库根都在 working_dir 内」的
//! 校验（写路径限制，§5.4）。

use super::{fail, find_commit, head_commit, repo_relative_path, short_oid};
use crate::mcp::tools::git_ops::{redact_url_userinfo, sanitize_git_error, GitOpsParams};
use crate::utils::file_utils::ensure_path_within_working_dir;
use std::path::Path;

/// 可通过本工具写入的配置键（仅身份键，非凭据面）。
const WRITABLE_CONFIG_KEYS: &[&str] = &["user.name", "user.email"];
/// 可通过本工具读取的配置键（有效值）。
const READABLE_CONFIG_KEYS: &[&str] = &["user.name", "user.email", "core.autocrlf"];

/// `init`：在 working_dir 内创建（或重新初始化）仓库。
pub fn init(params: &GitOpsParams, working_dir: &Path) -> Result<String, String> {
    let raw = params.repo_path.as_deref().unwrap_or(".");
    let target = ensure_path_within_working_dir(Path::new(raw), working_dir)?;

    if !target.exists() {
        std::fs::create_dir_all(&target)
            .map_err(|e| format!("Failed to create directory '{}': {}", target.display(), e))?;
    }

    // libgit2 的 init 是幂等的；区分「新建」与「重新初始化」只影响返回文案。
    let existed = git2::Repository::open(&target).is_ok();
    let mut opts = git2::RepositoryInitOptions::new();
    opts.mkdir(true);
    if let Some(branch) = params
        .initial_branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())
    {
        opts.initial_head(branch);
    }
    let repo = git2::Repository::init_opts(&target, &opts)
        .map_err(|e| fail("initialize repository", &e))?;

    let path = target.canonicalize().unwrap_or(target);
    let branch = head_branch_name(&repo).unwrap_or_else(|| "<unknown>".to_string());
    let verb = if existed {
        "Reinitialized"
    } else {
        "Initialized"
    };
    Ok(format!(
        "{} repository at: {}\nDefault branch: {}\n",
        verb,
        path.display(),
        branch
    ))
}

/// HEAD 指向的分支名（未出生 HEAD 也能解析符号引用）。
fn head_branch_name(repo: &git2::Repository) -> Option<String> {
    let head = repo.find_reference("HEAD").ok()?;
    let target = head.symbolic_target().ok()??.to_string();
    Some(
        target
            .strip_prefix("refs/heads/")
            .unwrap_or(&target)
            .to_string(),
    )
}

/// 写分发（`init` 之外的写 action；仓库已由 `open_repo_for_write` 打开）。
pub fn run(
    action: &str,
    repo: &mut git2::Repository,
    params: &GitOpsParams,
) -> Result<String, String> {
    match action {
        "add" => add(repo, params),
        "commit" => commit(repo, params),
        "branch" => branch(repo, params),
        "tag" => tag(repo, params),
        "config" => config(repo, params),
        "checkout" => checkout(repo, params),
        "merge" => merge(repo, params),
        "reset" => reset(repo, params),
        "stash" => stash(repo, params),
        other => Err(format!(
            "Invalid git write action '{}'. Use init, add, commit, branch, tag, config, checkout, merge, reset, or stash.",
            other
        )),
    }
}

/// 索引与 HEAD（无 HEAD 时按空树）的差异清单。
fn staged_summary(repo: &git2::Repository) -> Result<String, String> {
    let index = repo.index().map_err(|e| fail("open index", &e))?;
    let head_tree = match head_commit(repo) {
        Ok(commit) => Some(commit.tree().map_err(|e| fail("read HEAD tree", &e))?),
        Err(_) => None,
    };
    let diff = repo
        .diff_tree_to_index(head_tree.as_ref(), Some(&index), None)
        .map_err(|e| fail("compare index with HEAD", &e))?;

    let mut out = String::new();
    let mut count = 0usize;
    for delta in diff.deltas() {
        let path = delta
            .new_file()
            .path()
            .or_else(|| delta.old_file().path())
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "<unknown>".to_string());
        let flag = match delta.status() {
            git2::Delta::Added => "A",
            git2::Delta::Deleted => "D",
            git2::Delta::Modified => "M",
            git2::Delta::Renamed => "R",
            git2::Delta::Copied => "C",
            git2::Delta::Typechange => "T",
            _ => "?",
        };
        out.push_str(&format!("{} {}\n", flag, path));
        count += 1;
    }
    Ok(format!("Staged {} change(s):\n{}", count, out))
}

fn add(repo: &git2::Repository, params: &GitOpsParams) -> Result<String, String> {
    let all = params.all.unwrap_or(false);
    let paths = params.paths.clone().unwrap_or_default();
    if !all && paths.is_empty() {
        return Err("Missing 'paths' (or set all=true) for action 'add'.".to_string());
    }

    let mut index = repo.index().map_err(|e| fail("open index", &e))?;
    if !paths.is_empty() {
        let relative: Vec<String> = paths
            .iter()
            .map(|path| repo_relative_path(repo, path))
            .collect::<Result<_, _>>()?;
        // 对齐 `git add`：既不落盘也不在索引中的普通路径直接报错；含通配符的
        // pathspec 交给 libgit2 处理（其自身会做 glob 匹配）。
        for (raw, rel) in paths.iter().zip(relative.iter()) {
            if rel.contains(['*', '?', '[']) {
                continue;
            }
            let on_disk = repo
                .workdir()
                .map(|workdir| workdir.join(rel).exists())
                .unwrap_or(false);
            let tracked = index.get_path(Path::new(rel), 0).is_some();
            if !on_disk && !tracked {
                return Err(format!("Path '{}' did not match any files.", raw));
            }
        }
        index
            .add_all(relative.iter(), git2::IndexAddOption::DEFAULT, None)
            .map_err(|e| fail("stage paths", &e))?;
    }
    if all {
        // 空 pathspec = 全部路径（libgit2 的 pathspec 在无模式时匹配一切）；
        // DEFAULT 选项保持 ignore 规则生效。
        index
            .add_all(Vec::<String>::new(), git2::IndexAddOption::DEFAULT, None)
            .map_err(|e| fail("stage all changes", &e))?;
    }
    index.write().map_err(|e| fail("write index", &e))?;
    staged_summary(repo)
}

/// MERGE_HEAD 记录的全部父提交（无合并进行时为空）。
fn merge_head_commits(repo: &git2::Repository) -> Result<Vec<git2::Commit<'_>>, String> {
    let path = repo.path().join("MERGE_HEAD");
    let content = match std::fs::read_to_string(&path) {
        Ok(content) => content,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("Failed to read MERGE_HEAD: {}", e)),
    };
    let mut commits = Vec::new();
    for line in content.lines().filter(|l| !l.trim().is_empty()) {
        let oid = git2::Oid::from_str(line.trim())
            .map_err(|_| format!("Invalid MERGE_HEAD entry '{}'.", line.trim()))?;
        commits.push(
            repo.find_commit(oid)
                .map_err(|e| fail("read merge parent", &e))?,
        );
    }
    Ok(commits)
}

/// commit 相对其第一父提交的文件变更数。
fn commit_change_count(repo: &git2::Repository, oid: git2::Oid) -> Result<usize, String> {
    let commit = repo.find_commit(oid).map_err(|e| fail("read commit", &e))?;
    let tree = commit.tree().map_err(|e| fail("read commit tree", &e))?;
    let parent_tree = match commit.parent(0) {
        Ok(parent) => Some(parent.tree().map_err(|e| fail("read parent tree", &e))?),
        Err(_) => None,
    };
    let diff = repo
        .diff_tree_to_tree(parent_tree.as_ref(), Some(&tree), None)
        .map_err(|e| fail("compare commit trees", &e))?;
    Ok(diff.deltas().len())
}

fn commit(repo: &git2::Repository, params: &GitOpsParams) -> Result<String, String> {
    let message = params
        .message
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .ok_or("Missing 'message' for action 'commit'.")?;

    let mut index = repo.index().map_err(|e| fail("open index", &e))?;
    if params.all.unwrap_or(false) {
        index
            .update_all(Vec::<String>::new(), None)
            .map_err(|e| fail("stage tracked changes", &e))?;
    }
    index.write().map_err(|e| fail("write index", &e))?;
    let tree_id = index
        .write_tree()
        .map_err(|e| fail("write staged tree", &e))?;
    let tree = repo
        .find_tree(tree_id)
        .map_err(|e| fail("read staged tree", &e))?;

    let head = repo.head().ok().and_then(|head| head.peel_to_commit().ok());
    let merge_parents = merge_head_commits(repo)?;

    // 合并态提交合法（即使工作树相对第一父无变化），其余情形拒绝空提交。
    if merge_parents.is_empty() {
        match head.as_ref() {
            Some(head) if head.tree_id() == tree_id => {
                return Err("Nothing to commit: the staged tree matches HEAD.".to_string());
            }
            None if index.is_empty() => {
                return Err("Nothing to commit: the index is empty.".to_string());
            }
            _ => {}
        }
    }

    let (name, email) = resolve_identity(repo, params)?;
    let signature =
        git2::Signature::now(&name, &email).map_err(|e| fail("create signature", &e))?;

    let mut parents: Vec<&git2::Commit<'_>> = Vec::new();
    if let Some(head) = head.as_ref() {
        parents.push(head);
    }
    for parent in merge_parents.iter() {
        parents.push(parent);
    }
    let mut parent_ids: Vec<git2::Oid> = head.iter().map(|head| head.id()).collect();
    parent_ids.extend(merge_parents.iter().map(|parent| parent.id()));

    let oid = repo
        .commit(
            Some("HEAD"),
            &signature,
            &signature,
            message,
            &tree,
            &parents,
        )
        .map_err(|e| fail("create commit", &e))?;

    let mut out = format!(
        "Committed {} ({} file(s) changed)\n",
        oid,
        commit_change_count(repo, oid)?
    );
    if !merge_parents.is_empty() {
        repo.cleanup_state()
            .map_err(|e| fail("clean up merge state", &e))?;
        let parents = parent_ids
            .iter()
            .map(|id| short_oid(*id))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!("Merge commit with parents: {}\n", parents));
    }
    Ok(out)
}

fn branch(repo: &git2::Repository, params: &GitOpsParams) -> Result<String, String> {
    let name = params
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .ok_or("Missing 'name' for action 'branch'.")?;

    if params.delete.unwrap_or(false) {
        let mut existing = repo
            .find_branch(name, git2::BranchType::Local)
            .map_err(|e| {
                if e.code() == git2::ErrorCode::NotFound {
                    format!("Branch '{}' not found.", name)
                } else {
                    fail("find branch", &e)
                }
            })?;
        if existing.is_head() {
            return Err(format!(
                "Cannot delete the current branch '{}'. Switch to another branch first.",
                name
            ));
        }
        existing.delete().map_err(|e| fail("delete branch", &e))?;
        return Ok(format!("Deleted branch '{}'.\n", name));
    }

    if params.create.unwrap_or(false) {
        let start = params.start_point.as_deref().unwrap_or("HEAD");
        let commit = find_commit(repo, start)?;
        let force = params.force.unwrap_or(false);
        repo.branch(name, &commit, force).map_err(|e| {
            if e.code() == git2::ErrorCode::Exists {
                format!(
                    "Branch '{}' already exists. Use force=true to move it.",
                    name
                )
            } else {
                fail("create branch", &e)
            }
        })?;
        return Ok(format!(
            "Created branch '{}' at {} ({})\n",
            name,
            short_oid(commit.id()),
            commit.summary().ok().flatten().unwrap_or("")
        ));
    }

    Err(
        "Action 'branch' needs create=true or delete=true (omit both for the read-only list)."
            .to_string(),
    )
}

fn tag(repo: &git2::Repository, params: &GitOpsParams) -> Result<String, String> {
    let name = params
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .ok_or("Missing 'name' for action 'tag'.")?;

    if params.delete.unwrap_or(false) {
        repo.tag_delete(name).map_err(|e| {
            if e.code() == git2::ErrorCode::NotFound {
                format!("Tag '{}' not found.", name)
            } else {
                fail("delete tag", &e)
            }
        })?;
        return Ok(format!("Deleted tag '{}'.\n", name));
    }

    let rev = params.rev.as_deref().unwrap_or("HEAD");
    let commit = find_commit(repo, rev)?;
    let object = commit.as_object();
    let force = params.force.unwrap_or(false);
    let exists_error = |name: &str| {
        format!(
            "Tag '{}' already exists. Use force=true to replace it.",
            name
        )
    };

    match params
        .message
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
    {
        Some(message) => {
            let (tagger_name, tagger_email) = resolve_identity(repo, params)?;
            let tagger = git2::Signature::now(&tagger_name, &tagger_email)
                .map_err(|e| fail("create tagger signature", &e))?;
            let oid = repo
                .tag(name, object, &tagger, message, force)
                .map_err(|e| {
                    if e.code() == git2::ErrorCode::Exists {
                        exists_error(name)
                    } else {
                        fail("create tag", &e)
                    }
                })?;
            Ok(format!(
                "Created annotated tag '{}' ({}) at {}\n",
                name,
                oid,
                short_oid(commit.id())
            ))
        }
        None => {
            repo.tag_lightweight(name, object, force).map_err(|e| {
                if e.code() == git2::ErrorCode::Exists {
                    exists_error(name)
                } else {
                    fail("create tag", &e)
                }
            })?;
            Ok(format!(
                "Created tag '{}' at {}\n",
                name,
                short_oid(commit.id())
            ))
        }
    }
}

fn config(repo: &git2::Repository, params: &GitOpsParams) -> Result<String, String> {
    let key = params
        .key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .ok_or("Missing 'key' for action 'config'.")?;
    let sub_action = params
        .sub_action
        .as_deref()
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "get".to_string());

    match sub_action.as_str() {
        "get" => {
            if !READABLE_CONFIG_KEYS
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(key))
            {
                return Err(format!(
                    "Key '{}' is not readable through this tool. Allowed keys: {}.",
                    key,
                    READABLE_CONFIG_KEYS.join(", ")
                ));
            }
            let config = repo
                .config()
                .map_err(|e| fail("open repository config", &e))?;
            match config.get_string(key) {
                Ok(value) => Ok(format!("{}={}\n", key, value)),
                Err(e) if e.code() == git2::ErrorCode::NotFound => {
                    Ok(format!("{} is not set.\n", key))
                }
                Err(e) => Err(fail("read config value", &e)),
            }
        }
        "set" => {
            if !WRITABLE_CONFIG_KEYS
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(key))
            {
                return Err(format!(
                    "Key '{}' is not writable through this tool. Allowed keys: {}.",
                    key,
                    WRITABLE_CONFIG_KEYS.join(", ")
                ));
            }
            let value = params
                .value
                .as_deref()
                .ok_or("Missing 'value' for config set.")?;
            if value.trim().is_empty() {
                return Err("The 'value' must not be empty.".to_string());
            }
            // libgit2 会转义配置值中的换行，无注入；输入侧拒绝 C0/DEL/C1
            // 控制符属稳健性加固（身份值不需要控制符）。
            if value.chars().any(char::is_control) {
                return Err(
                    "The 'value' must not contain control characters (\\n, \\r, ...).".to_string(),
                );
            }
            let mut config = repo
                .config()
                .map_err(|e| fail("open repository config", &e))?;
            config
                .set_str(key, value)
                .map_err(|e| fail("write config value", &e))?;
            Ok(format!("Set {}={}\n", key, value))
        }
        other => Err(format!(
            "Invalid sub_action '{}' for config. Use get or set.",
            other
        )),
    }
}

// ------------------------------------------------- 批 4：checkout / merge ----

/// 索引中未解决的冲突文件清单（升序去重）。
fn conflict_paths(repo: &git2::Repository) -> Result<Vec<String>, String> {
    let index = repo.index().map_err(|e| fail("open index", &e))?;
    if !index.has_conflicts() {
        return Ok(Vec::new());
    }
    let mut paths: Vec<String> = Vec::new();
    let conflicts = index
        .conflicts()
        .map_err(|e| fail("list merge conflicts", &e))?;
    for entry in conflicts {
        let entry = entry.map_err(|e| fail("read merge conflict", &e))?;
        let path = entry
            .our
            .as_ref()
            .or(entry.their.as_ref())
            .or(entry.ancestor.as_ref())
            .map(|entry| String::from_utf8_lossy(&entry.path).to_string());
        if let Some(path) = path {
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    paths.sort();
    Ok(paths)
}

fn conflict_error(context: &str, conflicts: &[String], guidance: &str) -> String {
    if conflicts.is_empty() {
        // 少数路径（如「检出会覆盖本地修改」）libgit2 不逐条给出路径：
        // 不输出 "0 unresolved conflict(s)"，改给兜底句。
        return format!(
            "{} conflicts prevent this operation (no per-path detail was reported).\n{}",
            context, guidance
        );
    }
    let list: String = conflicts
        .iter()
        .map(|path| format!("  {}\n", path))
        .collect();
    format!(
        "{} {} unresolved conflict(s):\n{}{}",
        context,
        conflicts.len(),
        list,
        guidance
    )
}

const MERGE_GUIDANCE: &str =
    "Resolve the files, stage them with action=\"add\", then finish with action=\"commit\" \
     (or action=\"merge\" sub_action=\"continue\"); use action=\"merge\" sub_action=\"abort\" to roll back.";

fn no_merge_in_progress() -> String {
    "No merge in progress (MERGE_HEAD not found); nothing to continue or abort.".to_string()
}

/// 工作树中将被写入/遍历的目录若已是符号链接（含 Windows 联接）且解析到工作树
/// 之外，直接拒绝——仓库内容驱动的写入面不经过入参路径校验，必须在此拦截
/// 「前导路径符号链接穿越」（libgit2 本身无 git 等价防护）。
pub(super) fn guard_worktree_directories(
    repo: &git2::Repository,
    tree: &git2::Tree<'_>,
) -> Result<(), String> {
    let Some(workdir) = repo.workdir() else {
        return Ok(());
    };
    let root = workdir.canonicalize().map_err(|e| {
        format!(
            "Failed to resolve working tree '{}': {}",
            workdir.display(),
            e
        )
    })?;

    let mut dirs: Vec<String> = Vec::new();
    tree.walk(git2::TreeWalkMode::PreOrder, |parent, entry| {
        if entry.kind() == Some(git2::ObjectType::Tree) {
            let path = format!("{}{}", parent, entry.name().unwrap_or(""));
            if !dirs.contains(&path) {
                dirs.push(path);
            }
        }
        git2::TreeWalkResult::Ok
    })
    .map_err(|e| fail("scan checkout tree", &e))?;

    for dir in dirs {
        let candidate = root.join(&dir);
        let Ok(metadata) = std::fs::symlink_metadata(&candidate) else {
            continue;
        };
        if !is_reparse_point(&metadata) {
            continue;
        }
        let resolved = candidate.canonicalize().map_err(|e| {
            format!(
                "Access denied: '{}' is a symbolic link that cannot be resolved: {}",
                candidate.display(),
                e
            )
        })?;
        if !resolved.starts_with(&root) {
            return Err(format!(
                "Access denied: refusing to write through '{}', a symbolic link pointing outside the working tree '{}'.",
                candidate.display(),
                root.display()
            ));
        }
    }
    Ok(())
}

/// 符号链接/联接判定：Windows 上联接（junction）不是 `is_symlink`，但带
/// reparse 属性——两者都按链接处理。
fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

/// 检出冲突时收集实际会覆盖的路径（回调在写盘前触发）。
fn checkout_with_guard(
    repo: &git2::Repository,
    object: &git2::Object<'_>,
    force: bool,
) -> Result<(), String> {
    let mut conflicts: Vec<String> = Vec::new();
    let result = {
        let mut builder = git2::build::CheckoutBuilder::new();
        if force {
            builder.force();
        } else {
            builder.safe();
        }
        builder.notify_on(git2::CheckoutNotificationType::CONFLICT);
        builder.notify(|_kind, path, _a, _b, _c| {
            if let Some(path) = path {
                let text = path.display().to_string();
                if !conflicts.contains(&text) {
                    conflicts.push(text);
                }
            }
            true
        });
        repo.checkout_tree(object, Some(&mut builder))
    };
    result.map_err(|e| {
        if e.code() == git2::ErrorCode::Conflict {
            conflict_error(
                "Checkout",
                &conflicts,
                "Commit, stash, or discard the local changes first; pass force=true to overwrite them (destructive).",
            )
        } else {
            fail("check out", &e)
        }
    })
}

fn checkout(repo: &git2::Repository, params: &GitOpsParams) -> Result<String, String> {
    let target = params
        .target
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or("Missing 'target' for action 'checkout'.")?;
    let force = params.force.unwrap_or(false);

    if params.create.unwrap_or(false) {
        let start = params.start_point.as_deref().unwrap_or("HEAD");
        let commit = find_commit(repo, start)?;
        repo.branch(target, &commit, false).map_err(|e| {
            if e.code() == git2::ErrorCode::Exists {
                format!("Branch '{}' already exists.", target)
            } else {
                fail("create branch", &e)
            }
        })?;
    }

    let (object, reference) = repo
        .revparse_ext(target)
        .map_err(|_| format!("Branch or revision '{}' not found.", target))?;
    let tree = object
        .peel_to_tree()
        .map_err(|_| format!("Revision '{}' does not point to a tree.", target))?;
    guard_worktree_directories(repo, &tree)?;
    checkout_with_guard(repo, &object, force)?;

    match reference {
        Some(reference) => {
            let name = reference
                .name()
                .map_err(|e| fail("read reference name", &e))?
                .to_string();
            repo.set_head(&name).map_err(|e| fail("move HEAD", &e))?;
            Ok(format!(
                "Switched to '{}' ({}).\n",
                name,
                short_oid(object.id())
            ))
        }
        None => {
            repo.set_head_detached(object.id())
                .map_err(|e| fail("detach HEAD", &e))?;
            Ok(format!(
                "HEAD is now detached at {}.\n",
                short_oid(object.id())
            ))
        }
    }
}

/// 以 [HEAD, MERGE_HEAD…] 双亲提交当前索引，并清理合并状态。
fn commit_merge_index(
    repo: &git2::Repository,
    params: &GitOpsParams,
    message: &str,
) -> Result<String, String> {
    let conflicts = conflict_paths(repo)?;
    if !conflicts.is_empty() {
        return Err(conflict_error("Merge", &conflicts, MERGE_GUIDANCE));
    }
    let mut index = repo.index().map_err(|e| fail("open index", &e))?;
    let tree_id = index
        .write_tree()
        .map_err(|e| fail("write staged tree", &e))?;
    let tree = repo
        .find_tree(tree_id)
        .map_err(|e| fail("read staged tree", &e))?;
    let head = repo
        .head()
        .map_err(|e| fail("resolve HEAD", &e))?
        .peel_to_commit()
        .map_err(|e| fail("resolve HEAD commit", &e))?;
    let merge_parents = merge_head_commits(repo)?;
    if merge_parents.is_empty() {
        return Err(no_merge_in_progress());
    }
    let (name, email) = resolve_identity(repo, params)?;
    let signature =
        git2::Signature::now(&name, &email).map_err(|e| fail("create signature", &e))?;

    let mut parents: Vec<&git2::Commit<'_>> = vec![&head];
    for parent in merge_parents.iter() {
        parents.push(parent);
    }
    let oid = repo
        .commit(
            Some("HEAD"),
            &signature,
            &signature,
            message,
            &tree,
            &parents,
        )
        .map_err(|e| fail("create merge commit", &e))?;
    repo.cleanup_state()
        .map_err(|e| fail("clean up merge state", &e))?;

    let parent_list = parents
        .iter()
        .map(|parent| short_oid(parent.id()))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(format!(
        "Merge commit {} created ({} file(s) changed)\nParents: {}\n",
        oid,
        commit_change_count(repo, oid)?,
        parent_list
    ))
}

fn default_merge_message(repo: &git2::Repository, rev: &str) -> String {
    let branch = repo
        .head()
        .ok()
        .and_then(|head| head.shorthand().ok().map(|name| name.to_string()))
        .unwrap_or_else(|| "HEAD".to_string());
    // 合并提交消息会持久化：rev 若来自匿名远程 URL（pull 传 label），userinfo 必须脱敏。
    format!("Merge '{}' into {}", redact_url_userinfo(rev), branch)
}

fn merge(repo: &mut git2::Repository, params: &GitOpsParams) -> Result<String, String> {
    // 批 4 的公开入口只服务 start/continue/abort 三种子操作。
    let sub_action = params
        .sub_action
        .as_deref()
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "start".to_string());
    if params.abort.unwrap_or(false) && sub_action == "start" {
        return merge_abort(repo);
    }
    match sub_action.as_str() {
        "start" => merge_start(repo, params),
        "continue" => {
            let conflicts = conflict_paths(repo)?;
            if !conflicts.is_empty() {
                return Err(conflict_error("Merge", &conflicts, MERGE_GUIDANCE));
            }
            if merge_head_commits(repo)?.is_empty() {
                return Err(no_merge_in_progress());
            }
            let message = params
                .message
                .clone()
                .unwrap_or_else(|| "Merge commit".to_string());
            commit_merge_index(repo, params, &message)
        }
        "abort" => merge_abort(repo),
        other => Err(format!(
            "Invalid sub_action '{}' for merge. Use start (default), continue, or abort.",
            other
        )),
    }
}

fn merge_start(repo: &git2::Repository, params: &GitOpsParams) -> Result<String, String> {
    let rev = params
        .rev
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .ok_or("Missing 'rev' for action 'merge'.")?;
    let target = find_commit(repo, rev)?;
    merge_commit_into(repo, params, &target, params.no_ff.unwrap_or(false), rev)
}

/// 把 `target` 合并进 HEAD（merge 与 pull 共用）：up-to-date / 快进 / 正常合并
/// （无冲突即自动提交，冲突保留 MERGE_HEAD 供 commit/continue 收尾）。
pub(crate) fn merge_commit_into(
    repo: &git2::Repository,
    params: &GitOpsParams,
    target: &git2::Commit<'_>,
    no_ff: bool,
    rev_label: &str,
) -> Result<String, String> {
    if !merge_head_commits(repo)?.is_empty() {
        return Err(
            "A merge is already in progress; finish it with action=\"commit\" / \
             action=\"merge\" sub_action=\"continue\", or roll back with sub_action=\"abort\"."
                .to_string(),
        );
    }
    let head = repo
        .head()
        .map_err(|e| fail("resolve HEAD", &e))?
        .peel_to_commit()
        .map_err(|e| fail("resolve HEAD commit", &e))?;

    let annotated = repo
        .find_annotated_commit(target.id())
        .map_err(|e| fail("prepare merge", &e))?;
    let (analysis, _preference) = repo
        .merge_analysis(&[&annotated])
        .map_err(|e| fail("analyze merge", &e))?;

    if analysis.is_up_to_date() {
        return Ok("Already up to date.\n".to_string());
    }

    // 前导路径符号链接护栏：ours 与 theirs 的目录集合都覆盖（合并结果可能写两者）。
    let head_tree = head.tree().map_err(|e| fail("read HEAD tree", &e))?;
    let target_tree = target.tree().map_err(|e| fail("read target tree", &e))?;
    guard_worktree_directories(repo, &head_tree)?;
    guard_worktree_directories(repo, &target_tree)?;

    if analysis.is_fast_forward() && !no_ff {
        // HEAD 必须仍指向分支（分离 HEAD 无法快进）；`repo.head()` 返回的是解析后的
        // 直接引用，符号目标要从 HEAD 引用本身读取。
        let head_reference = repo
            .find_reference("HEAD")
            .map_err(|e| fail("resolve HEAD", &e))?;
        let refname = head_reference
            .symbolic_target()
            .map_err(|e| fail("read HEAD", &e))?
            .map(|target| target.to_string())
            .ok_or("Cannot fast-forward a detached HEAD; check out a branch first.")?;
        checkout_with_guard(repo, target.as_object(), false)?;
        repo.reference(&refname, target.id(), true, "merge: fast-forward")
            .map_err(|e| fail("update branch", &e))?;
        return Ok(format!(
            "Fast-forward to {} ({}).\n",
            short_oid(target.id()),
            target.summary().ok().flatten().unwrap_or("")
        ));
    }

    let mut merge_options = git2::MergeOptions::new();
    let mut checkout_options = git2::build::CheckoutBuilder::new();
    checkout_options.safe();
    repo.merge(
        &[&annotated],
        Some(&mut merge_options),
        Some(&mut checkout_options),
    )
    .map_err(|e| {
        if e.code() == git2::ErrorCode::Conflict {
            format!(
                "Merge stopped: local changes would be overwritten. Commit or stash them \
                 (or use action=\"checkout\" force=true), then retry: {}",
                sanitize_git_error(e.message())
            )
        } else {
            fail("merge", &e)
        }
    })?;

    let conflicts = conflict_paths(repo)?;
    if !conflicts.is_empty() {
        return Err(conflict_error("Merge", &conflicts, MERGE_GUIDANCE));
    }
    let message = params
        .message
        .clone()
        .unwrap_or_else(|| default_merge_message(repo, rev_label));
    commit_merge_index(repo, params, &message)
}

fn merge_abort(repo: &git2::Repository) -> Result<String, String> {
    if merge_head_commits(repo)?.is_empty() {
        return Err(no_merge_in_progress());
    }
    let head = repo
        .head()
        .map_err(|e| fail("resolve HEAD", &e))?
        .peel_to_commit()
        .map_err(|e| fail("resolve HEAD commit", &e))?;
    repo.cleanup_state()
        .map_err(|e| fail("clean up merge state", &e))?;
    // 硬回滚同样写工作树：与 reset(hard) 一致先过前导路径符号链接护栏。
    let head_tree = head.tree().map_err(|e| fail("read HEAD tree", &e))?;
    guard_worktree_directories(repo, &head_tree)?;
    // 回滚工作树与索引到 HEAD（破坏性：连同合并期间的工作树改动一并丢弃）。
    let head_object = repo
        .find_object(head.id(), Some(git2::ObjectType::Commit))
        .map_err(|e| fail("read HEAD commit", &e))?;
    repo.reset(&head_object, git2::ResetType::Hard, None)
        .map_err(|e| fail("roll back merge", &e))?;
    Ok(format!(
        "Merge aborted; working tree and index restored to {}.\n",
        short_oid(head.id())
    ))
}

// ---------------------------------------------------- 批 4：reset / stash ----

fn reset(repo: &git2::Repository, params: &GitOpsParams) -> Result<String, String> {
    let rev = params
        .rev
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .ok_or("Missing 'rev' for action 'reset'.")?;
    let mode = params
        .mode
        .as_deref()
        .map(|m| m.to_ascii_lowercase())
        .unwrap_or_else(|| "mixed".to_string());
    let reset_type = match mode.as_str() {
        "soft" => git2::ResetType::Soft,
        "mixed" => git2::ResetType::Mixed,
        "hard" => git2::ResetType::Hard,
        other => {
            return Err(format!(
                "Invalid mode '{}' for reset. Use soft, mixed (default), or hard.",
                other
            ))
        }
    };
    let commit = find_commit(repo, rev)?;
    if reset_type == git2::ResetType::Hard {
        let tree = commit.tree().map_err(|e| fail("read target tree", &e))?;
        guard_worktree_directories(repo, &tree)?;
    }
    let commit_object = repo
        .find_object(commit.id(), Some(git2::ObjectType::Commit))
        .map_err(|e| fail("read target commit", &e))?;
    repo.reset(&commit_object, reset_type, None)
        .map_err(|e| match e.code() {
            git2::ErrorCode::Unmerged => {
                "Reset (soft) is not allowed in the middle of a merge; resolve or abort it first."
                    .to_string()
            }
            _ => fail("reset", &e),
        })?;
    let note = match mode.as_str() {
        "soft" => "HEAD moved; index and working tree untouched.",
        "mixed" => "HEAD moved; index reset; working tree untouched.",
        _ => "HEAD moved; index and working tree reset (local changes discarded).",
    };
    Ok(format!(
        "Reset ({}) to {} ({}). {}.\n",
        mode,
        short_oid(commit.id()),
        commit.summary().ok().flatten().unwrap_or(""),
        note
    ))
}

/// stash 列表（index, message, oid）。
fn stash_entries(repo: &mut git2::Repository) -> Result<Vec<(usize, String, git2::Oid)>, String> {
    let mut entries = Vec::new();
    repo.stash_foreach(|index, message, oid| {
        entries.push((index, message.to_string(), *oid));
        true
    })
    .map_err(|e| fail("list stashes", &e))?;
    Ok(entries)
}

fn resolve_stash_index(
    entries: &[(usize, String, git2::Oid)],
    requested: Option<usize>,
) -> Result<usize, String> {
    let index = requested.unwrap_or(0);
    if entries.iter().any(|(entry, _, _)| *entry == index) {
        Ok(index)
    } else {
        Err(format!(
            "Stash entry {} not found (the list currently has {} entr(y/ies)).",
            index,
            entries.len()
        ))
    }
}

fn stash(repo: &mut git2::Repository, params: &GitOpsParams) -> Result<String, String> {
    let sub_action = params
        .sub_action
        .as_deref()
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "list".to_string());
    match sub_action.as_str() {
        "list" => {
            let entries = stash_entries(repo)?;
            if entries.is_empty() {
                return Ok("No stash entries.\n".to_string());
            }
            let mut out = String::new();
            for (index, message, oid) in entries {
                out.push_str(&format!("stash@{{{}}}: {} ({})\n", index, message, short_oid(oid)));
            }
            Ok(out)
        }
        "push" => {
            if params.index.unwrap_or(false) {
                return Err(
                    "index=true is only supported for stash pop/apply (reinstate the index); \
                     it is not a stash push option."
                        .to_string(),
                );
            }
            let (name, email) = resolve_identity(repo, params)?;
            let signature =
                git2::Signature::now(&name, &email).map_err(|e| fail("create signature", &e))?;
            let message = params.message.clone().unwrap_or_else(|| "WIP".to_string());
            let oid = repo
                .stash_save(&signature, &message, Some(git2::StashFlags::DEFAULT))
                .map_err(|e| match e.code() {
                    git2::ErrorCode::NotFound => {
                        "Nothing to stash: the working tree and index are clean.".to_string()
                    }
                    _ => fail("create stash", &e),
                })?;
            Ok(format!(
                "Saved working tree state to stash@{{0}} ({}).\n",
                short_oid(oid)
            ))
        }
        "apply" | "pop" => {
            let entries = stash_entries(repo)?;
            if entries.is_empty() {
                return Err(format!("No stash entries to {}.", sub_action));
            }
            let index = 0usize;
            let mut apply_options = git2::StashApplyOptions::new();
            if params.index.unwrap_or(false) {
                apply_options.reinstantiate_index();
            }
            // 不使用 libgit2 的 `stash_pop`：`git_stash_apply` 在冲突时**返回成功**
            // 并把冲突写进索引，随后 `git_stash_pop` 会无条件 drop（stash.c:1269-1281
            // 的 pop = apply + drop）。计划要求「pop 冲突不丢弃条目」，故改为
            // apply + 条件 drop（计划明确允许该形态）。
            repo.stash_apply(index, Some(&mut apply_options))
                .map_err(|e| fail("apply stash", &e))?;
            let conflicts = conflict_paths(repo)?;
            if !conflicts.is_empty() {
                let guidance = if sub_action == "pop" {
                    "The stash entry was kept; resolve the files, stage them, then drop it with sub_action=\"drop\"."
                } else {
                    "Resolve the files and stage them; the stash entry is untouched."
                };
                return Err(conflict_error(
                    &format!("Stash {}", sub_action),
                    &conflicts,
                    guidance,
                ));
            }
            if sub_action == "pop" {
                repo.stash_drop(index).map_err(|e| fail("drop stash", &e))?;
            }
            Ok(format!(
                "Applied stash@{{{}}} ({}).\n",
                index, entries[index].1
            ))
        }
        "show" => {
            let entries = stash_entries(repo)?;
            if entries.is_empty() {
                return Ok("No stash entries.\n".to_string());
            }
            let mut out = String::new();
            for (index, message, oid) in &entries {
                let stash_commit = repo
                    .find_commit(*oid)
                    .map_err(|e| fail("read stash commit", &e))?;
                out.push_str(&format!(
                    "stash@{{{}}}: {} ({})\n",
                    index,
                    message,
                    short_oid(*oid)
                ));
                out.push_str(&format!(
                    "  Author: {}\n",
                    stash_commit.author().name().unwrap_or("<unknown>")
                ));
                let parent = stash_commit.parent(0).ok();
                let parent_tree = match parent.as_ref() {
                    Some(parent) => Some(
                        parent
                            .tree()
                            .map_err(|e| fail("read stash parent tree", &e))?,
                    ),
                    None => None,
                };
                let stash_tree = stash_commit
                    .tree()
                    .map_err(|e| fail("read stash tree", &e))?;
                let diff = repo
                    .diff_tree_to_tree(parent_tree.as_ref(), Some(&stash_tree), None)
                    .map_err(|e| fail("diff stash", &e))?;
                let mut files = 0usize;
                for delta in diff.deltas() {
                    let path = delta
                        .new_file()
                        .path()
                        .or_else(|| delta.old_file().path())
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "<unknown>".to_string());
                    out.push_str(&format!("  {}\n", path));
                    files += 1;
                }
                out.push_str(&format!("  ({} file(s) changed)\n", files));
            }
            Ok(out)
        }
        "drop" => {
            let entries = stash_entries(repo)?;
            let index = resolve_stash_index(&entries, Some(0))
                .map_err(|_| "No stash entries to drop.".to_string())?;
            let message = entries[index].1.clone();
            repo.stash_drop(index).map_err(|e| fail("drop stash", &e))?;
            Ok(format!(
                "Dropped stash@{{{}}} ({}).\n",
                index, message
            ))
        }
        other => Err(format!(
            "Invalid sub_action '{}' for stash. Use list (default), push, pop, apply, show, or drop.",
            other
        )),
    }
}

/// commit / 附注 tag 的身份：参数覆写 > 仓库与全局配置；两者皆缺时明确报错。
fn resolve_identity(
    repo: &git2::Repository,
    params: &GitOpsParams,
) -> Result<(String, String), String> {
    let config = repo.config().ok();
    let name = params
        .author_name
        .clone()
        .filter(|n| !n.trim().is_empty())
        .or_else(|| {
            config
                .as_ref()
                .and_then(|c| c.get_string("user.name").ok())
                .filter(|n| !n.trim().is_empty())
        });
    let email = params
        .author_email
        .clone()
        .filter(|e| !e.trim().is_empty())
        .or_else(|| {
            config
                .as_ref()
                .and_then(|c| c.get_string("user.email").ok())
                .filter(|e| !e.trim().is_empty())
        });
    match (name, email) {
        (Some(name), Some(email)) => Ok((name, email)),
        _ => Err(
            "Git identity is not configured: pass author_name/author_email, set them with action=\"config\" (sub_action=\"set\", key user.name/user.email), or provide a global git config file."
                .to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// 读工作树文件并把行尾归一为 LF。
    ///
    /// 内置引擎与 git CLI 读同一条配置链（0.6.0 修复）：机器级 `core.autocrlf=true`（Git for Windows 常见默认）下，
    /// checkout / reset --hard / stash pop 会像 `git` 一样把 CRLF 写进工作树。内容断言归一后比较，
    /// 而不把宿主的行尾策略钉死在断言里。
    fn read_worktree_normalized(path: &Path) -> String {
        std::fs::read_to_string(path)
            .expect("worktree file readable")
            .replace("\r\n", "\n")
    }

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

    fn run_write(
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
        crate::mcp::tools::git_libgit2::execute(action, &params, dir)
    }

    #[test]
    fn test_init_create_reinit_and_initial_branch() {
        let temp = TempDir::new().unwrap();
        let out = run_write(temp.path(), "init", |p| {
            p.repo_path = Some("repo".to_string())
        })
        .unwrap();
        assert!(out.contains("Initialized repository"), "{}", out);
        assert!(temp.path().join("repo").join(".git").exists());
        assert!(out.contains("Default branch: "), "{}", out);

        let out = run_write(temp.path(), "init", |p| {
            p.repo_path = Some("repo".to_string())
        })
        .unwrap();
        assert!(out.contains("Reinitialized"), "{}", out);

        let out = run_write(temp.path(), "init", |p| {
            p.repo_path = Some("repo2".to_string());
            p.initial_branch = Some("trunk".to_string());
        })
        .unwrap();
        assert!(out.contains("Default branch: trunk"), "{}", out);
    }

    #[test]
    fn test_init_outside_working_dir_rejected() {
        let outer = TempDir::new().unwrap();
        let working = TempDir::new().unwrap();
        let err = run_write(working.path(), "init", |p| {
            p.repo_path = Some(outer.path().to_string_lossy().to_string())
        })
        .unwrap_err();
        assert!(err.contains("Access denied"), "{}", err);
    }

    #[test]
    fn test_add_paths_then_all_and_summary() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "one\n", "init");

        std::fs::write(temp.path().join("a.txt"), "one changed\n").unwrap();
        std::fs::write(temp.path().join("b.txt"), "new\n").unwrap();

        let out = run_write(temp.path(), "add", |p| {
            p.paths = Some(vec!["b.txt".to_string()])
        })
        .unwrap();
        assert!(out.contains("A b.txt"), "{}", out);
        assert!(!out.contains("M a.txt"), "{}", out);

        let out = run_write(temp.path(), "add", |p| p.all = Some(true)).unwrap();
        assert!(out.contains("M a.txt"), "{}", out);
    }

    #[test]
    fn test_add_requires_paths_or_all() {
        let temp = TempDir::new().unwrap();
        let _repo = init_repo(temp.path());
        let err = run_write(temp.path(), "add", |_| {}).unwrap_err();
        assert!(err.contains("Missing 'paths'"), "{}", err);

        let err = run_write(temp.path(), "add", |p| {
            p.paths = Some(vec!["missing.txt".to_string()])
        })
        .unwrap_err();
        assert!(err.contains("did not match any files"), "{}", err);
    }

    #[test]
    fn test_add_path_outside_repository_rejected() {
        let temp = TempDir::new().unwrap();
        let work = temp.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let repo_dir = work.join("repo");
        let repo = init_repo(&repo_dir);
        commit_file(&repo, &repo_dir, "a.txt", "one\n", "init");
        std::fs::write(work.join("escape.txt"), "secret\n").unwrap();

        let err = run_write(&repo_dir, "add", |p| {
            p.paths = Some(vec!["../escape.txt".to_string()])
        })
        .unwrap_err();
        assert!(
            err.contains("Access denied") || err.contains("outside"),
            "{}",
            err
        );
    }

    #[test]
    fn test_write_repo_path_outside_working_dir_rejected() {
        let temp = TempDir::new().unwrap();
        let repo_dir = temp.path().join("repo");
        let repo = init_repo(&repo_dir);
        commit_file(&repo, &repo_dir, "a.txt", "one\n", "init");
        std::fs::write(repo_dir.join("a.txt"), "changed\n").unwrap();

        let other = TempDir::new().unwrap();
        let err = run_write(other.path(), "commit", |p| {
            p.repo_path = Some(repo_dir.to_string_lossy().to_string());
            p.message = Some("nope".to_string());
        })
        .unwrap_err();
        assert!(err.contains("Access denied"), "{}", err);
    }

    #[test]
    fn test_commit_flow_and_empty_guards() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "one\n", "init");
        std::fs::write(temp.path().join("a.txt"), "two\n").unwrap();

        let err = run_write(temp.path(), "commit", |p| {
            p.message = Some("noop".to_string())
        })
        .unwrap_err();
        assert!(err.contains("Nothing to commit"), "{}", err);

        run_write(temp.path(), "add", |p| p.all = Some(true)).unwrap();
        let out = run_write(temp.path(), "commit", |p| {
            p.message = Some("second".to_string())
        })
        .unwrap();
        assert!(out.contains("Committed "), "{}", out);
        assert!(out.contains("1 file(s) changed"), "{}", out);

        let err = run_write(temp.path(), "commit", |p| {
            p.message = Some("   ".to_string())
        })
        .unwrap_err();
        assert!(err.contains("Missing 'message'"), "{}", err);
    }

    #[test]
    fn test_commit_all_stages_tracked_changes() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "one\n", "init");
        commit_file(&repo, temp.path(), "b.txt", "one\n", "add b");
        std::fs::write(temp.path().join("a.txt"), "two\n").unwrap();
        std::fs::remove_file(temp.path().join("b.txt")).unwrap();

        let out = run_write(temp.path(), "commit", |p| {
            p.message = Some("both".to_string());
            p.all = Some(true);
        })
        .unwrap();
        assert!(out.contains("2 file(s) changed"), "{}", out);
    }

    #[test]
    fn test_commit_identity_override_and_missing_identity() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "one\n", "init");
        std::fs::write(temp.path().join("a.txt"), "two\n").unwrap();

        let out = run_write(temp.path(), "commit", |p| {
            p.message = Some("second".to_string());
            p.all = Some(true);
            p.author_name = Some("Override User".to_string());
            p.author_email = Some("override@example.com".to_string());
        })
        .unwrap();
        assert!(out.contains("Committed "), "{}", out);
        let head = repo.head().unwrap().peel_to_commit().unwrap();
        assert_eq!(head.author().name().unwrap(), "Override User");
        assert_eq!(head.author().email().unwrap(), "override@example.com");

        // 仓库级身份被空白值遮蔽 → 明确报错，与全局配置是否存在无关
        {
            let mut config = repo.config().unwrap();
            config.set_str("user.name", "").unwrap();
            config.set_str("user.email", "").unwrap();
        }
        std::fs::write(temp.path().join("a.txt"), "three\n").unwrap();
        let err = run_write(temp.path(), "commit", |p| {
            p.message = Some("third".to_string());
            p.all = Some(true);
        })
        .unwrap_err();
        assert!(err.contains("identity"), "{}", err);
    }

    #[test]
    fn test_commit_merge_state_dual_parents_and_cleanup() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        let base = commit_file(&repo, temp.path(), "a.txt", "one\n", "init");

        // 另一分支上的独立提交（模拟 merge 进行中）
        std::fs::write(temp.path().join("b.txt"), "side\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("b.txt")).unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let signature = git2::Signature::now("Test User", "test@example.com").unwrap();
        let base_commit = repo.find_commit(base).unwrap();
        let side = repo
            .commit(
                Some("refs/heads/side"),
                &signature,
                &signature,
                "side",
                &tree,
                &[&base_commit],
            )
            .unwrap();

        std::fs::write(repo.path().join("MERGE_HEAD"), format!("{}\n", side)).unwrap();
        assert_eq!(repo.state(), git2::RepositoryState::Merge);

        let out = run_write(temp.path(), "commit", |p| {
            p.message = Some("merge side".to_string())
        })
        .unwrap();
        assert!(out.contains("Merge commit with parents:"), "{}", out);

        let head = repo.head().unwrap().peel_to_commit().unwrap();
        assert_eq!(head.parent_count(), 2, "{}", out);
        assert_eq!(repo.state(), git2::RepositoryState::Clean);
        assert!(!repo.path().join("MERGE_HEAD").exists());
    }

    #[test]
    fn test_branch_create_delete_and_guards() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "one\n", "init");
        let current = repo.head().unwrap().shorthand().unwrap().to_string();

        let out = run_write(temp.path(), "branch", |p| {
            p.name = Some("feature".to_string());
            p.create = Some(true);
        })
        .unwrap();
        assert!(out.contains("Created branch 'feature'"), "{}", out);

        let err = run_write(temp.path(), "branch", |p| {
            p.name = Some("feature".to_string());
            p.create = Some(true);
        })
        .unwrap_err();
        assert!(err.contains("already exists"), "{}", err);

        let out = run_write(temp.path(), "branch", |p| {
            p.name = Some("feature".to_string());
            p.create = Some(true);
            p.force = Some(true);
        })
        .unwrap();
        assert!(out.contains("Created branch 'feature'"), "{}", out);

        let err = run_write(temp.path(), "branch", |p| {
            p.name = Some(current.clone());
            p.delete = Some(true);
        })
        .unwrap_err();
        assert!(err.contains("Cannot delete the current branch"), "{}", err);

        let out = run_write(temp.path(), "branch", |p| {
            p.name = Some("feature".to_string());
            p.delete = Some(true);
        })
        .unwrap();
        assert!(out.contains("Deleted branch 'feature'"), "{}", out);

        let err = run_write(temp.path(), "branch", |p| {
            p.name = Some("ghost".to_string());
            p.delete = Some(true);
        })
        .unwrap_err();
        assert!(err.contains("not found"), "{}", err);
    }

    #[test]
    fn test_tag_create_annotate_delete() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "one\n", "init");

        let out = run_write(temp.path(), "tag", |p| p.name = Some("v1.0.0".to_string())).unwrap();
        assert!(out.contains("Created tag 'v1.0.0'"), "{}", out);

        let listed = crate::mcp::tools::git_libgit2::execute(
            "tag",
            &GitOpsParams {
                repo_path: Some(temp.path().to_string_lossy().to_string()),
                action: "tag".to_string(),
                ..Default::default()
            },
            temp.path(),
        )
        .unwrap();
        assert!(listed.contains("v1.0.0"), "{}", listed);

        let out = run_write(temp.path(), "tag", |p| {
            p.name = Some("v2.0.0".to_string());
            p.message = Some("release 2".to_string());
        })
        .unwrap();
        assert!(out.contains("annotated tag 'v2.0.0'"), "{}", out);

        let err =
            run_write(temp.path(), "tag", |p| p.name = Some("v2.0.0".to_string())).unwrap_err();
        assert!(err.contains("already exists"), "{}", err);

        let out = run_write(temp.path(), "tag", |p| {
            p.name = Some("v2.0.0".to_string());
            p.message = Some("release 2 again".to_string());
            p.force = Some(true);
        })
        .unwrap();
        assert!(out.contains("annotated tag 'v2.0.0'"), "{}", out);

        let out = run_write(temp.path(), "tag", |p| {
            p.name = Some("v1.0.0".to_string());
            p.delete = Some(true);
        })
        .unwrap();
        assert!(out.contains("Deleted tag 'v1.0.0'"), "{}", out);

        let err = run_write(temp.path(), "tag", |p| {
            p.name = Some("ghost".to_string());
            p.delete = Some(true);
        })
        .unwrap_err();
        assert!(err.contains("not found"), "{}", err);
    }

    #[test]
    fn test_config_whitelist_and_control_chars() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());

        let out = run_write(temp.path(), "config", |p| {
            p.sub_action = Some("set".to_string());
            p.key = Some("user.name".to_string());
            p.value = Some("Config User".to_string());
        })
        .unwrap();
        assert!(out.contains("Set user.name=Config User"), "{}", out);

        let out = run_write(temp.path(), "config", |p| {
            p.key = Some("user.name".to_string())
        })
        .unwrap();
        assert!(out.contains("user.name=Config User"), "{}", out);

        {
            let mut config = repo.config().unwrap();
            config.set_str("core.autocrlf", "input").unwrap();
        }
        let out = run_write(temp.path(), "config", |p| {
            p.key = Some("core.autocrlf".to_string())
        })
        .unwrap();
        assert!(out.contains("core.autocrlf=input"), "{}", out);

        let err = run_write(temp.path(), "config", |p| {
            p.sub_action = Some("set".to_string());
            p.key = Some("core.autocrlf".to_string());
            p.value = Some("true".to_string());
        })
        .unwrap_err();
        assert!(err.contains("not writable"), "{}", err);

        let err = run_write(temp.path(), "config", |p| {
            p.key = Some("core.editor".to_string())
        })
        .unwrap_err();
        assert!(err.contains("not readable"), "{}", err);

        let err = run_write(temp.path(), "config", |p| {
            p.sub_action = Some("set".to_string());
            p.key = Some("user.email".to_string());
            p.value = Some("bad\nvalue".to_string());
        })
        .unwrap_err();
        assert!(err.contains("control characters"), "{}", err);

        let err = run_write(temp.path(), "config", |p| {
            p.sub_action = Some("bogus".to_string());
            p.key = Some("user.name".to_string());
        })
        .unwrap_err();
        assert!(err.contains("Invalid sub_action"), "{}", err);
    }

    /// P1（修正轮）：合并提交消息的 rev label 也脱敏（消息会持久化进仓库历史）。
    #[test]
    fn test_default_merge_message_redacts_userinfo() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "one\n", "init");

        let message =
            default_merge_message(&repo, "https://user:secret-token@example.com/repo.git");
        assert!(!message.contains("secret-token"), "{}", message);
        assert!(message.contains("[REDACTED]@example.com"), "{}", message);

        let plain = default_merge_message(&repo, "feature");
        assert!(plain.contains("'feature'"), "{}", plain);
    }

    /// P1（修正轮）字节级证据：`merge_commit_into` 自动产生的合并提交，其消息
    /// 来自 rev label；label 为含 userinfo 的 URL 时，token 绝不能进入持久化的
    /// 提交消息（模拟 pull 的匿名远程 label 路径）。
    #[test]
    fn test_merge_commit_message_never_persists_userinfo() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "base\n", "init");
        let main_branch = repo.head().unwrap().shorthand().ok().unwrap().to_string();

        // main 侧提交 b.txt
        std::fs::write(temp.path().join("b.txt"), "b\n").unwrap();
        run_write(temp.path(), "add", |p| p.all = Some(true)).unwrap();
        run_write(temp.path(), "commit", |p| {
            p.message = Some("main side".to_string())
        })
        .unwrap();
        // feature 从 base 分出提交 c.txt
        run_write(temp.path(), "branch", |p| {
            p.name = Some("feature".to_string());
            p.create = Some(true);
            p.start_point = Some("HEAD~1".to_string());
        })
        .unwrap();
        run_write(temp.path(), "checkout", |p| {
            p.target = Some("feature".to_string())
        })
        .unwrap();
        std::fs::write(temp.path().join("c.txt"), "c\n").unwrap();
        run_write(temp.path(), "add", |p| p.all = Some(true)).unwrap();
        run_write(temp.path(), "commit", |p| {
            p.message = Some("feature side".to_string())
        })
        .unwrap();
        run_write(temp.path(), "checkout", |p| p.target = Some(main_branch)).unwrap();

        let feature = repo
            .find_branch("feature", git2::BranchType::Local)
            .unwrap()
            .get()
            .target()
            .unwrap();
        let target = repo.find_commit(feature).unwrap();
        let params = GitOpsParams {
            repo_path: Some(temp.path().to_string_lossy().to_string()),
            action: "merge".to_string(),
            ..Default::default()
        };
        let out = merge_commit_into(
            &repo,
            &params,
            &target,
            false,
            "https://user:secret-token@example.com/repo.git",
        )
        .unwrap();
        assert!(out.contains("Merge commit"), "{}", out);

        let head = repo.head().unwrap().peel_to_commit().unwrap();
        let message = String::from_utf8_lossy(head.message_bytes()).to_string();
        eprintln!("[P1-EVIDENCE] merge commit message bytes: {:?}", message);
        assert!(!message.contains("secret-token"), "{}", message);
        assert!(message.contains("[REDACTED]@example.com"), "{}", message);
    }

    #[test]
    fn test_write_options_rejected() {
        let temp = TempDir::new().unwrap();
        let _repo = init_repo(temp.path());
        let err = run_write(temp.path(), "add", |p| {
            p.all = Some(true);
            p.options = Some(vec!["--verbose".to_string()]);
        })
        .unwrap_err();
        assert!(err.contains("requires engine=\"system\""), "{}", err);
    }

    // ------------------------------------------------ 批 4：checkout/merge ---

    /// 用 tree/blob 直接构造提交（不依赖工作树状态），便于建分叉历史。
    fn make_commit(
        repo: &git2::Repository,
        tree: git2::Oid,
        message: &str,
        parents: &[git2::Oid],
        update_ref: Option<&str>,
    ) -> git2::Oid {
        let tree = repo.find_tree(tree).unwrap();
        let parent_commits: Vec<git2::Commit<'_>> = parents
            .iter()
            .map(|id| repo.find_commit(*id).unwrap())
            .collect();
        let parent_refs: Vec<&git2::Commit<'_>> = parent_commits.iter().collect();
        let signature = git2::Signature::now("Test User", "test@example.com").unwrap();
        repo.commit(
            update_ref,
            &signature,
            &signature,
            message,
            &tree,
            &parent_refs,
        )
        .unwrap()
    }

    fn tree_of(repo: &git2::Repository, entries: &[(&str, git2::Oid, i32)]) -> git2::Oid {
        let mut builder = repo.treebuilder(None).unwrap();
        for (name, oid, mode) in entries {
            builder.insert(*name, *oid, *mode).unwrap();
        }
        builder.write().unwrap()
    }

    fn file_tree(repo: &git2::Repository, name: &str, content: &str) -> git2::Oid {
        let blob = repo.blob(content.as_bytes()).unwrap();
        tree_of(repo, &[(name, blob, 0o100644)])
    }

    #[test]
    fn test_checkout_create_switch_and_detached() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        let base = commit_file(&repo, temp.path(), "a.txt", "one\n", "init");

        let out = run_write(temp.path(), "checkout", |p| {
            p.target = Some("feature".to_string());
            p.create = Some(true);
        })
        .unwrap();
        assert!(out.contains("Switched to 'refs/heads/feature'"), "{}", out);
        assert_eq!(
            repo.head().unwrap().shorthand().ok(),
            Some("feature"),
            "{}",
            out
        );

        // 显式 revision → 分离 HEAD
        let out = run_write(temp.path(), "checkout", |p| {
            p.target = Some(short_oid(base))
        })
        .unwrap();
        assert!(out.contains("detached"), "{}", out);
        assert!(!repo.head().unwrap().is_branch(), "{}", out);

        // 不存在的目标
        let err = run_write(temp.path(), "checkout", |p| {
            p.target = Some("ghost".to_string())
        })
        .unwrap_err();
        assert!(err.contains("not found"), "{}", err);
    }

    #[test]
    fn test_checkout_conflict_and_force() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        let base = commit_file(&repo, temp.path(), "a.txt", "one\n", "init");
        let other = make_commit(
            &repo,
            file_tree(&repo, "a.txt", "two\n"),
            "other",
            &[base],
            Some("refs/heads/other"),
        );
        assert_ne!(base, other);

        std::fs::write(temp.path().join("a.txt"), "local change\n").unwrap();
        let err = run_write(temp.path(), "checkout", |p| {
            p.target = Some("other".to_string())
        })
        .unwrap_err();
        assert!(err.contains("Checkout"), "{}", err);
        assert!(err.contains("a.txt"), "{}", err);
        assert!(err.contains("force=true"), "{}", err);
        // 未被覆盖：本地修改仍在，HEAD 未移动
        assert_eq!(
            read_worktree_normalized(&temp.path().join("a.txt")),
            "local change\n"
        );
        assert_eq!(repo.head().unwrap().peel_to_commit().unwrap().id(), base);

        let out = run_write(temp.path(), "checkout", |p| {
            p.target = Some("other".to_string());
            p.force = Some(true);
        })
        .unwrap();
        assert!(out.contains("Switched to"), "{}", out);
        assert_eq!(
            read_worktree_normalized(&temp.path().join("a.txt")),
            "two\n"
        );
    }

    #[test]
    fn test_merge_fast_forward_and_no_ff() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        let base = commit_file(&repo, temp.path(), "a.txt", "one\n", "init");
        let main_branch = repo.head().unwrap().shorthand().ok().unwrap().to_string();

        // feature 分支上推进一个提交（走 add/commit，工作树与 HEAD 保持一致）
        run_write(temp.path(), "branch", |p| {
            p.name = Some("feature".to_string());
            p.create = Some(true);
        })
        .unwrap();
        run_write(temp.path(), "checkout", |p| {
            p.target = Some("feature".to_string())
        })
        .unwrap();
        std::fs::write(temp.path().join("a.txt"), "two\n").unwrap();
        run_write(temp.path(), "commit", |p| {
            p.message = Some("feature".to_string());
            p.all = Some(true);
        })
        .unwrap();
        let feature_tip = repo.head().unwrap().peel_to_commit().unwrap().id();
        run_write(temp.path(), "checkout", |p| p.target = Some(main_branch)).unwrap();

        let out = run_write(temp.path(), "merge", |p| {
            p.rev = Some("feature".to_string())
        })
        .unwrap();
        assert!(out.contains("Fast-forward"), "{}", out);
        assert_eq!(
            repo.head().unwrap().peel_to_commit().unwrap().id(),
            feature_tip
        );

        // 回退后用 no_ff 强制合并提交
        run_write(temp.path(), "reset", |p| {
            p.rev = Some(short_oid(base));
            p.mode = Some("hard".to_string());
        })
        .unwrap();
        let out = run_write(temp.path(), "merge", |p| {
            p.rev = Some("feature".to_string());
            p.no_ff = Some(true);
        })
        .unwrap();
        assert!(out.contains("Merge commit"), "{}", out);
        assert_eq!(
            repo.head()
                .unwrap()
                .peel_to_commit()
                .unwrap()
                .parent_count(),
            2,
            "{}",
            out
        );
        assert!(!repo.path().join("MERGE_HEAD").exists());
    }

    #[test]
    fn test_merge_divergent_clean_auto_commits() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "base\n", "init");
        let main_branch = repo.head().unwrap().shorthand().ok().unwrap().to_string();

        // master 侧提交 b.txt（新文件走 add，commit all 只暂存已跟踪修改）
        std::fs::write(temp.path().join("b.txt"), "b\n").unwrap();
        run_write(temp.path(), "add", |p| p.all = Some(true)).unwrap();
        run_write(temp.path(), "commit", |p| {
            p.message = Some("master side".to_string());
        })
        .unwrap();
        // feature 从 base 分出提交 c.txt
        run_write(temp.path(), "branch", |p| {
            p.name = Some("feature".to_string());
            p.create = Some(true);
            p.start_point = Some("HEAD~1".to_string());
        })
        .unwrap();
        run_write(temp.path(), "checkout", |p| {
            p.target = Some("feature".to_string())
        })
        .unwrap();
        std::fs::write(temp.path().join("c.txt"), "c\n").unwrap();
        run_write(temp.path(), "add", |p| p.all = Some(true)).unwrap();
        run_write(temp.path(), "commit", |p| {
            p.message = Some("feature side".to_string());
        })
        .unwrap();
        run_write(temp.path(), "checkout", |p| p.target = Some(main_branch)).unwrap();

        let out = run_write(temp.path(), "merge", |p| {
            p.rev = Some("feature".to_string())
        })
        .unwrap();
        assert!(out.contains("Merge commit"), "{}", out);
        let head = repo.head().unwrap().peel_to_commit().unwrap();
        assert_eq!(head.parent_count(), 2, "{}", out);
        assert!(!repo.path().join("MERGE_HEAD").exists());
        assert!(temp.path().join("c.txt").exists(), "{}", out);
        assert!(temp.path().join("b.txt").exists(), "{}", out);
    }

    #[test]
    fn test_merge_conflict_continue_and_abort() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "base\n", "init");
        let main_branch = repo.head().unwrap().shorthand().ok().unwrap().to_string();

        run_write(temp.path(), "branch", |p| {
            p.name = Some("feature".to_string());
            p.create = Some(true);
        })
        .unwrap();
        std::fs::write(temp.path().join("a.txt"), "master\n").unwrap();
        run_write(temp.path(), "commit", |p| {
            p.message = Some("master side".to_string());
            p.all = Some(true);
        })
        .unwrap();
        run_write(temp.path(), "checkout", |p| {
            p.target = Some("feature".to_string())
        })
        .unwrap();
        std::fs::write(temp.path().join("a.txt"), "feature\n").unwrap();
        run_write(temp.path(), "commit", |p| {
            p.message = Some("feature side".to_string());
            p.all = Some(true);
        })
        .unwrap();
        run_write(temp.path(), "checkout", |p| {
            p.target = Some(main_branch.clone())
        })
        .unwrap();

        let err = run_write(temp.path(), "merge", |p| {
            p.rev = Some("feature".to_string())
        })
        .unwrap_err();
        assert!(err.contains("conflict"), "{}", err);
        assert!(err.contains("a.txt"), "{}", err);
        assert!(repo.path().join("MERGE_HEAD").exists());

        // 空态入口：未解决冲突时 continue 仍拒绝
        let err = run_write(temp.path(), "merge", |p| {
            p.sub_action = Some("continue".to_string())
        })
        .unwrap_err();
        assert!(err.contains("conflict"), "{}", err);

        // 解决 → 暂存 → continue 收尾
        std::fs::write(temp.path().join("a.txt"), "resolved\n").unwrap();
        run_write(temp.path(), "add", |p| p.all = Some(true)).unwrap();
        let out = run_write(temp.path(), "merge", |p| {
            p.sub_action = Some("continue".to_string())
        })
        .unwrap();
        assert!(out.contains("Merge commit"), "{}", out);
        let head = repo.head().unwrap().peel_to_commit().unwrap();
        assert_eq!(head.parent_count(), 2, "{}", out);
        assert!(!repo.path().join("MERGE_HEAD").exists());

        // abort 场景：feature 再推进一个冲突提交
        run_write(temp.path(), "checkout", |p| {
            p.target = Some("feature".to_string())
        })
        .unwrap();
        std::fs::write(temp.path().join("a.txt"), "feature again\n").unwrap();
        run_write(temp.path(), "commit", |p| {
            p.message = Some("feature again".to_string());
            p.all = Some(true);
        })
        .unwrap();
        run_write(temp.path(), "checkout", |p| p.target = Some(main_branch)).unwrap();
        let err = run_write(temp.path(), "merge", |p| {
            p.rev = Some("feature".to_string())
        })
        .unwrap_err();
        assert!(err.contains("conflict"), "{}", err);
        assert!(repo.path().join("MERGE_HEAD").exists());

        let out = run_write(temp.path(), "merge", |p| {
            p.sub_action = Some("abort".to_string())
        })
        .unwrap();
        assert!(out.contains("Merge aborted"), "{}", out);
        assert!(!repo.path().join("MERGE_HEAD").exists());
        assert_eq!(
            read_worktree_normalized(&temp.path().join("a.txt")),
            "resolved\n"
        );
    }

    #[test]
    fn test_merge_continue_abort_without_state() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "one\n", "init");

        for sub in ["continue", "abort"] {
            let err = run_write(temp.path(), "merge", |p| {
                p.sub_action = Some(sub.to_string())
            })
            .unwrap_err();
            assert!(
                err.contains("No merge in progress (MERGE_HEAD not found)"),
                "{}: {}",
                sub,
                err
            );
        }
        // abort=true 兼容别名
        let err = run_write(temp.path(), "merge", |p| p.abort = Some(true)).unwrap_err();
        assert!(err.contains("No merge in progress"), "{}", err);
    }

    // --------------------------------------------------- 批 4：reset/stash ---

    #[test]
    fn test_reset_modes() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        let first = commit_file(&repo, temp.path(), "a.txt", "one\n", "first");
        let second = commit_file(&repo, temp.path(), "a.txt", "two\n", "second");
        assert_ne!(first, second);

        // mixed（默认）：HEAD 与索引回滚，工作树保留
        let out = run_write(temp.path(), "reset", |p| p.rev = Some(short_oid(first))).unwrap();
        assert!(out.contains("Reset (mixed)"), "{}", out);
        assert_eq!(repo.head().unwrap().peel_to_commit().unwrap().id(), first);
        assert_eq!(
            read_worktree_normalized(&temp.path().join("a.txt")),
            "two\n"
        );

        // soft：HEAD 前移，索引保持（a.txt 相对 HEAD 处于已暂存状态）
        let out = run_write(temp.path(), "reset", |p| {
            p.rev = Some(short_oid(second));
            p.mode = Some("soft".to_string());
        })
        .unwrap();
        assert!(out.contains("Reset (soft)"), "{}", out);
        assert_eq!(repo.head().unwrap().peel_to_commit().unwrap().id(), second);

        // hard：工作树一并回滚
        let out = run_write(temp.path(), "reset", |p| {
            p.rev = Some(short_oid(first));
            p.mode = Some("hard".to_string());
        })
        .unwrap();
        assert!(out.contains("Reset (hard)"), "{}", out);
        assert_eq!(
            read_worktree_normalized(&temp.path().join("a.txt")),
            "one\n"
        );

        let err = run_write(temp.path(), "reset", |p| {
            p.rev = Some(short_oid(first));
            p.mode = Some("bogus".to_string());
        })
        .unwrap_err();
        assert!(err.contains("Invalid mode"), "{}", err);
    }

    #[test]
    fn test_stash_push_list_pop_drop() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "one\n", "init");

        std::fs::write(temp.path().join("a.txt"), "modified\n").unwrap();
        let out = run_write(temp.path(), "stash", |p| {
            p.sub_action = Some("push".to_string());
            p.message = Some("wip".to_string());
        })
        .unwrap();
        assert!(
            out.contains("Saved working tree state to stash@{0}"),
            "{}",
            out
        );
        assert_eq!(
            read_worktree_normalized(&temp.path().join("a.txt")),
            "one\n"
        );

        let listed = run_write(temp.path(), "stash", |_| {}).unwrap();
        // libgit2 的 stash 消息带 "On <branch>: " 前缀（与 git 一致）
        assert!(listed.contains("stash@{0}:"), "{}", listed);
        assert!(listed.contains("wip"), "{}", listed);

        let out = run_write(temp.path(), "stash", |p| {
            p.sub_action = Some("pop".to_string())
        })
        .unwrap();
        assert!(out.contains("Applied stash@{0}"), "{}", out);
        assert_eq!(
            read_worktree_normalized(&temp.path().join("a.txt")),
            "modified\n"
        );
        let listed = run_write(temp.path(), "stash", |_| {}).unwrap();
        assert!(listed.contains("No stash entries"), "{}", listed);

        // 再 stash 一次后 drop
        std::fs::write(temp.path().join("a.txt"), "again\n").unwrap();
        run_write(temp.path(), "stash", |p| {
            p.sub_action = Some("push".to_string())
        })
        .unwrap();
        let out = run_write(temp.path(), "stash", |p| {
            p.sub_action = Some("drop".to_string())
        })
        .unwrap();
        assert!(out.contains("Dropped stash@{0}"), "{}", out);
        assert!(run_write(temp.path(), "stash", |_| {})
            .unwrap()
            .contains("No stash entries"));

        // 空栈操作与非法子操作
        let err = run_write(temp.path(), "stash", |p| {
            p.sub_action = Some("pop".to_string())
        })
        .unwrap_err();
        assert!(err.contains("No stash entries"), "{}", err);
        let err = run_write(temp.path(), "stash", |p| {
            p.sub_action = Some("bogus".to_string())
        })
        .unwrap_err();
        assert!(err.contains("Invalid sub_action"), "{}", err);
    }

    #[test]
    fn test_stash_pop_conflict_keeps_entry() {
        let temp = TempDir::new().unwrap();
        let repo = init_repo(temp.path());
        commit_file(&repo, temp.path(), "a.txt", "base\n", "init");

        std::fs::write(temp.path().join("a.txt"), "stashed\n").unwrap();
        run_write(temp.path(), "stash", |p| {
            p.sub_action = Some("push".to_string());
            p.message = Some("conflicting".to_string());
        })
        .unwrap();

        // HEAD 上推进同一文件（制造 pop 冲突）
        std::fs::write(temp.path().join("a.txt"), "committed\n").unwrap();
        run_write(temp.path(), "commit", |p| {
            p.message = Some("advance".to_string());
            p.all = Some(true);
        })
        .unwrap();

        let err = run_write(temp.path(), "stash", |p| {
            p.sub_action = Some("pop".to_string())
        })
        .unwrap_err();
        assert!(err.contains("conflict"), "{}", err);
        assert!(err.contains("kept"), "{}", err);

        // pop 冲突不丢条目
        let listed = run_write(temp.path(), "stash", |_| {}).unwrap();
        assert!(listed.contains("stash@{0}:"), "{}", listed);
        assert!(listed.contains("conflicting"), "{}", listed);

        // 解决后可手动 drop
        std::fs::write(temp.path().join("a.txt"), "resolved\n").unwrap();
        let out = run_write(temp.path(), "stash", |p| {
            p.sub_action = Some("drop".to_string())
        })
        .unwrap();
        assert!(out.contains("Dropped stash@{0}"), "{}", out);
    }

    // --------------------------- 批 4：恶意仓库（前导路径符号链接穿越，P2-4） ---

    /// 建 Windows 目录联接（无需管理员）；失败返回 false（该平台跳过断言）。
    fn create_junction(link: &Path, target: &Path) -> bool {
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    fn tree_with_link_dir(repo: &git2::Repository) -> git2::Oid {
        let x_blob = repo.blob(b"x\n").unwrap();
        let link_tree = tree_of(repo, &[("x", x_blob, 0o100644)]);
        let a_blob = repo.blob(b"one\n").unwrap();
        tree_of(
            repo,
            &[("a.txt", a_blob, 0o100644), ("link", link_tree, 0o040000)],
        )
    }

    #[test]
    fn test_checkout_refuses_symlinked_directory_escape() {
        let temp = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let repo_dir = temp.path().join("repo");
        let repo = init_repo(&repo_dir);
        let base = commit_file(&repo, &repo_dir, "a.txt", "one\n", "init");
        let target = make_commit(&repo, tree_with_link_dir(&repo), "link dir", &[base], None);

        // 工作树中的 link 是指向工作树之外的目录联接（模拟恶意仓库前置状态）
        if !create_junction(&repo_dir.join("link"), outside.path()) {
            return;
        }
        let err = run_write(&repo_dir, "checkout", |p| {
            p.target = Some(target.to_string())
        })
        .unwrap_err();
        assert!(err.contains("Access denied"), "{}", err);
        assert!(
            !outside.path().join("x").exists(),
            "checkout must not write through the junction"
        );
        // 联接本身不被破坏
        assert!(repo_dir.join("link").exists());
    }

    #[test]
    fn test_checkout_allows_symlinked_directory_inside_worktree() {
        let temp = TempDir::new().unwrap();
        let repo_dir = temp.path().join("repo");
        std::fs::create_dir_all(repo_dir.join("inner")).unwrap();
        let repo = init_repo(&repo_dir);
        let base = commit_file(&repo, &repo_dir, "a.txt", "one\n", "init");
        let target = make_commit(&repo, tree_with_link_dir(&repo), "link dir", &[base], None);

        // 指向工作树内部的联接：护栏放行（force 覆盖 safe 模式对已存在链接的拒绝）
        if !create_junction(&repo_dir.join("link"), &repo_dir.join("inner")) {
            return;
        }
        let out = run_write(&repo_dir, "checkout", |p| {
            p.target = Some(target.to_string());
            p.force = Some(true);
        })
        .unwrap();
        assert!(out.contains("HEAD is now detached"), "{}", out);
        assert!(
            repo_dir.join("link").join("x").exists(),
            "checkout through an inside-pointing link must land inside the worktree: {}",
            out
        );
    }

    // ------------------------------------- 配置视图核验（GIT_CONFIG_*） ---

    /// Restores the `GIT_CONFIG_*` process variables when the guard drops (also
    /// on panic), so a failing test cannot leak a synthetic config chain into
    /// the tests that follow.
    struct GitConfigEnvGuard {
        saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }

    impl GitConfigEnvGuard {
        fn new() -> Self {
            Self { saved: Vec::new() }
        }

        fn set(&mut self, key: &'static str, value: &std::path::Path) {
            self.saved.push((key, std::env::var_os(key)));
            std::env::set_var(key, value);
        }

        fn unset(&mut self, key: &'static str) {
            self.saved.push((key, std::env::var_os(key)));
            std::env::remove_var(key);
        }
    }

    impl Drop for GitConfigEnvGuard {
        fn drop(&mut self) {
            for (key, value) in self.saved.drain(..).rev() {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }

    /// F6-P2-1 回归：引擎不再改动进程环境。修复前 `execute` 会把
    /// `GIT_CONFIG_NOSYSTEM=1` 注入**进程环境**（此后 `Bash`/`Python` 子进程都会
    /// 继承，连带丢掉机器级 `core.autocrlf`）。本用例锁定"引擎调用不改环境变量"。
    #[test]
    fn test_engine_does_not_mutate_process_git_config_env() {
        let temp = TempDir::new().unwrap();
        let repo_dir = temp.path().join("repo");
        let _ = init_repo(&repo_dir);
        let mut guard = GitConfigEnvGuard::new();
        guard.unset("GIT_CONFIG_NOSYSTEM");

        let params = GitOpsParams {
            repo_path: Some(repo_dir.to_string_lossy().to_string()),
            action: "tag".to_string(),
            ..Default::default()
        };
        crate::mcp::tools::git_libgit2::execute("tag", &params, &repo_dir).unwrap();

        assert_eq!(
            std::env::var_os("GIT_CONFIG_NOSYSTEM"),
            None,
            "the engine must not inject a process-wide GIT_CONFIG_NOSYSTEM"
        );
    }

    /// F6-P2-1：内置引擎与 git CLI 使用**同一配置链**（系统级 + 用户级 +
    /// 仓库级）。这里用一个临时"系统级"配置文件作正对照：修复前
    /// `GIT_CONFIG_NOSYSTEM=1` 让引擎看不到它，现在必须能看到——
    /// 这正是机器级 `core.autocrlf`（Git for Windows 默认）不再被静默忽略的原因。
    #[test]
    fn test_engine_reads_the_same_config_chain_as_git() {
        let temp = TempDir::new().unwrap();
        let repo_dir = temp.path().join("repo");
        let repo = init_repo(&repo_dir);
        {
            let mut config = repo.config().unwrap();
            let _ = config.remove("user.name");
            let _ = config.remove("user.email");
        }
        let system_config = temp.path().join("system.gitconfig");
        std::fs::write(&system_config, "[user]\n\tname = SystemUser\n").unwrap();
        // 空用户级配置：隔离真实用户身份，使结果只可能来自"系统级"配置文件。
        let global_config = temp.path().join("global.gitconfig");
        std::fs::write(&global_config, "").unwrap();

        let mut guard = GitConfigEnvGuard::new();
        guard.set("GIT_CONFIG_GLOBAL", &global_config);
        guard.set("GIT_CONFIG_SYSTEM", &system_config);
        guard.unset("GIT_CONFIG_NOSYSTEM");

        let params = GitOpsParams {
            repo_path: Some(repo_dir.to_string_lossy().to_string()),
            action: "config".to_string(),
            key: Some("user.name".to_string()),
            ..Default::default()
        };
        let out = crate::mcp::tools::git_libgit2::execute("config", &params, &repo_dir).unwrap();
        assert!(
            out.contains("SystemUser"),
            "the built-in engine must read the same config chain as git: {}",
            out
        );
    }
}

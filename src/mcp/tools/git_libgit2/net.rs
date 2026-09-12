//! 内置 Git 引擎的网络操作（批 5：clone / fetch / pull / push / remote）。
//!
//! 出站校验（D6）在 `git_ops` 的异步层完成（scheme 分流 →（https）SSRF →
//! `git_allowed_hosts`，见 [`validate_remote_target`] 的调用点）；本地路径对端按
//! 「远程规范」第 2 条限制在 working_dir 内（clone 源只读、可任意本地路径）。
//! 本模块负责实际网络/配置操作与凭据注入（`auth.password` 绝不回显）。

use super::{fail, open_repo_for_write, short_oid};
use crate::mcp::tools::git_ops::{redact_url_userinfo, sanitize_git_error, GitAuth, GitOpsParams};
use crate::utils::file_utils::ensure_path_within_working_dir;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------- 目标解析 ---

/// 网络动作的目标：https URL、本地路径（含 `file://`）或无需目标（remote list）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteTarget {
    None,
    Url(String),
    LocalPath(PathBuf),
}

impl RemoteTarget {
    fn from_raw(raw: &str) -> RemoteTarget {
        let raw = raw.trim();
        if raw.contains("://") {
            RemoteTarget::Url(raw.to_string())
        } else {
            RemoteTarget::LocalPath(PathBuf::from(raw))
        }
    }
}

/// 解析动作的目标（只读本地：仓库/远程配置；不发网络）。
///
/// 供 `git_ops` 在 egress 校验前调用；fetch/pull/push 的远程名会在这里解析成
/// 实际 URL/路径（来自仓库配置）。
pub fn resolve_remote_target(
    action: &str,
    params: &GitOpsParams,
    working_dir: &Path,
) -> Result<RemoteTarget, String> {
    match action {
        "clone" | "remote" => {
            let url = required_field(params.url.as_deref(), "url", action)?;
            Ok(RemoteTarget::from_raw(url))
        }
        "fetch" | "pull" | "push" => {
            let remote = params
                .remote
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or("origin");
            if remote.contains("://") || looks_like_local_path(remote) {
                return Ok(RemoteTarget::from_raw(remote));
            }
            let repo = open_repo_for_write(params, working_dir)?;
            let found = repo.find_remote(remote).map_err(|_| {
                format!(
                    "Remote '{}' not found. Add it with action=\"remote\" (sub_action=\"add\") or pass a remote URL/local path.",
                    remote
                )
            })?;
            let url = found
                .url()
                .map_err(|e| fail("read remote url", &e))?
                .to_string();
            Ok(RemoteTarget::from_raw(&url))
        }
        _ => Ok(RemoteTarget::None),
    }
}

/// 本地路径形态判定（远程名不含路径分隔符；`..`/绝对路径/带分隔符视为路径）。
fn looks_like_local_path(raw: &str) -> bool {
    Path::new(raw).is_absolute() || raw.starts_with('.') || raw.contains('/') || raw.contains('\\')
}

fn required_field<'a>(
    value: Option<&'a str>,
    field: &str,
    action: &str,
) -> Result<&'a str, String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| format!("Missing '{}' for action '{}'.", field, action))
}

// -------------------------------------------------------------- egress 校验 ---

/// egress 校验（D6）：scheme 分流 →（https）SSRF → `git_allowed_hosts`（配置时）；
/// 本地路径按「远程规范」第 2 条：clone 源任意，其余对端须在 working_dir 内。
pub async fn validate_remote_target(
    action: &str,
    target: &RemoteTarget,
    params: &GitOpsParams,
    working_dir: &Path,
    allowed_hosts: Option<&[String]>,
) -> Result<(), String> {
    if action == "clone" {
        // clone dest 必须在 working_dir 内（写路径限制）。
        let dest = required_field(params.dest.as_deref(), "dest", "clone")?;
        ensure_path_within_working_dir(Path::new(dest), working_dir)?;
    }

    match target {
        RemoteTarget::None => Ok(()),
        RemoteTarget::Url(url) => {
            let scheme = url_scheme(url)?;
            match scheme.as_str() {
                "https" => {
                    crate::utils::http_utils::validate_url(url)
                        .await
                        .map_err(|e| format!("Remote URL rejected by the SSRF check: {}", e))?;
                    check_allowed_host(url, allowed_hosts)
                }
                "file" => {
                    let path = file_url_to_path(url)?;
                    validate_local_counterpart(action, &path, working_dir)
                }
                "http" => Err(
                    "Plain http:// remotes are not allowed (credentials would travel unencrypted). Use https://."
                        .to_string(),
                ),
                "ssh" | "git" => Err(format!(
                    "The '{}' scheme is not supported in this version. Use https:// or a local path.",
                    scheme
                )),
                other => Err(format!(
                    "Unsupported remote URL scheme '{}'. Use https:// or a local path.",
                    other
                )),
            }
        }
        RemoteTarget::LocalPath(path) => validate_local_counterpart(action, path, working_dir),
    }
}

/// 「远程规范」第 2 条：(a) clone 源只读、任意本地路径；(b)(c)(d) 其余本地对端
/// 必须落在 working_dir 内（域外拒绝 + 指引，不静默放行）。
fn validate_local_counterpart(action: &str, path: &Path, working_dir: &Path) -> Result<(), String> {
    if action == "clone" {
        return Ok(());
    }
    ensure_path_within_working_dir(path, working_dir)
        .map(|_| ())
        .map_err(|_| local_path_error(action, path, working_dir))
}

fn local_path_error(action: &str, path: &Path, working_dir: &Path) -> String {
    format!(
        "Access denied: the local remote '{}' used by '{}' is outside the working directory '{}'. \
         Use a path inside the working directory, or an https remote.",
        path.display(),
        action,
        working_dir.display()
    )
}

fn url_scheme(url: &str) -> Result<String, String> {
    url::Url::parse(url)
        .map(|parsed| parsed.scheme().to_ascii_lowercase())
        .map_err(|e| format!("Invalid remote URL '{}': {}", redact_url_userinfo(url), e))
}

fn file_url_to_path(url: &str) -> Result<PathBuf, String> {
    url::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.to_file_path().ok())
        .ok_or_else(|| format!("Invalid file:// remote URL '{}'.", redact_url_userinfo(url)))
}

/// `git_allowed_hosts`（D6）：配置后远端 host 仅允许表内；未配置 = 不额外限制。
fn check_allowed_host(url: &str, allowed_hosts: Option<&[String]>) -> Result<(), String> {
    let Some(allowed) = allowed_hosts.filter(|list| !list.is_empty()) else {
        return Ok(());
    };
    let parsed = url::Url::parse(url)
        .map_err(|e| format!("Invalid remote URL '{}': {}", redact_url_userinfo(url), e))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| format!("Remote URL '{}' has no host.", redact_url_userinfo(url)))?;
    let host_lower = host.to_ascii_lowercase();
    let port_suffix = parsed
        .port()
        .map(|port| format!(":{}", port))
        .unwrap_or_default();
    let matched = allowed.iter().any(|entry| {
        let entry = entry.trim().to_ascii_lowercase();
        entry == host_lower || entry == format!("{}{}", host_lower, port_suffix)
    });
    if matched {
        Ok(())
    } else {
        Err(format!(
            "Remote host '{}' is not in git_allowed_hosts. Add it to the list (or unset the key) to allow this remote.",
            host
        ))
    }
}

// ------------------------------------------------------------------ 凭据 ---

/// 凭据回调：显式 `auth` 优先；未提供时回落 libgit2 默认（https 无凭据会失败）。
fn credentials(
    auth: Option<&GitAuth>,
    username_from_url: Option<&str>,
    _allowed: git2::CredentialType,
) -> Result<git2::Cred, git2::Error> {
    match auth {
        Some(auth) => git2::Cred::userpass_plaintext(&auth.username, &auth.password),
        None => match username_from_url {
            Some(username) => git2::Cred::username(username),
            None => git2::Cred::default(),
        },
    }
}

// ------------------------------------------------------------------ clone ---

/// `clone`：url 为 https 或本地路径（源只读、可任意路径）；dest 必须在 working_dir 内。
pub fn clone(params: &GitOpsParams, working_dir: &Path) -> Result<String, String> {
    let url = required_field(params.url.as_deref(), "url", "clone")?;
    let dest_raw = required_field(params.dest.as_deref(), "dest", "clone")?;
    let dest = ensure_path_within_working_dir(Path::new(dest_raw), working_dir)?;
    if dest.exists() {
        let empty = std::fs::read_dir(&dest)
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(false);
        if !empty {
            return Err(format!(
                "Destination '{}' already exists and is not empty.",
                dest.display()
            ));
        }
    }

    let auth = params.auth.as_ref();
    let mut builder = git2::build::RepoBuilder::new();
    if let Some(branch) = params
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|branch| !branch.is_empty())
    {
        builder.branch(branch);
    }
    let mut callbacks = git2::RemoteCallbacks::new();
    callbacks.credentials(|_url, username, allowed| credentials(auth, username, allowed));
    let mut fetch_options = git2::FetchOptions::new();
    fetch_options.remote_callbacks(callbacks);
    builder.fetch_options(fetch_options);

    let repo = builder
        .clone(url, &dest)
        .map_err(|e| map_net_error("clone", &e))?;
    normalize_worktree_after_clone(&dest)?;

    let path = dest.canonicalize().unwrap_or(dest);
    let head = repo.head().ok().and_then(|head| {
        let name = head.shorthand().ok().map(|name| name.to_string());
        head.target().map(|oid| (name, oid))
    });
    // 展示一律用脱敏副本（URL userinfo 绝不回显）
    let display_url = redact_url_userinfo(url);
    match head {
        Some((Some(name), oid)) => Ok(format!(
            "Cloned {} into {}\nHEAD: {} ({})\n",
            display_url,
            path.display(),
            name,
            short_oid(oid)
        )),
        Some((None, oid)) => Ok(format!(
            "Cloned {} into {}\nHEAD: (detached) ({})\n",
            display_url,
            path.display(),
            short_oid(oid)
        )),
        None => Ok(format!(
            "Cloned {} into {}\nHEAD: no commits yet\n",
            display_url,
            path.display()
        )),
    }
}

/// clone 内部的检出走 libgit2 默认配置视图（`git_clone` 创建的仓库 use_env=false，
/// 会读取系统级 gitconfig——Git for Windows 常见 `core.autocrlf=true`），而本引擎的
/// 后续操作使用 `GIT_CONFIG_NOSYSTEM=1` 的视图：两者不一致会让刚克隆出的工作树在
/// 引擎视图下「未修改却 dirty」（如 CRLF 检出 vs LF 索引），后续 pull/checkout 会
/// 因「本地修改会被覆盖」而拒绝。这里用引擎视图检查一次，脏则按引擎视图重新检出
/// （全新克隆无用户改动，force 检出不丢数据；干净时零额外 IO）。
fn normalize_worktree_after_clone(dest: &Path) -> Result<(), String> {
    let repo = super::open_repository(dest).map_err(|e| fail("open cloned repository", &e))?;
    let Ok(head) = repo.head() else {
        return Ok(()); // 空远程：无 HEAD 可检出
    };
    let mut status_options = git2::StatusOptions::new();
    status_options
        .include_untracked(false)
        .include_ignored(false);
    let dirty = repo
        .statuses(Some(&mut status_options))
        .map(|statuses| {
            statuses
                .iter()
                .any(|entry| entry.status() != git2::Status::CURRENT)
        })
        .unwrap_or(false);
    if !dirty {
        return Ok(());
    }
    let tree = head
        .peel_to_tree()
        .map_err(|e| fail("read cloned tree", &e))?;
    // 与 checkout/merge/reset-hard 一致：force 检出前过前导路径符号链接护栏
    // （目标目录是全新克隆，风险低；防御纵深，仍不放行任何域外链接）。
    super::write::guard_worktree_directories(&repo, &tree)?;
    let mut builder = git2::build::CheckoutBuilder::new();
    builder.force();
    repo.checkout_tree(tree.as_object(), Some(&mut builder))
        .map_err(|e| fail("normalize cloned worktree", &e))?;
    Ok(())
}

// ------------------------------------------------- fetch / pull / push / remote ---
/// 写/网络分发（clone 之外的网络 action；仓库已由 `open_repo_for_write` 打开）。
pub fn run(
    action: &str,
    repo: &mut git2::Repository,
    params: &GitOpsParams,
    working_dir: &Path,
) -> Result<String, String> {
    match action {
        "fetch" => fetch(repo, params, working_dir),
        "pull" => pull(repo, params, working_dir),
        "push" => push(repo, params, working_dir),
        "remote" => remote(repo, params, working_dir),
        other => Err(format!(
            "Invalid git network action '{}'. Use clone, fetch, pull, push, or remote.",
            other
        )),
    }
}

/// 远程名或匿名（URL）远程。
fn open_remote<'r>(
    repo: &'r git2::Repository,
    params: &GitOpsParams,
    working_dir: &Path,
) -> Result<(git2::Remote<'r>, String), String> {
    let raw = params
        .remote
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("origin");
    check_local_counterpart("fetch/pull/push", raw, working_dir)?;
    if raw.contains("://") || looks_like_local_path(raw) {
        let remote = repo
            .remote_anonymous(raw)
            .map_err(|e| fail("create anonymous remote", &e))?;
        // 匿名远程的 label 就是用户传入的原始 URL/路径：这里做 userinfo-only 脱敏，
        // 保证后续输出与合并提交消息都不可能带上 `user:token@`（本地路径不受影响）。
        Ok((remote, redact_url_userinfo(raw)))
    } else {
        let remote = repo.find_remote(raw).map_err(|_| {
            format!(
                "Remote '{}' not found. Add it with action=\"remote\" (sub_action=\"add\") or pass a remote URL/local path.",
                raw
            )
        })?;
        // 已配置远程的实际 URL 也要按本地对端规则校验（域外本地路径拒绝）。
        let resolved = remote.url().unwrap_or("").to_string();
        check_local_counterpart("fetch/pull/push", &resolved, working_dir)?;
        Ok((remote, raw.to_string()))
    }
}

/// 本地对端的二次校验（「远程规范」第 2 条；与 `git_ops` 的 egress 校验同规则，
/// 保证直接调用引擎入口时也不放行域外路径）。裸路径、相对路径与 `file://` URL
/// 三种形态都覆盖。
fn check_local_counterpart(action: &str, raw: &str, working_dir: &Path) -> Result<(), String> {
    let path = if raw.starts_with("file://") {
        match file_url_to_path(raw) {
            Ok(path) => path,
            // 非法 file:// URL 交由 egress 前置的 URL 校验报错（此处不掩盖原因）。
            Err(_) => return Ok(()),
        }
    } else if !raw.contains("://") && looks_like_local_path(raw) {
        PathBuf::from(raw)
    } else {
        return Ok(());
    };
    ensure_path_within_working_dir(&path, working_dir)
        .map(|_| ())
        .map_err(|_| local_path_error(action, &path, working_dir))
}

fn fetch(
    repo: &mut git2::Repository,
    params: &GitOpsParams,
    working_dir: &Path,
) -> Result<String, String> {
    let anonymous = params
        .remote
        .as_deref()
        .map(|name| name.contains("://") || looks_like_local_path(name))
        .unwrap_or(false);
    let (updates, label) = fetch_remote(repo, params, working_dir)?;
    // label 已由 open_remote 做过 userinfo-only 脱敏；此处再脱敏一次是幂等的
    // 防御纵深（P1：URL userinfo 绝不出现在任何输出）。
    let label = redact_url_userinfo(&label);
    // 匿名 fetch 没有 ref 更新（结果只落 FETCH_HEAD）：以 FETCH_HEAD 条目报告实际结果。
    let updates = if anonymous {
        fetchhead_entries(repo)
    } else {
        updates
    };
    if updates.is_empty() {
        return Ok(format!(
            "Already up to date: no refs updated from '{}'.\n",
            label
        ));
    }
    let mut out = format!("Fetched from '{}':\n", label);
    for update in &updates {
        out.push_str(&format!("  {}\n", update));
    }
    if anonymous {
        out.push_str("(anonymous fetch: fetched HEAD is recorded in FETCH_HEAD only)\n");
    }
    Ok(out)
}

/// FETCH_HEAD 中的条目（`<short sha> <ref>`），供匿名 fetch 的结果报告。
fn fetchhead_entries(repo: &git2::Repository) -> Vec<String> {
    read_fetchhead(repo)
        .iter()
        .map(|(oid, name)| format!("{} {}", short_oid(*oid), name))
        .collect()
}

/// 解析 FETCH_HEAD（每行 `<sha>[\t<marker>][\t<description>]`；HEAD 形态为
/// `<sha>\t\t<url>`，无 ref 名）。
///
/// 不使用 git2 的 `fetchhead_foreach`：libgit2 对「LHS 无 dst」的 refspec 写出的
/// HEAD 形态条目 ref 名为空，而 git2 绑定在该回调上对 ref 名做非空断言（会 panic）。
fn read_fetchhead(repo: &git2::Repository) -> Vec<(git2::Oid, String)> {
    let path = repo.path().join("FETCH_HEAD");
    let Ok(content) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for line in content.lines() {
        let mut fields = line.split('\t');
        let Some(oid_field) = fields.next() else {
            continue;
        };
        let Ok(oid) = git2::Oid::from_str(oid_field.trim()) else {
            continue;
        };
        let marker = fields.next().unwrap_or("").trim();
        let description = fields.next().unwrap_or("").trim();
        let name = description
            .split('\'')
            .nth(1)
            .map(|name| name.to_string())
            .unwrap_or_else(|| {
                if marker.is_empty() {
                    "HEAD".to_string()
                } else {
                    marker.to_string()
                }
            });
        entries.push((oid, name));
    }
    entries
}

/// 执行 fetch；返回 (更新的引用清单, 远程标签)。
fn fetch_remote(
    repo: &mut git2::Repository,
    params: &GitOpsParams,
    working_dir: &Path,
) -> Result<(Vec<String>, String), String> {
    let auth = params.auth.as_ref();
    let (mut remote, label) = open_remote(repo, params, working_dir)?;
    let anonymous = remote.name().map(|name| name.is_none()).unwrap_or(true);
    let mut updates: Vec<String> = Vec::new();
    {
        let mut callbacks = git2::RemoteCallbacks::new();
        callbacks.credentials(|_url, username, allowed| credentials(auth, username, allowed));
        callbacks.update_tips(|refname, _old, _new| {
            updates.push(short_ref(refname));
            true
        });
        let mut opts = git2::FetchOptions::new();
        opts.remote_callbacks(callbacks);
        let refspecs: [&str; 1] = ["+HEAD"];
        let result = if anonymous {
            // 匿名远程没有配置的 fetch refspec：对齐 `git fetch <url>` 的默认语义
            // ——只取远端 HEAD、写进 FETCH_HEAD（`+HEAD`：非 glob LHS + 无 dst，
            // RHS 缺省即「not to store」）。
            // 注意：libgit2 1.9.7 对「LHS 含 glob 且无 dst」的 fetch refspec 判无效
            // （refspec.c:76 `!rhs && is_fetch && !is_neg_refspec`），因此不能用
            // `+refs/heads/*`（git CLI 接受、libgit2 拒绝，语义差异已实测）。
            remote.fetch::<&str>(&refspecs, Some(&mut opts), None)
        } else {
            remote.fetch::<&str>(&[], Some(&mut opts), None)
        };
        result.map_err(|e| map_net_error("fetch", &e))?;
    }
    Ok((updates, label))
}

fn pull(
    repo: &mut git2::Repository,
    params: &GitOpsParams,
    working_dir: &Path,
) -> Result<String, String> {
    let anonymous = params
        .remote
        .as_deref()
        .map(|name| name.contains("://") || looks_like_local_path(name))
        .unwrap_or(false);
    let (updates, label) = fetch_remote(repo, params, working_dir)?;
    // P1：label 可能来自匿名远程的原始 URL（含 userinfo）——输出与合并提交消息
    // 都必须用脱敏副本（userinfo-only，本地路径不受影响）。
    let label = redact_url_userinfo(&label);
    // 匿名 fetch 没有 ref 更新（结果只落 FETCH_HEAD）：按 FETCH_HEAD 条目计数。
    let updates = if anonymous {
        fetchhead_entries(repo)
    } else {
        updates
    };
    let target = resolve_pull_target(repo, params)?;
    let head = repo
        .head()
        .map_err(|e| fail("resolve HEAD", &e))?
        .peel_to_commit()
        .map_err(|e| fail("resolve HEAD commit", &e))?;

    if params.ff_only.unwrap_or(false)
        && head.id() != target.id()
        && !repo
            .graph_descendant_of(target.id(), head.id())
            .map_err(|e| fail("check fast-forward", &e))?
    {
        return Err(format!(
            "Not possible to fast-forward to {} (ff_only=true). Merge manually or drop ff_only.",
            short_oid(target.id())
        ));
    }

    let merge_report = super::write::merge_commit_into(repo, params, &target, false, &label)?;
    Ok(format!(
        "Fetched {} ref(s) from '{}'.\n{}",
        updates.len(),
        label,
        merge_report
    ))
}

/// pull 的合并目标：branch 指定 → `refs/remotes/<remote>/<branch>`；
/// 匿名远程 → FETCH_HEAD（优先标为 merge 的条目）；否则当前分支的 upstream。
fn resolve_pull_target<'r>(
    repo: &'r git2::Repository,
    params: &GitOpsParams,
) -> Result<git2::Commit<'r>, String> {
    let remote = params
        .remote
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("origin");
    let anonymous = remote.contains("://") || looks_like_local_path(remote);

    if let Some(branch) = params
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|branch| !branch.is_empty())
    {
        let reference = format!("refs/remotes/{}/{}", remote, branch);
        return find_commit_by_ref(repo, &reference);
    }

    if anonymous {
        // 匿名 fetch 只写 FETCH_HEAD（`+HEAD`：单条、条目 ref 名可能为空）；用自解析
        // 避免 git2 `fetchhead_foreach` 对空 ref 名的断言 panic。FETCH_HEAD 每次
        // fetch 前被 libgit2 截断，条目按「merge 优先」排序，取首条即合并目标。
        let entries = read_fetchhead(repo);
        let (oid, _) = entries.first().ok_or_else(|| {
            "FETCH_HEAD is empty; nothing to merge from the fetched remote.".to_string()
        })?;
        return repo
            .find_commit(*oid)
            .map_err(|e| fail("read fetched commit", &e));
    }

    let head_reference = repo
        .find_reference("HEAD")
        .map_err(|e| fail("resolve HEAD", &e))?;
    // HEAD 引用本身的名字恒为 "HEAD"：符号目标才是当前分支（分离 HEAD 无符号目标）。
    let head_name = head_reference
        .symbolic_target()
        .map_err(|e| fail("read HEAD", &e))?
        .map(|target| target.to_string())
        .ok_or("Cannot pull into a detached HEAD; check out a branch first.")?;
    let upstream = repo.branch_upstream_name(&head_name).map_err(|_| {
        format!(
            "Branch '{}' has no upstream; pass branch=\"<name>\" or set an upstream first.",
            head_name.strip_prefix("refs/heads/").unwrap_or(&head_name)
        )
    })?;
    let upstream = String::from_utf8_lossy(&upstream).to_string();
    find_commit_by_ref(repo, &upstream)
}

fn find_commit_by_ref<'r>(
    repo: &'r git2::Repository,
    reference: &str,
) -> Result<git2::Commit<'r>, String> {
    repo.find_reference(reference)
        .map_err(|_| {
            format!(
                "Reference '{}' not found; fetch the remote first.",
                reference
            )
        })?
        .peel_to_commit()
        .map_err(|e| fail("read remote branch", &e))
}

fn push(
    repo: &mut git2::Repository,
    params: &GitOpsParams,
    working_dir: &Path,
) -> Result<String, String> {
    let auth = params.auth.as_ref();
    let label = params
        .remote
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("origin")
        .to_string();
    let mut refspecs = params.refspecs.clone().unwrap_or_default();
    refspecs.retain(|spec| !spec.trim().is_empty());
    if refspecs.is_empty() {
        let head_name = repo
            .find_reference("HEAD")
            .map_err(|e| fail("resolve HEAD", &e))?
            .symbolic_target()
            .map_err(|e| fail("read HEAD", &e))?
            .map(|target| target.to_string())
            .ok_or(
                "Cannot push a detached HEAD; check out a branch or pass refspecs.".to_string(),
            )?;
        if !head_name.starts_with("refs/heads/") {
            return Err(
                "Cannot push a detached HEAD; check out a branch or pass refspecs.".to_string(),
            );
        }
        let upstream = repo.branch_upstream_name(&head_name).map_err(|_| {
            format!(
                "Branch '{}' has no upstream. Pass refspecs=[\"<src>:<dst>\"] or set an upstream first.",
                head_name.strip_prefix("refs/heads/").unwrap_or(&head_name)
            )
        })?;
        let upstream = String::from_utf8_lossy(&upstream).to_string();
        let prefix = format!("refs/remotes/{}/", label);
        let remote_ref = upstream
            .strip_prefix(&prefix)
            .map(|branch| format!("refs/heads/{}", branch))
            .unwrap_or_else(|| head_name.clone());
        refspecs.push(format!("{}:{}", head_name, remote_ref));
    }
    if params.force.unwrap_or(false) {
        for spec in refspecs.iter_mut() {
            if !spec.starts_with('+') {
                spec.insert(0, '+');
            }
        }
    }

    let (mut remote, remote_label) = open_remote(repo, params, working_dir)?;
    let mut statuses: Vec<String> = Vec::new();
    {
        let mut callbacks = git2::RemoteCallbacks::new();
        callbacks.credentials(|_url, username, allowed| credentials(auth, username, allowed));
        callbacks.push_update_reference(|refname, status| {
            statuses.push(match status {
                Some(reason) => format!("{}: rejected ({})", short_ref(refname), reason),
                None => format!("{}: ok", short_ref(refname)),
            });
            Ok(())
        });
        let mut opts = git2::PushOptions::new();
        opts.remote_callbacks(callbacks);
        remote
            .push(&refspecs, Some(&mut opts))
            .map_err(|e| map_net_error("push", &e))?;
    }

    let mut out = format!("Pushed to '{}':\n", redact_url_userinfo(&remote_label));
    for spec in &refspecs {
        out.push_str(&format!("  {}\n", spec));
    }
    for status in &statuses {
        out.push_str(&format!("  {}\n", status));
    }
    Ok(out)
}

fn remote(
    repo: &git2::Repository,
    params: &GitOpsParams,
    working_dir: &Path,
) -> Result<String, String> {
    let sub_action = params
        .sub_action
        .as_deref()
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "list".to_string());
    match sub_action.as_str() {
        "list" => remote_list(repo),
        "add" => {
            let name = required_field(params.name.as_deref(), "name", "remote")?;
            let url = required_field(params.url.as_deref(), "url", "remote")?;
            // (c) 规则：本地对端（裸路径或 file://）必须在 working_dir 内（P2-1 修复：
            // file:// 形态也走同一校验）。
            check_local_counterpart("remote", url, working_dir)?;
            if repo.find_remote(name).is_ok() {
                repo.remote_set_url(name, url)
                    .map_err(|e| fail("update remote url", &e))?;
                Ok(format!(
                    "Updated remote '{}' -> {}\n",
                    name,
                    redact_url_userinfo(url)
                ))
            } else {
                repo.remote(name, url).map_err(|e| fail("add remote", &e))?;
                Ok(format!(
                    "Added remote '{}' -> {}\n",
                    name,
                    redact_url_userinfo(url)
                ))
            }
        }
        other => Err(format!(
            "Invalid sub_action '{}' for remote. Use list (default) or add.",
            other
        )),
    }
}

/// `remote` 的只读形态（list）；由 `git_libgit2::execute` 的读分发调用。
pub fn remote_list(repo: &git2::Repository) -> Result<String, String> {
    let names = repo.remotes().map_err(|e| fail("list remotes", &e))?;
    if names.is_empty() {
        return Ok("No remotes configured.\n".to_string());
    }
    let mut out = String::new();
    for name in names.iter().flatten().flatten() {
        let remote = repo
            .find_remote(name)
            .map_err(|e| fail("read remote", &e))?;
        let url = redact_url_userinfo(remote.url().unwrap_or("<invalid>"));
        match remote.pushurl().ok().flatten() {
            Some(pushurl) if pushurl != url => {
                out.push_str(&format!(
                    "{}\t{}\t(push: {})\n",
                    name,
                    url,
                    redact_url_userinfo(pushurl)
                ));
            }
            _ => out.push_str(&format!("{}\t{}\n", name, url)),
        }
    }
    Ok(out)
}

fn short_ref(name: &str) -> String {
    name.strip_prefix("refs/heads/")
        .or_else(|| name.strip_prefix("refs/tags/"))
        .or_else(|| name.strip_prefix("refs/remotes/"))
        .unwrap_or(name)
        .to_string()
}

// -------------------------------------------------------------- 错误映射 ---

/// 网络错误 → 用户文案（区分网络/认证/协议/TLS；TLS 失败附 Win7 指南提示）。
/// 全部经统一脱敏器（URL userinfo 剥离 + 绝对路径脱敏）。
fn map_net_error(action: &str, err: &git2::Error) -> String {
    let detail = sanitize_git_error(err.message());
    let tls_hint = " On Windows 7 install SP1 + KB3140245 (TLS 1.2 support) first; see the Win7 compatibility guide.";
    match err.code() {
        git2::ErrorCode::Auth => format!(
            "Authentication failed for the remote. Check the credentials (use a personal access token with minimal scope) and the remote URL. Details: {}",
            detail
        ),
        git2::ErrorCode::Certificate => format!("TLS certificate validation failed: {}.{}", detail, tls_hint),
        _ => match err.class() {
            git2::ErrorClass::Ssl => format!("TLS/SSL failure: {}.{}", detail, tls_hint),
            git2::ErrorClass::Http => format!("HTTP error from the remote: {}.", detail),
            git2::ErrorClass::Net => format!("Network error: {}.", detail),
            _ => fail(action, err),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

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

    fn run_net(
        dir: &Path,
        action: &str,
        build: impl FnOnce(&mut GitOpsParams),
    ) -> Result<String, String> {
        run_net_in(dir, dir, action, build)
    }

    /// repo_path 与 working_dir 可分离（远程仓库通常与仓库同处一个工作目录）。
    fn run_net_in(
        repo_dir: &Path,
        working_dir: &Path,
        action: &str,
        build: impl FnOnce(&mut GitOpsParams),
    ) -> Result<String, String> {
        let mut params = GitOpsParams {
            repo_path: Some(repo_dir.to_string_lossy().to_string()),
            action: action.to_string(),
            engine: Some("libgit2".to_string()),
            ..Default::default()
        };
        build(&mut params);
        crate::mcp::tools::git_libgit2::execute(action, &params, working_dir)
    }

    fn target_of(raw: &str) -> RemoteTarget {
        RemoteTarget::from_raw(raw)
    }

    // ------------------------------------------------------ egress 校验矩阵 ---

    #[tokio::test]
    async fn test_egress_scheme_ssrf_and_whitelist_matrix() {
        let temp = TempDir::new().unwrap();
        let working = temp.path();
        let params = GitOpsParams {
            action: "clone".to_string(),
            dest: Some("clone".to_string()),
            ..Default::default()
        };

        // 明文 http / ssh / git 一律拒绝
        for url in [
            "http://93.184.216.34/repo.git",
            "ssh://git@example.com/repo.git",
            "git://example.com/repo.git",
        ] {
            let err = validate_remote_target("clone", &target_of(url), &params, working, None)
                .await
                .unwrap_err();
            assert!(
                err.contains("not allowed") || err.contains("not supported"),
                "{}: {}",
                url,
                err
            );
        }

        // https SSRF：环回/私网/链路本地拒绝（IP 字面量，无需 DNS）
        for url in [
            "https://127.0.0.1/repo.git",
            "https://10.0.0.1/repo.git",
            "https://192.168.1.10/repo.git",
            "https://169.254.1.1/repo.git",
        ] {
            let err = validate_remote_target("clone", &target_of(url), &params, working, None)
                .await
                .unwrap_err();
            assert!(
                err.contains("SSRF") || err.contains("not allowed"),
                "{}: {}",
                url,
                err
            );
        }

        // 公网 IP 字面量通过（未配置白名单 = 不额外限制）
        let public = "https://93.184.216.34/repo.git";
        assert!(
            validate_remote_target("clone", &target_of(public), &params, working, None)
                .await
                .is_ok()
        );

        // 白名单：表外拒绝、表内放行（含 host:port 形式）
        let denied = vec!["other.example.com".to_string()];
        let err =
            validate_remote_target("clone", &target_of(public), &params, working, Some(&denied))
                .await
                .unwrap_err();
        assert!(err.contains("git_allowed_hosts"), "{}", err);

        let allowed = vec!["93.184.216.34".to_string()];
        assert!(validate_remote_target(
            "clone",
            &target_of(public),
            &params,
            working,
            Some(&allowed)
        )
        .await
        .is_ok());
    }

    #[tokio::test]
    async fn test_egress_local_path_rules() {
        let temp = TempDir::new().unwrap();
        let working = temp.path();
        let outside = TempDir::new().unwrap();

        // clone 的 dest 必须在 working_dir 内
        let clone_params = GitOpsParams {
            action: "clone".to_string(),
            dest: Some(outside.path().to_string_lossy().to_string()),
            ..Default::default()
        };
        let err = validate_remote_target(
            "clone",
            &target_of("https://93.184.216.34/x"),
            &clone_params,
            working,
            None,
        )
        .await
        .unwrap_err();
        assert!(err.contains("Access denied"), "{}", err);

        // (a) clone 源为任意本地路径（只读）：放行
        let clone_params = GitOpsParams {
            action: "clone".to_string(),
            dest: Some("clone".to_string()),
            ..Default::default()
        };
        assert!(validate_remote_target(
            "clone",
            &target_of(&outside.path().to_string_lossy()),
            &clone_params,
            working,
            None
        )
        .await
        .is_ok());

        // (b)/(d) 其余动作的本地对端必须在 working_dir 内（域外拒绝 + 指引）
        let fetch_params = GitOpsParams {
            action: "fetch".to_string(),
            ..Default::default()
        };
        let err = validate_remote_target(
            "fetch",
            &target_of(&outside.path().to_string_lossy()),
            &fetch_params,
            working,
            None,
        )
        .await
        .unwrap_err();
        assert!(err.contains("outside the working directory"), "{}", err);
        assert!(err.contains("https remote"), "{}", err);

        let inside = working.join("remote.git");
        std::fs::create_dir_all(&inside).unwrap();
        assert!(validate_remote_target(
            "fetch",
            &target_of(&inside.to_string_lossy()),
            &fetch_params,
            working,
            None
        )
        .await
        .is_ok());

        // file:// 走本地规则
        let file_url = format!(
            "file:///{}",
            outside.path().to_string_lossy().replace('\\', "/")
        );
        let err =
            validate_remote_target("push", &target_of(&file_url), &fetch_params, working, None)
                .await
                .unwrap_err();
        assert!(err.contains("outside the working directory"), "{}", err);
    }

    // -------------------------------------------------- 本地 bare 远程 E2E ---

    #[test]
    fn test_push_fetch_pull_local_bare_end_to_end() {
        let temp = TempDir::new().unwrap();
        let work = temp.path();
        let src_dir = work.join("src");
        let src = init_repo(&src_dir);
        commit_file(&src, &src_dir, "a.txt", "one\n", "init");
        let main_branch = src.head().unwrap().shorthand().ok().unwrap().to_string();

        let bare_dir = work.join("remote.git");
        let bare = git2::Repository::init_bare(&bare_dir).unwrap();
        bare.set_head(&format!("refs/heads/{}", main_branch))
            .unwrap();

        // remote add（本地路径规则 (c)：工作目录内放行）
        let out = run_net_in(&src_dir, work, "remote", |p| {
            p.sub_action = Some("add".to_string());
            p.name = Some("origin".to_string());
            p.url = Some(bare_dir.to_string_lossy().to_string());
        })
        .unwrap();
        assert!(out.contains("Added remote 'origin'"), "{}", out);

        // 列表可读
        let listed = run_net(&src_dir, "remote", |_| {}).unwrap();
        assert!(listed.contains("origin"), "{}", listed);

        // 无 upstream 的 push 报错并给出 refspecs 用法
        let err = run_net_in(&src_dir, work, "push", |_| {}).unwrap_err();
        assert!(err.contains("no upstream"), "{}", err);

        // 显式 refspec 推送
        let refspec = format!("refs/heads/{}:refs/heads/{}", main_branch, main_branch);
        let out = run_net_in(&src_dir, work, "push", |p| {
            p.refspecs = Some(vec![refspec.clone()]);
        })
        .unwrap();
        assert!(out.contains("Pushed to 'origin'"), "{}", out);
        assert!(
            bare_dir
                .join("refs")
                .join("heads")
                .join(&main_branch)
                .exists(),
            "{}",
            out
        );

        // clone 本地 bare（dest 在 working_dir 内）
        let clone_dir = work.join("clone");
        let out = run_net(work, "clone", |p| {
            p.url = Some(bare_dir.to_string_lossy().to_string());
            p.dest = Some("clone".to_string());
        })
        .unwrap();
        assert!(out.contains("Cloned"), "{}", out);
        // 用户全局 core.autocrlf 可能使检出为 CRLF（与 git 行为一致）；比较前归一化
        assert_eq!(
            std::fs::read_to_string(clone_dir.join("a.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "one\n"
        );

        // 源仓库再提交并推送；clone 侧 pull 快进
        std::fs::write(src_dir.join("a.txt"), "two\n").unwrap();
        crate::mcp::tools::git_libgit2::execute(
            "commit",
            &GitOpsParams {
                repo_path: Some(src_dir.to_string_lossy().to_string()),
                action: "commit".to_string(),
                message: Some("second".to_string()),
                all: Some(true),
                ..Default::default()
            },
            &src_dir,
        )
        .unwrap();
        run_net_in(&src_dir, work, "push", |p| {
            p.refspecs = Some(vec![refspec]);
        })
        .unwrap();

        let out = run_net_in(&clone_dir, work, "pull", |_| {}).unwrap();
        assert!(out.contains("Fast-forward"), "{}", out);
        assert_eq!(
            std::fs::read_to_string(clone_dir.join("a.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "two\n"
        );

        // fetch 已是最新
        let out = run_net_in(&clone_dir, work, "fetch", |_| {}).unwrap();
        assert!(out.contains("Already up to date"), "{}", out);
    }

    #[test]
    fn test_clone_from_outside_source_origin_rejected_later() {
        let temp = TempDir::new().unwrap();
        let work = temp.path();
        let outside = TempDir::new().unwrap();
        let src_dir = outside.path().join("src");
        let src = init_repo(&src_dir);
        commit_file(&src, &src_dir, "a.txt", "one\n", "init");
        let main_branch = src.head().unwrap().shorthand().ok().unwrap().to_string();

        let bare_dir = outside.path().join("remote.git");
        let bare = git2::Repository::init_bare(&bare_dir).unwrap();
        bare.set_head(&format!("refs/heads/{}", main_branch))
            .unwrap();
        let refspec = format!("refs/heads/{}:refs/heads/{}", main_branch, main_branch);
        // 源仓库与其远程都位于 outside：以 outside 为 working_dir 完成推送（本地规则 (b)）
        run_net_in(&src_dir, outside.path(), "remote", |p| {
            p.sub_action = Some("add".to_string());
            p.name = Some("origin".to_string());
            p.url = Some(bare_dir.to_string_lossy().to_string());
        })
        .unwrap();
        run_net_in(&src_dir, outside.path(), "push", |p| {
            p.refspecs = Some(vec![refspec]);
        })
        .unwrap();

        // clone 源在 working_dir 外：允许（只读）
        let out = run_net(work, "clone", |p| {
            p.url = Some(bare_dir.to_string_lossy().to_string());
            p.dest = Some("clone".to_string());
        })
        .unwrap();
        assert!(out.contains("Cloned"), "{}", out);

        // (d) 后续 fetch 对该域外本地对端仍拒绝并给出指引
        let clone_dir = work.join("clone");
        let err = run_net_in(&clone_dir, work, "fetch", |_| {}).unwrap_err();
        assert!(err.contains("Access denied"), "{}", err);
        assert!(err.contains("outside the working directory"), "{}", err);

        let err = run_net_in(&clone_dir, work, "pull", |_| {}).unwrap_err();
        assert!(err.contains("Access denied"), "{}", err);

        let err = run_net_in(&clone_dir, work, "push", |p| {
            p.refspecs = Some(vec![format!(
                "refs/heads/{}:refs/heads/{}",
                main_branch, main_branch
            )]);
        })
        .unwrap_err();
        assert!(err.contains("Access denied"), "{}", err);
    }

    #[test]
    fn test_remote_add_local_path_outside_rejected() {
        let temp = TempDir::new().unwrap();
        let work = temp.path();
        let outside = TempDir::new().unwrap();
        let repo_dir = work.join("repo");
        let _repo = init_repo(&repo_dir);

        let err = run_net(&repo_dir, "remote", |p| {
            p.sub_action = Some("add".to_string());
            p.name = Some("evil".to_string());
            p.url = Some(outside.path().to_string_lossy().to_string());
        })
        .unwrap_err();
        assert!(err.contains("Access denied"), "{}", err);
    }

    /// URL userinfo（`scheme://user:token@host`）在输出与错误中一律脱敏。
    #[test]
    fn test_url_userinfo_redacted_in_remote_output() {
        let temp = TempDir::new().unwrap();
        let repo_dir = temp.path().join("repo");
        let _repo = init_repo(&repo_dir);

        let out = run_net(&repo_dir, "remote", |p| {
            p.sub_action = Some("add".to_string());
            p.name = Some("private".to_string());
            p.url = Some("https://user:secret-token@example.com/repo.git".to_string());
        })
        .unwrap();
        assert!(!out.contains("secret-token"), "{}", out);
        assert!(out.contains("[REDACTED]@example.com"), "{}", out);

        let listed = run_net(&repo_dir, "remote", |_| {}).unwrap();
        assert!(!listed.contains("secret-token"), "{}", listed);
        assert!(listed.contains("example.com"), "{}", listed);
    }

    // ------------------------------------------------------------ 凭据回显 ---

    #[tokio::test]
    async fn test_credentials_never_echoed_in_errors_or_results() {
        let temp = TempDir::new().unwrap();
        let work = temp.path();
        let secret = "SECRET-TOKEN-12345";
        let auth = GitAuth {
            username: "git".to_string(),
            password: secret.to_string(),
        };

        // egress 拒绝（SSRF）时不回显 token
        let params = GitOpsParams {
            action: "clone".to_string(),
            dest: Some("clone".to_string()),
            auth: Some(auth.clone()),
            ..Default::default()
        };
        let err = validate_remote_target(
            "clone",
            &target_of("https://127.0.0.1/secret.git"),
            &params,
            work,
            None,
        )
        .await
        .unwrap_err();
        assert!(!err.contains(secret), "{}", err);

        // 本地 clone 成功路径也不回显 token（auth 对 file 远程不参与）
        let repo_dir = work.join("repo");
        let repo = init_repo(&repo_dir);
        commit_file(&repo, &repo_dir, "a.txt", "one\n", "init");
        let params = GitOpsParams {
            repo_path: Some(repo_dir.to_string_lossy().to_string()),
            action: "clone".to_string(),
            url: Some(repo_dir.to_string_lossy().to_string()),
            dest: Some("local-clone".to_string()),
            auth: Some(auth),
            ..Default::default()
        };
        let out = crate::mcp::tools::git_libgit2::execute("clone", &params, work).unwrap();
        assert!(!out.contains(secret), "{}", out);
        assert!(out.contains("Cloned"), "{}", out);
    }

    /// RP1（修正轮 2）：匿名 fetch/pull **实际执行成功**——按 `git fetch <url>` 语义
    /// 取远端 HEAD 进 FETCH_HEAD（`+HEAD`）；本地路径与 file:// 两形态都覆盖。
    /// （此前用 `+refs/heads/*`，被 libgit2 1.9.7 判无效 → 匿名 fetch/pull 恒失败。）
    #[test]
    fn test_anonymous_fetch_and_pull_execute() {
        let temp = TempDir::new().unwrap();
        let work = temp.path();
        let src_dir = work.join("src");
        let src = init_repo(&src_dir);
        commit_file(&src, &src_dir, "a.txt", "one\n", "init");
        let main_branch = src.head().unwrap().shorthand().ok().unwrap().to_string();

        let bare_dir = work.join("remote.git");
        let bare = git2::Repository::init_bare(&bare_dir).unwrap();
        bare.set_head(&format!("refs/heads/{}", main_branch))
            .unwrap();
        let refspec = format!("refs/heads/{}:refs/heads/{}", main_branch, main_branch);
        run_net_in(&src_dir, work, "remote", |p| {
            p.sub_action = Some("add".to_string());
            p.name = Some("origin".to_string());
            p.url = Some(bare_dir.to_string_lossy().to_string());
        })
        .unwrap();
        run_net_in(&src_dir, work, "push", |p| {
            p.refspecs = Some(vec![refspec.clone()])
        })
        .unwrap();

        let clone_dir = work.join("clone");
        run_net(work, "clone", |p| {
            p.url = Some(bare_dir.to_string_lossy().to_string());
            p.dest = Some("clone".to_string());
        })
        .unwrap();

        // 匿名 fetch（本地路径形态）：不再 "not a valid refspec"，且写出 FETCH_HEAD
        let bare_str = bare_dir.to_string_lossy().to_string();
        let out = run_net_in(&clone_dir, work, "fetch", |p| {
            p.remote = Some(bare_str.clone())
        })
        .unwrap();
        assert!(out.contains(&bare_str), "{}", out);
        assert!(!out.contains("not a valid refspec"), "{}", out);
        assert!(
            clone_dir.join(".git").join("FETCH_HEAD").exists(),
            "{}",
            out
        );

        // 源侧推进 → 匿名 pull 应快进
        std::fs::write(src_dir.join("a.txt"), "two\n").unwrap();
        crate::mcp::tools::git_libgit2::execute(
            "add",
            &GitOpsParams {
                repo_path: Some(src_dir.to_string_lossy().to_string()),
                action: "add".to_string(),
                all: Some(true),
                ..Default::default()
            },
            &src_dir,
        )
        .unwrap();
        crate::mcp::tools::git_libgit2::execute(
            "commit",
            &GitOpsParams {
                repo_path: Some(src_dir.to_string_lossy().to_string()),
                action: "commit".to_string(),
                message: Some("advance".to_string()),
                ..Default::default()
            },
            &src_dir,
        )
        .unwrap();
        run_net_in(&src_dir, work, "push", |p| p.refspecs = Some(vec![refspec])).unwrap();

        let out = run_net_in(&clone_dir, work, "pull", |p| {
            p.remote = Some(bare_str.clone())
        })
        .unwrap();
        assert!(out.contains("Fast-forward"), "{}", out);
        assert_eq!(
            std::fs::read_to_string(clone_dir.join("a.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "two\n"
        );

        // file:// 形态的匿名 fetch 同样工作
        let file_url = format!("file:///{}", bare_dir.to_string_lossy().replace('\\', "/"));
        let out = run_net_in(&clone_dir, work, "fetch", |p| p.remote = Some(file_url)).unwrap();
        assert!(!out.contains("not a valid refspec"), "{}", out);
        assert!(
            out.contains("Fetched") || out.to_lowercase().contains("up to date"),
            "{}",
            out
        );
    }

    #[test]
    fn test_clone_dest_rejected_outside_working_dir() {
        let temp = TempDir::new().unwrap();
        let work = temp.path();
        let outside = TempDir::new().unwrap();
        let repo_dir = work.join("repo");
        let repo = init_repo(&repo_dir);
        commit_file(&repo, &repo_dir, "a.txt", "one\n", "init");

        let params = GitOpsParams {
            repo_path: Some(repo_dir.to_string_lossy().to_string()),
            action: "clone".to_string(),
            url: Some(repo_dir.to_string_lossy().to_string()),
            dest: Some(outside.path().to_string_lossy().to_string()),
            ..Default::default()
        };
        let err = crate::mcp::tools::git_libgit2::execute("clone", &params, work).unwrap_err();
        assert!(err.contains("Access denied"), "{}", err);
        assert!(!outside.path().join(".git").exists());
    }

    /// P1（修正轮）：匿名远程 label 一律 **userinfo-only** 脱敏——token 不再出现
    /// 在 fetch/pull 输出或合并提交消息入口；本地路径 label 不被遮蔽（反向断言）。
    #[test]
    fn test_anonymous_remote_label_redacts_userinfo_only() {
        let temp = TempDir::new().unwrap();
        let repo_dir = temp.path().join("repo");
        let repo = init_repo(&repo_dir);

        let params = GitOpsParams {
            repo_path: Some(repo_dir.to_string_lossy().to_string()),
            action: "fetch".to_string(),
            remote: Some("https://user:secret-token@example.com/repo.git".to_string()),
            ..Default::default()
        };
        let (_, label) = super::open_remote(&repo, &params, temp.path()).unwrap();
        assert!(!label.contains("secret-token"), "{}", label);
        assert!(label.contains("[REDACTED]@example.com"), "{}", label);

        // 本地路径 label 原样保留（不被整体遮蔽）
        let local = temp.path().join("remote.git");
        std::fs::create_dir_all(&local).unwrap();
        let params = GitOpsParams {
            repo_path: Some(repo_dir.to_string_lossy().to_string()),
            action: "fetch".to_string(),
            remote: Some(local.to_string_lossy().to_string()),
            ..Default::default()
        };
        let (_, label) = super::open_remote(&repo, &params, temp.path()).unwrap();
        assert_eq!(label, local.to_string_lossy());
        assert!(!label.contains("[REDACTED]"), "{}", label);
    }

    /// P2-1（修正轮）：内层「本地对端二次校验」对 `file://` 形态同样生效
    /// （裸路径与 file:// 两形态都拒绝域外对端）。
    #[test]
    fn test_inner_check_rejects_outside_file_url() {
        let temp = TempDir::new().unwrap();
        let work = temp.path();
        let outside = TempDir::new().unwrap();
        let repo_dir = work.join("repo");
        let _repo = init_repo(&repo_dir);
        let file_url = format!(
            "file:///{}",
            outside.path().to_string_lossy().replace('\\', "/")
        );

        let err = run_net(&repo_dir, "fetch", |p| p.remote = Some(file_url.clone())).unwrap_err();
        assert!(err.contains("Access denied"), "{}", err);

        let err = run_net(&repo_dir, "remote", |p| {
            p.sub_action = Some("add".to_string());
            p.name = Some("outside".to_string());
            p.url = Some(file_url);
        })
        .unwrap_err();
        assert!(err.contains("Access denied"), "{}", err);
    }

    /// P3-8：成功输出对本地路径 label 不再整体遮蔽（可确认远端路径）。
    #[test]
    fn test_local_path_outputs_are_not_over_redacted() {
        let temp = TempDir::new().unwrap();
        let repo_dir = temp.path().join("repo");
        let _repo = init_repo(&repo_dir);
        let local = temp.path().join("remote.git");
        std::fs::create_dir_all(&local).unwrap();

        let out = run_net_in(&repo_dir, temp.path(), "remote", |p| {
            p.sub_action = Some("add".to_string());
            p.name = Some("local".to_string());
            p.url = Some(local.to_string_lossy().to_string());
        })
        .unwrap();
        assert!(
            out.contains(&local.to_string_lossy().to_string()),
            "{}",
            out
        );
        assert!(!out.contains("[REDACTED]"), "{}", out);

        let listed = run_net(&repo_dir, "remote", |_| {}).unwrap();
        assert!(
            listed.contains(&local.to_string_lossy().to_string()),
            "{}",
            listed
        );
        assert!(!listed.contains("[REDACTED]"), "{}", listed);
    }
}

use rmcp::model::CallToolResult;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use similar::{ChangeTag, TextDiff};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DiffParams {
    #[schemars(
        description = "Operation: compare_text, compare_files, directory_diff, git_diff_file"
    )]
    pub operation: String,
    #[schemars(description = "For compare_text: old text content")]
    pub old_text: Option<String>,
    #[schemars(description = "For compare_text: new text content")]
    pub new_text: Option<String>,
    #[schemars(
        description = "For compare_files / directory_diff / git_diff_file: old file or directory path"
    )]
    pub old_path: Option<String>,
    #[schemars(description = "For compare_files / directory_diff: new file or directory path")]
    pub new_path: Option<String>,
    #[schemars(description = "For git_diff_file: file path (compares working copy vs HEAD)")]
    pub file_path: Option<String>,
    #[schemars(
        description = "Output format: unified (default, standard @@ hunks), inline_unified (old compact inline format), side_by_side, summary, inline (word-level inline diff)."
    )]
    pub output_format: Option<String>,
    #[schemars(description = "Context lines for unified diff (default: 3, max: 20)")]
    pub context_lines: Option<usize>,
    #[schemars(
        description = "Ignore all whitespace differences: every whitespace run (leading, trailing and inner) is collapsed to a single space before lines are compared (default: false)"
    )]
    pub ignore_whitespace: Option<bool>,
    #[schemars(description = "Ignore case differences (default: false)")]
    pub ignore_case: Option<bool>,
    #[schemars(description = "Maximum output lines (default: 500)")]
    pub max_output_lines: Option<usize>,
    #[schemars(description = "Enable word-level inline diff for inline format (default: true)")]
    pub word_level: Option<bool>,
    #[schemars(description = "Ignore blank lines in comparison (default: false)")]
    pub ignore_blank_lines: Option<bool>,
}

#[derive(Debug, Serialize)]
struct DirectoryDiffResult {
    only_in_left: Vec<String>,
    only_in_right: Vec<String>,
    modified: Vec<String>,
    identical: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unreadable: Vec<String>,
}

pub async fn diff(
    params: Parameters<DiffParams>,
    working_dir: &Path,
) -> Result<CallToolResult, String> {
    let p = params.0;
    let op = p.operation.to_lowercase();
    let format = p
        .output_format
        .as_deref()
        .unwrap_or("unified")
        .to_lowercase();
    let context_lines = p.context_lines.unwrap_or(3).clamp(1, 20);
    let ignore_ws = p.ignore_whitespace.unwrap_or(false);
    let ignore_case = p.ignore_case.unwrap_or(false);
    let ignore_blanks = p.ignore_blank_lines.unwrap_or(false);
    let max_lines = p.max_output_lines.unwrap_or(500);
    let word_level = p.word_level.unwrap_or(true);

    match op.as_str() {
        "compare_text" => {
            let old = p.old_text.ok_or("Missing 'old_text' for compare_text")?;
            let new = p.new_text.ok_or("Missing 'new_text' for compare_text")?;
            let result = diff_text(&old, &new, &format, context_lines, ignore_ws, ignore_case, ignore_blanks, max_lines, word_level)?;
            Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(result)]))
        }
        "compare_files" => {
            let old_p = p.old_path.ok_or("Missing 'old_path' for compare_files")?;
            let new_p = p.new_path.ok_or("Missing 'new_path' for compare_files")?;
            let old_path = crate::utils::file_utils::ensure_path_within_working_dir(Path::new(&old_p), working_dir)
                .map_err(|e| e.to_string())?;
            let new_path = crate::utils::file_utils::ensure_path_within_working_dir(Path::new(&new_p), working_dir)
                .map_err(|e| e.to_string())?;
            let old = tokio::fs::read_to_string(&old_path).await
                .map_err(|e| format!("Failed to read '{}': {}", old_p, e))?;
            let new = tokio::fs::read_to_string(&new_path).await
                .map_err(|e| format!("Failed to read '{}': {}", new_p, e))?;
            let result = diff_text(&old, &new, &format, context_lines, ignore_ws, ignore_case, ignore_blanks, max_lines, word_level)?;
            Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(result)]))
        }
        "directory_diff" => {
            let old_p = p.old_path.ok_or("Missing 'old_path' for directory_diff")?;
            let new_p = p.new_path.ok_or("Missing 'new_path' for directory_diff")?;
            let old_dir = crate::utils::file_utils::ensure_path_within_working_dir(Path::new(&old_p), working_dir)
                .map_err(|e| e.to_string())?;
            let new_dir = crate::utils::file_utils::ensure_path_within_working_dir(Path::new(&new_p), working_dir)
                .map_err(|e| e.to_string())?;
            let result = tokio::task::spawn_blocking(move || diff_directories(&old_dir, &new_dir))
                .await
                .map_err(|e| e.to_string())?;
            Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(result?)]))
        }
        "git_diff_file" => {
            let file_p = p.file_path.ok_or("Missing 'file_path' for git_diff_file")?;
            let file_path =
                crate::utils::file_utils::ensure_path_within_working_dir(
                    Path::new(&file_p),
                    working_dir,
                )
                .map_err(|e| e.to_string())?;

            // Repository discovery starts at the target file's parent directory:
            // the server working directory need not itself be a repository.
            // P2-5: discovery uses the built-in libgit2 engine, so the check works
            // with and without a system git binary.
            let file_dir = file_path
                .parent()
                .ok_or_else(|| format!("File '{}' has no parent directory", file_p))?
                .to_path_buf();
            if !file_dir.is_dir() {
                return Err(format!(
                    "Cannot diff '{}': directory '{}' does not exist",
                    file_p,
                    file_dir.display()
                ));
            }

            let lookup_path = file_path.clone();
            let file_label = file_p.clone();
            // git2 is blocking: keep the discovery + HEAD blob read off the async runtime.
            let old = tokio::task::spawn_blocking(move || -> Result<String, String> {
                let repo = crate::mcp::tools::git_libgit2::discover_repo(&file_dir)?;
                let relative =
                    crate::mcp::tools::git_libgit2::relative_path_in_repo(&repo, &lookup_path)?;
                match crate::mcp::tools::git_libgit2::read_blob_text(&repo, "HEAD", &relative)? {
                    Some(text) => Ok(text),
                    None => Err(format!(
                        "File '{}' is not tracked in git (new/untracked file). HEAD version is not available.",
                        file_label
                    )),
                }
            })
            .await
            .map_err(|e| format!("Failed to inspect repository: {}", e))??;

            let new = tokio::fs::read_to_string(&file_path).await
                .map_err(|e| format!("Failed to read '{}': {}", file_p, e))?;
            let result = diff_text(&old, &new, &format, context_lines, ignore_ws, ignore_case, ignore_blanks, max_lines, word_level)?;
            Ok(CallToolResult::success(vec![rmcp::model::ContentBlock::text(result)]))
        }
        _ => Err(format!("Unknown diff operation: '{}'. Supported: compare_text, compare_files, directory_diff, git_diff_file", p.operation)),
    }
}

fn normalize_text(text: &str, ignore_ws: bool, ignore_case: bool, ignore_blanks: bool) -> String {
    let mut result = text.to_string();
    if ignore_ws {
        // Whitespace-insensitive comparison (A-W-01): collapse every whitespace
        // run — leading, trailing and inner — to a single space before comparing
        // lines, so "a b" == "a  b" and "\ta" == " a".
        let ends_with_newline = result.ends_with('\n');
        result = result
            .lines()
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>()
            .join("\n");
        // Preserve exactly one trailing newline if the original had any,
        // preventing trailing blank lines from being completely erased.
        if ends_with_newline && !result.ends_with('\n') {
            result.push('\n');
        }
    }
    if ignore_blanks {
        result = result
            .lines()
            .filter(|l| !l.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n");
    }
    if ignore_case {
        result = result.to_lowercase();
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn diff_text(
    old: &str,
    new: &str,
    format: &str,
    context_lines: usize,
    ignore_ws: bool,
    ignore_case: bool,
    ignore_blanks: bool,
    max_lines: usize,
    word_level: bool,
) -> Result<String, String> {
    let old_norm = normalize_text(old, ignore_ws, ignore_case, ignore_blanks);
    let new_norm = normalize_text(new, ignore_ws, ignore_case, ignore_blanks);

    let diff = TextDiff::from_lines(&old_norm, &new_norm);

    match format {
        "summary" => {
            let mut added = 0usize;
            let mut removed = 0usize;
            let mut modified = 0usize;
            for change in diff.iter_all_changes() {
                match change.tag() {
                    ChangeTag::Insert => added += 1,
                    ChangeTag::Delete => removed += 1,
                    ChangeTag::Equal => {}
                }
            }
            // Mutually exclusive buckets (A-W-02): paired insert/delete runs
            // count as "modified", so Added/Removed only carry pure additions
            // and removals and the three components sum to the total.
            if added > 0 && removed > 0 {
                modified = added.min(removed);
                added -= modified;
                removed -= modified;
            }
            Ok(format!("Diff Summary:\n  Added lines: {}\n  Removed lines: {}\n  Modified lines: {}\n  Total changes: {}",
                added, removed, modified, added + removed + modified))
        }
        "side_by_side" => {
            let mut output = String::from("Side-by-Side Diff:\n");
            let mut line_count = 0;
            for change in diff.iter_all_changes() {
                if line_count >= max_lines {
                    break;
                }
                let prefix = match change.tag() {
                    ChangeTag::Delete => "[-] ",
                    ChangeTag::Insert => "[+] ",
                    ChangeTag::Equal => "    ",
                };
                output.push_str(prefix);
                output.push_str(change.value());
                if !change.value().ends_with('\n') {
                    output.push('\n');
                }
                line_count += 1;
            }
            if line_count >= max_lines {
                output.push_str(&format!("\n...[output truncated at {} lines]", max_lines));
            }
            Ok(output)
        }
        "inline" => {
            let mut output = String::from("Inline Diff:\n");
            let mut line_count = 0;
            for group in diff.grouped_ops(context_lines) {
                for op in group {
                    for change in diff.iter_inline_changes(&op) {
                        if line_count >= max_lines {
                            break;
                        }
                        let sign = match change.tag() {
                            ChangeTag::Delete => "-",
                            ChangeTag::Insert => "+",
                            ChangeTag::Equal => " ",
                        };
                        output.push_str(sign);
                        let change_text = change.to_string();
                        if word_level {
                            for (emphasized, value) in change.iter_strings_lossy() {
                                if emphasized {
                                    output.push_str(&format!("[[{}]]", value));
                                } else {
                                    output.push_str(&value);
                                }
                            }
                        } else {
                            output.push_str(&change_text);
                        }
                        if !change_text.ends_with('\n') {
                            output.push('\n');
                        }
                        line_count += 1;
                    }
                }
            }
            if line_count >= max_lines {
                output.push_str(&format!("\n...[output truncated at {} lines]", max_lines));
            }
            Ok(output)
        }
        "inline_unified" => {
            // Legacy compact inline unified format
            let mut output = String::new();
            let mut line_count = 0;
            for group in diff.grouped_ops(context_lines) {
                for op in group {
                    for change in diff.iter_inline_changes(&op) {
                        if line_count >= max_lines {
                            break;
                        }
                        let sign = match change.tag() {
                            ChangeTag::Delete => "-",
                            ChangeTag::Insert => "+",
                            ChangeTag::Equal => " ",
                        };
                        output.push_str(sign);
                        let text = change.to_string();
                        output.push_str(&text);
                        if !text.ends_with('\n') {
                            output.push('\n');
                        }
                        line_count += 1;
                    }
                }
            }
            if line_count >= max_lines {
                output.push_str(&format!("\n...[output truncated at {} lines]", max_lines));
            }
            if output.is_empty() {
                output.push_str("No differences found.");
            }
            Ok(output)
        }
        _ => {
            // True unified diff with standard @@ hunks (default)
            let mut output = String::new();
            let mut line_count = 0;
            for group in diff.grouped_ops(context_lines) {
                let header = similar::udiff::UnifiedHunkHeader::new(&group);
                output.push_str(&format!("{}\n", header));
                for op in &group {
                    for change in diff.iter_changes(op) {
                        if line_count >= max_lines {
                            output.push_str(&format!(
                                "\n...[output truncated at {} lines]",
                                max_lines
                            ));
                            return Ok(output);
                        }
                        let sign = match change.tag() {
                            ChangeTag::Delete => "-",
                            ChangeTag::Insert => "+",
                            ChangeTag::Equal => " ",
                        };
                        output.push_str(sign);
                        let text = change.value();
                        output.push_str(text);
                        if !text.ends_with('\n') {
                            output.push('\n');
                        }
                        line_count += 1;
                    }
                }
            }
            if output.is_empty() {
                output.push_str("No differences found.");
            }
            Ok(output)
        }
    }
}

const MAX_DIFF_DIR_FILE_SIZE: u64 = 10 * 1024 * 1024; // 10 MB per file
const MAX_DIFF_DIR_TOTAL_FILES: usize = 10_000;

fn diff_directories(old_dir: &Path, new_dir: &Path) -> Result<String, String> {
    let mut only_in_left = Vec::new();
    let mut only_in_right = Vec::new();
    let mut modified = Vec::new();
    let mut identical = Vec::new();
    let mut unreadable = Vec::new();

    fn collect_files(dir: &Path, base: &Path, files: &mut Vec<String>) -> Result<(), String> {
        for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let rel = path.strip_prefix(base).map_err(|e| e.to_string())?;
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                collect_files(&path, base, files)?;
            } else {
                files.push(rel_str);
            }
        }
        Ok(())
    }

    let mut old_files = Vec::new();
    let mut new_files = Vec::new();
    if old_dir.exists() {
        collect_files(old_dir, old_dir, &mut old_files)?;
    }
    if new_dir.exists() {
        collect_files(new_dir, new_dir, &mut new_files)?;
    }

    if old_files.len() > MAX_DIFF_DIR_TOTAL_FILES || new_files.len() > MAX_DIFF_DIR_TOTAL_FILES {
        return Err(format!(
            "Directory diff exceeded maximum file count ({}). Left: {}, Right: {}.",
            MAX_DIFF_DIR_TOTAL_FILES,
            old_files.len(),
            new_files.len()
        ));
    }

    let old_set: std::collections::HashSet<String> = old_files.iter().cloned().collect();
    let new_set: std::collections::HashSet<String> = new_files.iter().cloned().collect();

    for f in &old_files {
        if !new_set.contains(f) {
            only_in_left.push(f.clone());
        }
    }
    for f in &new_files {
        if !old_set.contains(f) {
            only_in_right.push(f.clone());
        }
    }
    for f in old_files.iter().filter(|f| new_set.contains(*f)) {
        let old_meta = std::fs::metadata(old_dir.join(f));
        let new_meta = std::fs::metadata(new_dir.join(f));
        let old_size = old_meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let new_size = new_meta.as_ref().map(|m| m.len()).unwrap_or(0);
        if old_size > MAX_DIFF_DIR_FILE_SIZE || new_size > MAX_DIFF_DIR_FILE_SIZE {
            unreadable.push(format!(
                "{}: file size exceeds {} MB limit",
                f,
                MAX_DIFF_DIR_FILE_SIZE / (1024 * 1024)
            ));
            continue;
        }
        let old_content = match std::fs::read(old_dir.join(f)) {
            Ok(c) => c,
            Err(e) => {
                unreadable.push(format!("{} (left): {}", f, e));
                continue;
            }
        };
        let new_content = match std::fs::read(new_dir.join(f)) {
            Ok(c) => c,
            Err(e) => {
                unreadable.push(format!("{} (right): {}", f, e));
                continue;
            }
        };
        if old_content == new_content {
            identical.push(f.clone());
        } else {
            modified.push(f.clone());
        }
    }

    let result = DirectoryDiffResult {
        only_in_left,
        only_in_right,
        modified,
        identical,
        unreadable,
    };
    serde_json::to_string_pretty(&result).map_err(|e| e.to_string())
}

use rmcp::handler::server::wrapper::Parameters;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_diff_compare_text_summary() {
        let params = Parameters(DiffParams {
            operation: "compare_text".to_string(),
            old_text: Some("line1\nline2\nline3".to_string()),
            new_text: Some("line1\nmodified\nline3".to_string()),
            old_path: None,
            new_path: None,
            file_path: None,
            output_format: Some("summary".to_string()),
            context_lines: None,
            ignore_whitespace: None,
            ignore_case: None,
            max_output_lines: None,
            word_level: None,
            ignore_blank_lines: None,
        });
        let result = diff(params, Path::new(".")).await;
        assert!(result.is_ok());
        let text = result.unwrap().content[0].as_text().unwrap().text.clone();
        assert!(text.contains("Added") || text.contains("Removed") || text.contains("Modified"));
    }

    #[tokio::test]
    async fn test_diff_compare_text_unified() {
        let params = Parameters(DiffParams {
            operation: "compare_text".to_string(),
            old_text: Some("a\nb\nc".to_string()),
            new_text: Some("a\nB\nc".to_string()),
            old_path: None,
            new_path: None,
            file_path: None,
            output_format: None,
            context_lines: None,
            ignore_whitespace: None,
            ignore_case: Some(true),
            max_output_lines: None,
            word_level: None,
            ignore_blank_lines: None,
        });
        let result = diff(params, Path::new(".")).await;
        assert!(result.is_ok());
        let text = result.unwrap().content[0].as_text().unwrap().text.clone();
        // With ignore_case=true, b and B should match
        assert!(
            text.contains("No differences")
                || text.is_empty()
                || text.contains("No differences found")
        );
    }

    #[test]
    fn test_normalize_text_two_empty_lines() {
        // Regression test: "\n\n" with ignore_ws should not become ""
        let result = normalize_text("\n\n", true, false, false);
        assert_eq!(result, "\n");
    }

    #[test]
    fn test_normalize_text_single_empty_line() {
        let result = normalize_text("\n", true, false, false);
        assert_eq!(result, "\n");
    }

    #[test]
    fn test_normalize_text_trailing_newlines_preserved() {
        // "a\n" and "a\n\n" should both normalize to "a\n"
        assert_eq!(normalize_text("a\n", true, false, false), "a\n");
        assert_eq!(normalize_text("a\n\n", true, false, false), "a\n");
    }

    #[test]
    fn test_normalize_text_no_trailing_newline() {
        assert_eq!(normalize_text("a", true, false, false), "a");
    }

    #[test]
    fn test_normalize_text_consecutive_blank_lines_mid_text() {
        // Blank lines in the middle should be preserved when ignore_ws=true
        assert_eq!(normalize_text("a\n\n\nb", true, false, false), "a\n\n\nb");
    }

    #[test]
    fn test_normalize_text_ignore_blanks() {
        // ignore_blanks should filter out blank lines entirely
        assert_eq!(normalize_text("a\n\n\nb", false, false, true), "a\nb");
    }

    /// A-W-01: ignore_whitespace collapses every whitespace run, not just the
    /// trailing one.
    #[test]
    fn aw01_normalize_text_collapses_inner_whitespace() {
        assert_eq!(normalize_text("a  b\n", true, false, false), "a b\n");
        assert_eq!(normalize_text("  a\tb \n", true, false, false), "a b\n");
        assert_eq!(normalize_text("a b", true, false, false), "a b");
        assert_eq!(normalize_text("a  b", false, false, false), "a  b");
    }

    /// Create a repository with one commit inside `parent` and return its path.
    ///
    /// P2-5 (fix2-git bat 2): the repository is built with the built-in libgit2
    /// engine, so these tests no longer require a system git binary.
    fn init_repo_with_commit(parent: &Path) -> std::path::PathBuf {
        let repo_path = parent.join("repo");
        std::fs::create_dir_all(&repo_path).expect("repo dir");
        let repo = git2::Repository::init(&repo_path).expect("init repository");
        {
            let mut config = repo.config().expect("repo config");
            config.set_str("user.name", "Test User").expect("set name");
            config
                .set_str("user.email", "test@test.com")
                .expect("set email");
        }
        std::fs::write(repo_path.join("tracked.txt"), "line1\nline2\n").expect("tracked file");
        let mut index = repo.index().expect("index");
        index.add_path(Path::new("tracked.txt")).expect("add path");
        index.write().expect("write index");
        let tree_id = index.write_tree().expect("write tree");
        let tree = repo.find_tree(tree_id).expect("find tree");
        let signature = git2::Signature::now("Test User", "test@test.com").expect("signature");
        repo.commit(Some("HEAD"), &signature, &signature, "init", &tree, &[])
            .expect("commit");
        repo_path
    }

    /// Build a `git_diff_file` request for `target`.
    fn git_diff_params(target: &Path) -> Parameters<DiffParams> {
        Parameters(DiffParams {
            operation: "git_diff_file".to_string(),
            old_text: None,
            new_text: None,
            old_path: None,
            new_path: None,
            file_path: Some(target.to_string_lossy().to_string()),
            output_format: None,
            context_lines: None,
            ignore_whitespace: None,
            ignore_case: None,
            max_output_lines: None,
            word_level: None,
            ignore_blank_lines: None,
        })
    }

    /// fix2 P2-5: `git_diff_file` must work when the server working directory is
    /// not itself a repository while the target file lives in a repository in
    /// one of its subdirectories (the reported deployment shape), without any
    /// system git binary (libgit2-only path).
    #[tokio::test]
    async fn test_git_diff_file_from_non_repo_working_dir() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        let repo = init_repo_with_commit(temp_dir.path());
        let target = repo.join("tracked.txt");
        std::fs::write(&target, "line1\nCHANGED\n").expect("modified tracked file");

        let result = diff(git_diff_params(&target), temp_dir.path())
            .await
            .expect("git_diff_file succeeds from a non-repo working directory");
        let text = result.content[0]
            .as_text()
            .expect("text content")
            .text
            .clone();
        assert!(text.contains("CHANGED"), "worktree change rendered: {text}");
    }

    /// fix2 P2-5: an untracked file still takes the explicit error branch.
    #[tokio::test]
    async fn test_git_diff_file_untracked_file_reports_clearly() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        let repo = init_repo_with_commit(temp_dir.path());
        let target = repo.join("untracked.txt");
        std::fs::write(&target, "new content\n").expect("untracked file");

        let err = match diff(git_diff_params(&target), temp_dir.path()).await {
            Ok(_) => panic!("an untracked file must not diff"),
            Err(e) => e,
        };
        assert!(err.contains("not tracked in git"), "{err}");
    }

    /// fix2 P2-5: a target outside any repository reports the repository error
    /// rather than a raw subprocess failure.
    #[tokio::test]
    async fn test_git_diff_file_outside_repository_reports_clearly() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        let target = temp_dir.path().join("loose.txt");
        std::fs::write(&target, "loose\n").expect("loose file");

        let err = match diff(git_diff_params(&target), temp_dir.path()).await {
            Ok(_) => panic!("a file outside a repository must not diff"),
            Err(e) => e,
        };
        assert!(err.contains("Not a git repository"), "{err}");
    }
}

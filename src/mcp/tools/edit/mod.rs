use crate::tool_err;
use crate::utils::file_utils::{ensure_path_within_working_dir, strip_unc_prefix};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;

pub mod text;

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct FileEditOperation {
    #[schemars(description = "The file path to edit")]
    pub path: String,
    #[schemars(
        description = "Edit mode: string_replace (default), line_replace, insert, delete, patch"
    )]
    pub mode: Option<String>,

    // string_replace mode
    #[schemars(description = "String to find (exact match).")]
    pub old_string: Option<String>,
    #[schemars(description = "Replacement string.")]
    pub new_string: Option<String>,
    #[schemars(description = "Which occurrence: 1=first, 2=second, 0=all.")]
    pub occurrence: Option<usize>,

    // line_replace / insert / delete mode
    #[schemars(description = "Start line number (1-based).")]
    pub start_line: Option<usize>,
    #[schemars(description = "End line number (1-based).")]
    pub end_line: Option<usize>,

    // patch mode
    #[schemars(description = "Unified diff patch string.")]
    pub patch: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct EditParams {
    #[schemars(description = "List of file edit operations.")]
    pub operations: Vec<FileEditOperation>,
}

#[derive(Debug, Serialize)]
pub(crate) struct FileEditResult {
    pub(crate) file: String,
    pub(crate) success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) replacements: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) lines: Option<Vec<usize>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) inserted_lines: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) deleted_lines: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) preview: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) total_lines: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) created: Option<bool>,
}

pub async fn file_edit(
    params: Parameters<EditParams>,
    working_dir: &Path,
) -> Result<CallToolResult, String> {
    let params = params.0;

    // Operations run strictly in input order: each one reads the file, applies
    // its change in memory and writes the whole file back, so concurrent
    // execution made same-file operations race and silently drop all but the
    // last write (fix2 P1-1). Sequential execution also means a later operation
    // sees the earlier operations' results.
    let mut results = Vec::with_capacity(params.operations.len());
    for op in params.operations {
        results.push(edit_single_file(op, working_dir).await);
    }

    let json = serde_json::to_string_pretty(&results).map_err(|e| e.to_string())?;
    Ok(CallToolResult::success(vec![
        rmcp::model::ContentBlock::text(json),
    ]))
}

async fn edit_single_file(op: FileEditOperation, working_dir: &Path) -> FileEditResult {
    let mode = op.mode.as_deref().unwrap_or("string_replace");
    let path = Path::new(&op.path);

    let canonical_path = match ensure_path_within_working_dir(path, working_dir) {
        Ok(p) => p,
        Err(e) => {
            return FileEditResult {
                file: op.path,
                success: false,
                error: Some(e),
                mode: Some(mode.to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let file_exists = canonical_path.exists() && canonical_path.is_file();

    // Office documents moved to the Office tool (D-17): guide old calls there
    // instead of the removed office_*/pdf_* modes. Plain String guidance, not
    // tool_err! (matches the existing guidance-style errors in this module).
    if let Some(office_type) = office_extension(&canonical_path) {
        return FileEditResult {
            file: strip_unc_prefix(&canonical_path.to_string_lossy()),
            success: false,
            error: Some(format!(
                "Editing {} documents moved to the Office tool (v0.5+): call Office with operation=\"insert|replace|...\", file_type=\"{}\".",
                office_type.to_uppercase(),
                office_type
            )),
            mode: Some(mode.to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }

    // Plain text files
    let can_create_new = matches!(mode, "string_replace" | "line_replace" | "insert");

    if !file_exists {
        if !can_create_new {
            return FileEditResult {
                file: strip_unc_prefix(&canonical_path.to_string_lossy()),
                success: false,
                error: Some(format!("File '{}' does not exist", op.path)),
                mode: Some(mode.to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            };
        }

        let new_content = match op.new_string.as_deref() {
            Some(s) => s,
            None => {
                return FileEditResult {
                    file: strip_unc_prefix(&canonical_path.to_string_lossy()),
                    success: false,
                    error: Some(format!(
                        "new_string is required to create new file '{}'",
                        op.path
                    )),
                    mode: Some(mode.to_string()),
                    replacements: None,
                    lines: None,
                    inserted_lines: None,
                    deleted_lines: None,
                    preview: None,
                    total_lines: None,
                    created: None,
                }
            }
        };

        if let Some(parent) = canonical_path.parent() {
            if let Err(e) = tokio::fs::create_dir_all(parent).await {
                return FileEditResult {
                    file: strip_unc_prefix(&canonical_path.to_string_lossy()),
                    success: false,
                    error: Some(tool_err!(
                        format!("create parent directories for '{}'", op.path),
                        e
                    )),
                    mode: Some(mode.to_string()),
                    replacements: None,
                    lines: None,
                    inserted_lines: None,
                    deleted_lines: None,
                    preview: None,
                    total_lines: None,
                    created: None,
                };
            }
        }

        if let Err(e) = tokio::fs::write(&canonical_path, new_content).await {
            return FileEditResult {
                file: strip_unc_prefix(&canonical_path.to_string_lossy()),
                success: false,
                error: Some(tool_err!(format!("write file '{}'", op.path), e)),
                mode: Some(mode.to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            };
        }

        let total_lines = new_content.lines().count();
        let preview = build_preview(new_content, None);

        return FileEditResult {
            file: strip_unc_prefix(&canonical_path.to_string_lossy()),
            success: true,
            error: None,
            mode: Some(mode.to_string()),
            replacements: Some(0),
            lines: None,
            inserted_lines: Some(total_lines),
            deleted_lines: Some(0),
            preview: Some(preview),
            total_lines: Some(total_lines),
            created: Some(true),
        };
    }

    let content = match tokio::fs::read_to_string(&canonical_path).await {
        Ok(c) => c,
        Err(e) => {
            return FileEditResult {
                file: strip_unc_prefix(&canonical_path.to_string_lossy()),
                success: false,
                error: Some(tool_err!(
                    format!("read file '{}'", canonical_path.display()),
                    e
                )),
                mode: Some(mode.to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let result = match mode {
        "string_replace" => text::string_replace_mode(&content, &op, &canonical_path).await,
        "line_replace" => text::line_replace_mode(&content, &op, &canonical_path).await,
        "insert" => text::insert_mode(&content, &op, &canonical_path).await,
        "delete" => text::delete_mode(&content, &op, &canonical_path).await,
        "patch" => text::patch_mode(&content, &op, &canonical_path).await,
        _ => {
            return FileEditResult {
                file: strip_unc_prefix(&canonical_path.to_string_lossy()),
                success: false,
                error: Some(format!(
                    "Invalid edit mode '{}'. Use string_replace, line_replace, insert, delete, or patch.",
                    mode
                )),
                mode: Some(mode.to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    match result {
        Ok(mut r) => {
            r.file = strip_unc_prefix(&canonical_path.to_string_lossy());
            r
        }
        Err(e) => FileEditResult {
            file: strip_unc_prefix(&canonical_path.to_string_lossy()),
            success: false,
            error: Some(e),
            mode: Some(mode.to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        },
    }
}

/// Map an office file extension to the Office tool's `file_type` value.
fn office_extension(path: &Path) -> Option<&'static str> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "doc" | "docx" => Some("docx"),
        "ppt" | "pptx" => Some("pptx"),
        "xls" | "xlsx" => Some("xlsx"),
        "pdf" => Some("pdf"),
        _ => None,
    }
}

// ============================================================================
// Preview helpers
// ============================================================================
pub(crate) fn build_preview(content: &str, around_line: Option<usize>) -> Vec<String> {
    let lines: Vec<&str> = content.lines().collect();
    let total_lines = lines.len();
    let preview_start = around_line
        .map(|l| l.saturating_sub(2))
        .unwrap_or(0)
        .min(total_lines);
    let preview_end = (preview_start + 5).min(total_lines);

    lines[preview_start..preview_end]
        .iter()
        .enumerate()
        .map(|(i, line)| format!("{:4} | {}", preview_start + i + 1, line))
        .collect()
}

pub(crate) fn build_preview_at(content: &str, start_idx: usize) -> Vec<String> {
    let lines: Vec<&str> = content.lines().collect();
    let total_lines = lines.len();
    let preview_start = start_idx.min(total_lines);
    let preview_end = (preview_start + 5).min(total_lines);

    lines[preview_start..preview_end]
        .iter()
        .enumerate()
        .map(|(i, line)| format!("{:4} | {}", preview_start + i + 1, line))
        .collect()
}

// ============================================================================
// Tests
// ============================================================================
#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn make_params(operations: Vec<FileEditOperation>) -> EditParams {
        EditParams { operations }
    }

    /// Parse the `CallToolResult` wrapper down to the per-operation JSON array.
    fn results_json(result: CallToolResult) -> serde_json::Value {
        let outer = serde_json::to_value(&result).unwrap();
        let text = outer["content"][0]["text"].as_str().unwrap();
        serde_json::from_str(text).unwrap()
    }

    fn string_replace_op(path: &Path, old: &str, new: &str) -> FileEditOperation {
        FileEditOperation {
            path: path.to_string_lossy().to_string(),
            mode: Some("string_replace".to_string()),
            old_string: Some(old.to_string()),
            new_string: Some(new.to_string()),
            occurrence: Some(1),
            start_line: None,
            end_line: None,
            patch: None,
        }
    }

    #[tokio::test]
    async fn test_string_replace_single() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        tokio::fs::write(&file_path, "Hello World\nFoo Bar\nHello World")
            .await
            .unwrap();

        let params = make_params(vec![FileEditOperation {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("string_replace".to_string()),
            old_string: Some("Hello World".to_string()),
            new_string: Some("Hi Universe".to_string()),
            occurrence: Some(1),
            start_line: None,
            end_line: None,
            patch: None,
        }]);

        let result = file_edit(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());

        let content = tokio::fs::read_to_string(&file_path).await.unwrap();
        assert_eq!(content, "Hi Universe\nFoo Bar\nHello World");
    }

    #[tokio::test]
    async fn test_line_replace() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        tokio::fs::write(&file_path, "line1\nline2\nline3\nline4\nline5\n")
            .await
            .unwrap();

        let params = make_params(vec![FileEditOperation {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("line_replace".to_string()),
            old_string: None,
            new_string: Some("replaced2\nreplaced3".to_string()),
            occurrence: None,
            start_line: Some(2),
            end_line: Some(3),
            patch: None,
        }]);

        let result = file_edit(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());

        let content = tokio::fs::read_to_string(&file_path).await.unwrap();
        assert_eq!(content, "line1\nreplaced2\nreplaced3\nline4\nline5\n");
    }

    #[tokio::test]
    async fn test_insert() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        tokio::fs::write(&file_path, "line1\nline2\n")
            .await
            .unwrap();

        let params = make_params(vec![FileEditOperation {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("insert".to_string()),
            old_string: None,
            new_string: Some("inserted\n".to_string()),
            occurrence: None,
            start_line: Some(2),
            end_line: None,
            patch: None,
        }]);

        let result = file_edit(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());

        let content = tokio::fs::read_to_string(&file_path).await.unwrap();
        assert_eq!(content, "line1\ninserted\nline2\n");
    }

    #[tokio::test]
    async fn test_delete() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        tokio::fs::write(&file_path, "line1\nline2\nline3\nline4\n")
            .await
            .unwrap();

        let params = make_params(vec![FileEditOperation {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("delete".to_string()),
            old_string: None,
            new_string: None,
            occurrence: None,
            start_line: Some(2),
            end_line: Some(3),
            patch: None,
        }]);

        let result = file_edit(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());

        let content = tokio::fs::read_to_string(&file_path).await.unwrap();
        assert_eq!(content, "line1\nline4\n");
    }

    #[tokio::test]
    async fn test_patch_mode() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        tokio::fs::write(&file_path, "line1\nline2\nline3\nline4\n")
            .await
            .unwrap();

        let patch = r#"--- a/test.txt
+++ b/test.txt
@@ -1,4 +1,4 @@
 line1
-line2
+line2_modified
 line3
-line4
+line4_modified
"#;

        let params = make_params(vec![FileEditOperation {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("patch".to_string()),
            old_string: None,
            new_string: None,
            occurrence: None,
            start_line: None,
            end_line: None,
            patch: Some(patch.to_string()),
        }]);

        let result = file_edit(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());

        let content = tokio::fs::read_to_string(&file_path).await.unwrap();
        assert!(content.contains("line2_modified"));
        assert!(content.contains("line4_modified"));
    }

    #[tokio::test]
    async fn test_patch_mode_multi_hunk() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        tokio::fs::write(&file_path, "a\nb\nc\nd\ne\nf\n")
            .await
            .unwrap();

        let patch = r#"--- a/test.txt
+++ b/test.txt
@@ -1,2 +1,2 @@
 a
-b
+B
@@ -5,2 +5,2 @@
 e
-f
+F
"#;

        let params = make_params(vec![FileEditOperation {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("patch".to_string()),
            old_string: None,
            new_string: None,
            occurrence: None,
            start_line: None,
            end_line: None,
            patch: Some(patch.to_string()),
        }]);

        let result = file_edit(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok(), "{:?}", result);

        let content = tokio::fs::read_to_string(&file_path).await.unwrap();
        assert_eq!(content, "a\nB\nc\nd\ne\nF\n");
    }

    // ---- B1: CRLF round-trip in string_replace mode ----

    #[tokio::test]
    async fn test_string_replace_crlf_roundtrip() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("crlf.txt");
        tokio::fs::write(&file_path, b"Hello\r\nWorld\r\n")
            .await
            .unwrap();

        let params = make_params(vec![FileEditOperation {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("string_replace".to_string()),
            old_string: Some("World".to_string()),
            new_string: Some("Rust".to_string()),
            occurrence: Some(1),
            start_line: None,
            end_line: None,
            patch: None,
        }]);

        let result = file_edit(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok(), "{:?}", result);

        // Byte-level: write-back must still be pure CRLF with no \r\r\n
        let bytes = tokio::fs::read(&file_path).await.unwrap();
        assert_eq!(bytes, b"Hello\r\nRust\r\n");
    }

    #[tokio::test]
    async fn test_string_replace_crlf_not_found_hint() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("crlf2.txt");
        tokio::fs::write(&file_path, b"Hello\r\nWorld\r\n")
            .await
            .unwrap();

        let params = make_params(vec![FileEditOperation {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("string_replace".to_string()),
            old_string: Some("Missing text".to_string()),
            new_string: Some("x".to_string()),
            occurrence: Some(1),
            start_line: None,
            end_line: None,
            patch: None,
        }]);

        let result = file_edit(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());

        let json = serde_json::to_string(&result.unwrap()).unwrap();
        assert!(json.contains("Could not find the specified old_string"));
        assert!(
            json.contains("CRLF"),
            "error should carry the line-ending hint: {}",
            json
        );
    }

    #[tokio::test]
    async fn test_string_replace_mixed_endings_preserved() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("mixed.txt");
        tokio::fs::write(&file_path, b"a\r\nb\nc\r\n")
            .await
            .unwrap();

        let params = make_params(vec![FileEditOperation {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("string_replace".to_string()),
            old_string: Some("b".to_string()),
            new_string: Some("B".to_string()),
            occurrence: Some(1),
            start_line: None,
            end_line: None,
            patch: None,
        }]);

        let result = file_edit(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok(), "{:?}", result);

        // Mixed file is never converted: original byte pattern preserved
        let bytes = tokio::fs::read(&file_path).await.unwrap();
        assert_eq!(bytes, b"a\r\nB\nc\r\n");
    }

    #[tokio::test]
    async fn test_string_replace_mixed_lf_old_string_matches_bare_lf_region() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("mixed2.txt");
        tokio::fs::write(&file_path, b"a\r\nb\nc\r\n")
            .await
            .unwrap();

        let params = make_params(vec![FileEditOperation {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("string_replace".to_string()),
            // LF old_string matches the bare-\n region of a mixed file
            // (mixed files are never converted); CRLF bytes elsewhere survive.
            old_string: Some("b\nc".to_string()),
            new_string: Some("X".to_string()),
            occurrence: Some(1),
            start_line: None,
            end_line: None,
            patch: None,
        }]);

        let result = file_edit(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok(), "{:?}", result);

        let bytes = tokio::fs::read(&file_path).await.unwrap();
        assert_eq!(bytes, b"a\r\nX\r\n");
    }

    #[tokio::test]
    async fn test_string_replace_mixed_explicit_crlf_old_string_matches_verbatim() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("mixed3.txt");
        tokio::fs::write(&file_path, b"a\r\nb\r\nc\n")
            .await
            .unwrap();

        let params = make_params(vec![FileEditOperation {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("string_replace".to_string()),
            // Explicit \r\n in old_string: mixed files are never converted, so
            // the match happens against the original bytes verbatim.
            old_string: Some("b\r\nc".to_string()),
            new_string: Some("X".to_string()),
            occurrence: Some(1),
            start_line: None,
            end_line: None,
            patch: None,
        }]);

        let result = file_edit(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok(), "{:?}", result);

        let bytes = tokio::fs::read(&file_path).await.unwrap();
        assert_eq!(bytes, b"a\r\nX\n");
    }

    #[tokio::test]
    async fn test_string_replace_lf_file_explicit_crlf_old_string_not_found() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("lf_crlf_old.txt");
        tokio::fs::write(&file_path, b"a\nb\nc\n").await.unwrap();

        let params = make_params(vec![FileEditOperation {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("string_replace".to_string()),
            // Explicit \r\n old_string never matches a pure-LF file; the
            // not-found error carries no CRLF hint (the file has no \r).
            old_string: Some("b\r\nc".to_string()),
            new_string: Some("X".to_string()),
            occurrence: Some(1),
            start_line: None,
            end_line: None,
            patch: None,
        }]);

        let result = file_edit(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok(), "{:?}", result);

        let json = serde_json::to_string(&result.unwrap()).unwrap();
        assert!(json.contains("Could not find the specified old_string"));
        assert!(
            !json.contains("CRLF"),
            "pure-LF file must not get the CRLF hint: {}",
            json
        );

        // Not-found leaves the file untouched.
        let bytes = tokio::fs::read(&file_path).await.unwrap();
        assert_eq!(bytes, b"a\nb\nc\n");
    }

    #[tokio::test]
    async fn test_string_replace_crlf_file_explicit_crlf_old_string_not_found_with_hint() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("crlf3.txt");
        tokio::fs::write(&file_path, b"a\r\nb\r\nc\r\n")
            .await
            .unwrap();

        let params = make_params(vec![FileEditOperation {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("string_replace".to_string()),
            // Pure-CRLF files are matched on their LF view, so an old_string
            // carrying literal \r\n never matches: not-found error must carry
            // the CRLF line-ending hint.
            old_string: Some("b\r\nc".to_string()),
            new_string: Some("X".to_string()),
            occurrence: Some(1),
            start_line: None,
            end_line: None,
            patch: None,
        }]);

        let result = file_edit(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok(), "{:?}", result);

        let json = serde_json::to_string(&result.unwrap()).unwrap();
        assert!(json.contains("Could not find the specified old_string"));
        assert!(
            json.contains("CRLF"),
            "error should carry the line-ending hint: {}",
            json
        );

        // Not-found leaves the file untouched.
        let bytes = tokio::fs::read(&file_path).await.unwrap();
        assert_eq!(bytes, b"a\r\nb\r\nc\r\n");
    }

    // ---- B2: error message enhancements ----

    #[tokio::test]
    async fn test_string_replace_old_equals_new_early_exit() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("same.txt");
        tokio::fs::write(&file_path, b"Hello\r\nWorld\r\n")
            .await
            .unwrap();

        let params = make_params(vec![FileEditOperation {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("string_replace".to_string()),
            old_string: Some("World".to_string()),
            new_string: Some("World".to_string()),
            occurrence: Some(1),
            start_line: None,
            end_line: None,
            patch: None,
        }]);

        let result = file_edit(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());

        // Early exit: no write happens, error carries the exact message.
        let json = serde_json::to_string(&result.unwrap()).unwrap();
        assert!(
            json.contains("No changes to make: old_string and new_string are exactly the same."),
            "{}",
            json
        );
        let bytes = tokio::fs::read(&file_path).await.unwrap();
        assert_eq!(bytes, b"Hello\r\nWorld\r\n");
    }

    #[tokio::test]
    async fn test_string_replace_not_found_out_of_date_hint() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("crlf_outdated.txt");
        tokio::fs::write(&file_path, b"Hello\r\nWorld\r\n")
            .await
            .unwrap();

        let params = make_params(vec![FileEditOperation {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("string_replace".to_string()),
            old_string: Some("Missing text".to_string()),
            new_string: Some("x".to_string()),
            occurrence: Some(1),
            start_line: None,
            end_line: None,
            patch: None,
        }]);

        let result = file_edit(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());

        // File contains \r: both the out-of-date hint (base message) and the
        // CRLF line-ending hint must appear.
        let json = serde_json::to_string(&result.unwrap()).unwrap();
        assert!(
            json.contains("contents may be out of date, please Read again"),
            "{}",
            json
        );
        assert!(json.contains("CRLF"), "{}", json);
        let bytes = tokio::fs::read(&file_path).await.unwrap();
        assert_eq!(bytes, b"Hello\r\nWorld\r\n");
    }

    #[tokio::test]
    async fn test_string_replace_occurrence_exceeds_limit_hint() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("occ.txt");
        tokio::fs::write(&file_path, "one two three\n")
            .await
            .unwrap();

        let params = make_params(vec![FileEditOperation {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("string_replace".to_string()),
            // "o" occurs 2 times ("one", "two"); occurrence 3 exceeds the limit.
            old_string: Some("o".to_string()),
            new_string: Some("O".to_string()),
            occurrence: Some(3),
            start_line: None,
            end_line: None,
            patch: None,
        }]);

        let result = file_edit(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());

        let json = serde_json::to_string(&result.unwrap()).unwrap();
        assert!(json.contains("Requested occurrence 3"), "{}", json);
        assert!(json.contains("Use occurrence=0 to replace all"), "{}", json);
        let bytes = tokio::fs::read(&file_path).await.unwrap();
        assert_eq!(bytes, b"one two three\n");
    }

    // ---- T11 (Edit face): office documents redirect to the Office tool ----

    #[tokio::test]
    async fn test_file_edit_office_file_redirects_to_office_tool() {
        let temp_dir = TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("legacy.docx");
        tokio::fs::write(&docx_path, b"not a real docx")
            .await
            .unwrap();

        let params = make_params(vec![FileEditOperation {
            path: docx_path.to_string_lossy().to_string(),
            mode: Some("office_insert".to_string()),
            old_string: None,
            new_string: None,
            occurrence: None,
            start_line: None,
            end_line: None,
            patch: None,
        }]);

        let result = file_edit(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        let json = serde_json::to_string(&result.unwrap()).unwrap();
        let outer: serde_json::Value = serde_json::from_str(&json).unwrap();
        let inner = outer["content"][0]["text"].as_str().unwrap();
        assert!(
            inner.contains("moved to the Office tool (v0.5+)"),
            "{}",
            inner
        );
        assert!(inner.contains("file_type=\\\"docx\\\""), "{}", inner);
        assert!(inner.contains("Editing DOCX documents"), "{}", inner);
        // Plain guidance string, not a tool_err! "Failed to ..." system error.
        assert!(!inner.contains("Failed to"), "{}", inner);
    }

    // ---- fix2 batch 1 (P1-1): same-file operations apply in input order ----

    #[tokio::test]
    async fn test_same_file_multi_operations_apply_sequentially() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("epsilon.txt");
        tokio::fs::write(
            &file_path,
            "AAA marker one\nBBB marker two\nCCC marker three\n",
        )
        .await
        .unwrap();

        let params = make_params(vec![
            string_replace_op(&file_path, "AAA", "XXX"),
            string_replace_op(&file_path, "BBB", "YYY"),
            string_replace_op(&file_path, "CCC", "ZZZ"),
        ]);

        let result = file_edit(Parameters(params), temp_dir.path())
            .await
            .unwrap();
        let results = results_json(result);
        for index in 0..3 {
            assert!(
                results[index]["success"].as_bool().unwrap_or(false),
                "operation {index} failed: {results}"
            );
        }

        // The second operation's preview must already contain the first
        // operation's result: later operations build on earlier ones.
        let second_preview = results[1]["preview"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line.as_str().unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            second_preview.contains("XXX marker one"),
            "preview must be cumulative: {second_preview}"
        );

        let content = tokio::fs::read_to_string(&file_path).await.unwrap();
        assert_eq!(
            content,
            "XXX marker one\nYYY marker two\nZZZ marker three\n"
        );
    }

    #[tokio::test]
    async fn test_same_file_mixed_modes_sequential() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("alpha.txt");
        tokio::fs::write(
            &file_path,
            "line1 alpha start\nline2 keep this\nline3 replace target\nline4 middle line\nline5 last line\n",
        )
        .await
        .unwrap();

        let params = make_params(vec![
            string_replace_op(&file_path, "line3 replace target", "line3 REPLACED"),
            FileEditOperation {
                path: file_path.to_string_lossy().to_string(),
                mode: Some("line_replace".to_string()),
                old_string: None,
                new_string: Some("line5 tail".to_string()),
                occurrence: None,
                start_line: Some(5),
                end_line: Some(5),
                patch: None,
            },
            FileEditOperation {
                path: file_path.to_string_lossy().to_string(),
                mode: Some("delete".to_string()),
                old_string: None,
                new_string: None,
                occurrence: None,
                start_line: Some(2),
                end_line: Some(2),
                patch: None,
            },
            FileEditOperation {
                path: file_path.to_string_lossy().to_string(),
                mode: Some("insert".to_string()),
                old_string: None,
                new_string: Some("line2b inserted".to_string()),
                occurrence: None,
                start_line: Some(2),
                end_line: None,
                patch: None,
            },
        ]);

        let result = file_edit(Parameters(params), temp_dir.path())
            .await
            .unwrap();
        let results = results_json(result);
        for index in 0..4 {
            assert!(
                results[index]["success"].as_bool().unwrap_or(false),
                "operation {index} failed: {results}"
            );
        }

        // Expected text = the four modes applied by hand one after another,
        // each seeing the previous mode's content and line numbering.
        let content = tokio::fs::read_to_string(&file_path).await.unwrap();
        assert_eq!(
            content,
            "line1 alpha start\nline2b inserted\nline3 REPLACED\nline4 middle line\nline5 tail\n"
        );
    }

    #[tokio::test]
    async fn test_multi_file_results_order_preserved() {
        let temp_dir = TempDir::new().unwrap();
        let zb = temp_dir.path().join("zb.txt");
        let aa = temp_dir.path().join("aa.txt");
        tokio::fs::write(&zb, "first file\n").await.unwrap();
        tokio::fs::write(&aa, "second file\n").await.unwrap();

        // Input order is deliberately not alphabetical: results must follow the
        // request order, not any internal ordering.
        let params = make_params(vec![
            string_replace_op(&zb, "first file", "FIRST FILE"),
            string_replace_op(&aa, "second file", "SECOND FILE"),
        ]);

        let result = file_edit(Parameters(params), temp_dir.path())
            .await
            .unwrap();
        let results = results_json(result);
        let files: Vec<&str> = results
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["file"].as_str().unwrap())
            .collect();
        assert_eq!(files.len(), 2);
        assert!(files[0].ends_with("zb.txt"), "{files:?}");
        assert!(files[1].ends_with("aa.txt"), "{files:?}");

        assert_eq!(
            tokio::fs::read_to_string(&zb).await.unwrap(),
            "FIRST FILE\n"
        );
        assert_eq!(
            tokio::fs::read_to_string(&aa).await.unwrap(),
            "SECOND FILE\n"
        );
    }
}

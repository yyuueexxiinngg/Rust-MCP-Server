use crate::tool_err;
use crate::utils::file_utils::{
    ensure_path_within_working_dir, resolve_write_path, strip_unc_prefix,
};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

const MAX_FILE_SIZE: usize = 100 * 1024 * 1024;

/// Office file types the Office tool can create (used by the §8.1 migration
/// pointer for old Write office calls).
const OFFICE_FILE_TYPES: &[&str] = &["docx", "pptx", "xlsx", "pdf", "ipynb"];

/// Parameters of the removed Write office face (§6.5). They are no longer part
/// of the schema; a call that still sends them is captured by
/// [`WriteParams::extra`] and answered with the §8.1 migration pointer.
const REMOVED_OFFICE_PARAMS: &[&str] = &[
    "file_type",
    "docx_paragraphs",
    "xlsx_sheets",
    "pptx_slides",
    "ipynb_cells",
    "office_markdown",
    "office_csv",
];

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FileWriteItem {
    #[schemars(description = "The file path to write")]
    pub path: String,
    #[schemars(description = "The content to write")]
    pub content: String,
    #[schemars(description = "Write mode: new (default), append, or overwrite")]
    pub mode: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SheetInput {
    #[schemars(description = "Sheet name")]
    pub name: String,
    #[schemars(description = "Rows of values")]
    pub rows: Vec<Vec<String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SlideInput {
    #[schemars(description = "Slide title")]
    pub title: Option<String>,
    #[schemars(description = "Bullet points for slide content")]
    pub content: Option<Vec<String>>,
    #[schemars(
        description = "Slide layout: centeredTitle | titleAndContent (default) | twoColumn | sectionHeader | blank | titleOnly | titleAndBigContent"
    )]
    pub layout: Option<String>,
    #[schemars(
        description = "Slide elements (fix2-office batch 4): text_box | table | chart | image | shape | connector | background. Applied on top of title/content — the two forms coexist, elements last (D-4)."
    )]
    pub elements: Option<Vec<crate::mcp::tools::office::pptx_content::SlideElement>>,
    #[schemars(description = "Speaker notes (written to ppt/notesSlides/; empty means no notes)")]
    pub notes: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CellInput {
    #[schemars(description = "Cell type: code, markdown, or raw")]
    pub cell_type: String,
    #[schemars(description = "Source lines")]
    pub source: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WriteParams {
    #[schemars(description = "List of files to write concurrently (for text files)")]
    pub files: Vec<FileWriteItem>,

    /// Catch-all for parameters that are no longer part of the Write schema
    /// (the old office face: `file_type`, `office_markdown`, ...). They are
    /// answered with the §8.1 migration pointer instead of being silently
    /// ignored; the field is invisible in the tool schema.
    #[serde(flatten)]
    #[schemars(skip)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Serialize)]
struct FileWriteResult {
    path: String,
    success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bytes_written: Option<usize>,
}

pub async fn file_write(
    params: Parameters<WriteParams>,
    working_dir: &Path,
) -> Result<CallToolResult, String> {
    let params = params.0;
    let param_guidance = removed_office_param_guidance(&params);

    // fix2 batch 1: items targeting the same file run strictly in input order,
    // so `append` composes with an earlier `new`/`overwrite` and repeated writes
    // to one path resolve deterministically instead of racing (a concurrently
    // truncated append used to report success while its data was silently
    // discarded). Distinct files still run concurrently.
    let mut group_of: HashMap<String, usize> = HashMap::new();
    let mut groups: Vec<Vec<(usize, FileWriteItem)>> = Vec::new();
    for (index, item) in params.files.into_iter().enumerate() {
        let key = write_group_key(&item.path, working_dir);
        match group_of.get(&key) {
            Some(&group) => groups[group].push((index, item)),
            None => {
                group_of.insert(key, groups.len());
                groups.push(vec![(index, item)]);
            }
        }
    }

    let group_results = futures::future::join_all(groups.into_iter().map(|group| {
        let param_guidance = param_guidance.clone();
        async move {
            let mut results = Vec::with_capacity(group.len());
            for (index, item) in group {
                results.push((
                    index,
                    write_one_file(item, working_dir, param_guidance.clone()).await,
                ));
            }
            results
        }
    }))
    .await;

    // Grouping is an execution detail: results keep the caller's input order.
    let mut indexed: Vec<(usize, FileWriteResult)> = group_results.into_iter().flatten().collect();
    indexed.sort_by_key(|(index, _)| *index);
    let results: Vec<FileWriteResult> = indexed.into_iter().map(|(_, result)| result).collect();

    let json = serde_json::to_string_pretty(&results).map_err(|e| e.to_string())?;
    Ok(CallToolResult::success(vec![
        rmcp::model::ContentBlock::text(json),
    ]))
}

/// Group key for the per-file serialization in [`file_write`]: the resolved
/// target path, so different spellings of one file (relative/absolute,
/// `.`-components, or letter case on Windows) land in the same group. Paths
/// that fail resolution keep their raw spelling — those items can only fail
/// with the same error anyway, so their grouping is immaterial.
fn write_group_key(path: &str, working_dir: &Path) -> String {
    let resolved = match ensure_path_within_working_dir(Path::new(path), working_dir) {
        Ok(resolved) => resolved,
        Err(_) => return path.to_string(),
    };
    let key = strip_unc_prefix(&resolved.to_string_lossy());
    if cfg!(windows) {
        key.to_lowercase()
    } else {
        key
    }
}

/// §8.1: an Office path or a removed office parameter on the Write call is
/// answered with a migration pointer instead of being written as text.
async fn write_one_file(
    item: FileWriteItem,
    working_dir: &Path,
    param_guidance: Option<String>,
) -> FileWriteResult {
    if let Some(guidance) =
        param_guidance.or_else(|| office_extension(&item.path).map(office_create_guidance))
    {
        return FileWriteResult {
            path: item.path,
            success: false,
            error: Some(guidance),
            message: None,
            bytes_written: None,
        };
    }
    write_single_file(item, working_dir).await
}

fn office_create_guidance(file_type: &str) -> String {
    format!(
        "Creating {} files moved to the Office tool (v0.5+): call Office with operation=\"create\", file_type=\"{}\".",
        file_type.to_uppercase(),
        file_type
    )
}

fn office_extension(path: &str) -> Option<&'static str> {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "docx" => Some("docx"),
        "pptx" => Some("pptx"),
        "xlsx" => Some("xlsx"),
        "pdf" => Some("pdf"),
        "ipynb" => Some("ipynb"),
        _ => None,
    }
}

/// Detects parameters of the removed office face (`file_type` with an Office
/// value, or any office content parameter). A `file_type` outside the Office
/// set keeps the old behaviour (treated as a plain text write).
fn removed_office_param_guidance(params: &WriteParams) -> Option<String> {
    let declared = params
        .extra
        .get("file_type")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|ft| OFFICE_FILE_TYPES.contains(&ft.as_str()));
    let content_params: Vec<&str> = REMOVED_OFFICE_PARAMS
        .iter()
        .copied()
        .filter(|k| *k != "file_type" && params.extra.contains_key(*k))
        .collect();
    if declared.is_none() && content_params.is_empty() {
        return None;
    }
    let file_type = declared
        .or_else(|| {
            params
                .files
                .first()
                .and_then(|f| office_extension(&f.path))
                .map(str::to_string)
        })
        .unwrap_or_else(|| inferred_file_type(&content_params).to_string());
    Some(office_create_guidance(&file_type))
}

fn inferred_file_type(content_params: &[&str]) -> &'static str {
    for param in content_params {
        match *param {
            "docx_paragraphs" | "office_markdown" => return "docx",
            "xlsx_sheets" | "office_csv" => return "xlsx",
            "pptx_slides" => return "pptx",
            "ipynb_cells" => return "ipynb",
            _ => {}
        }
    }
    "docx"
}

async fn write_single_file(item: FileWriteItem, working_dir: &Path) -> FileWriteResult {
    if item.content.len() > MAX_FILE_SIZE {
        return FileWriteResult {
            path: item.path.clone(),
            success: false,
            error: Some(format!(
                "Content size {} exceeds maximum allowed size of {} bytes",
                item.content.len(),
                MAX_FILE_SIZE
            )),
            message: None,
            bytes_written: None,
        };
    }

    let mode = item.mode.as_deref().unwrap_or("new");

    let canonical_path = match resolve_write_path(&item.path, working_dir).await {
        Ok(p) => p,
        Err(e) => {
            return FileWriteResult {
                path: item.path,
                success: false,
                error: Some(e),
                message: None,
                bytes_written: None,
            }
        }
    };

    match mode {
        "new" | "append" | "overwrite" => {}
        _ => {
            return FileWriteResult {
                path: strip_unc_prefix(&canonical_path.to_string_lossy()),
                success: false,
                error: Some(format!(
                    "Invalid mode '{}'. Use 'new', 'append', or 'overwrite'.",
                    mode
                )),
                message: None,
                bytes_written: None,
            }
        }
    }

    let write_result = match mode {
        "new" => {
            match tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&canonical_path)
                .await
            {
                Ok(mut file) => {
                    use tokio::io::AsyncWriteExt;
                    file.write_all(item.content.as_bytes()).await
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    return FileWriteResult {
                        path: strip_unc_prefix(&canonical_path.to_string_lossy()),
                        success: false,
                        error: Some(format!(
                            "File '{}' already exists. Use 'overwrite' or 'append' mode.",
                            item.path
                        )),
                        message: None,
                        bytes_written: None,
                    };
                }
                Err(e) => Err(e),
            }
        }
        "overwrite" => tokio::fs::write(&canonical_path, &item.content).await,
        "append" => {
            use tokio::io::AsyncWriteExt;
            let mut file = match tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&canonical_path)
                .await
            {
                Ok(f) => f,
                Err(e) => {
                    return FileWriteResult {
                        path: strip_unc_prefix(&canonical_path.to_string_lossy()),
                        success: false,
                        error: Some(tool_err!("open file for append", e)),
                        message: None,
                        bytes_written: None,
                    }
                }
            };

            let write_res = file.write_all(item.content.as_bytes()).await;
            if let Err(e) = write_res {
                return FileWriteResult {
                    path: strip_unc_prefix(&canonical_path.to_string_lossy()),
                    success: false,
                    error: Some(tool_err!("write file", e)),
                    message: None,
                    bytes_written: None,
                };
            }
            if let Err(e) = file.flush().await {
                return FileWriteResult {
                    path: strip_unc_prefix(&canonical_path.to_string_lossy()),
                    success: false,
                    error: Some(format!("Flush failed: {}", e)),
                    message: None,
                    bytes_written: None,
                };
            }
            Ok(())
        }
        _ => unreachable!(),
    };

    if let Err(e) = write_result {
        return FileWriteResult {
            path: strip_unc_prefix(&canonical_path.to_string_lossy()),
            success: false,
            error: Some(tool_err!("write file", e)),
            message: None,
            bytes_written: None,
        };
    }

    let action = match mode {
        "new" => "created",
        "append" => "appended to",
        "overwrite" => "overwritten",
        _ => "written",
    };

    FileWriteResult {
        path: strip_unc_prefix(&canonical_path.to_string_lossy()),
        success: true,
        error: None,
        message: Some(format!(
            "File '{}' {} successfully.",
            strip_unc_prefix(&canonical_path.to_string_lossy()),
            action
        )),
        bytes_written: Some(item.content.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn text_params(path: &Path, content: &str, mode: Option<&str>) -> WriteParams {
        WriteParams {
            files: vec![FileWriteItem {
                path: path.to_string_lossy().to_string(),
                content: content.to_string(),
                mode: mode.map(str::to_string),
            }],
            extra: HashMap::new(),
        }
    }

    fn first_text(result: &CallToolResult) -> String {
        result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn test_file_write_new() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");

        let params = text_params(&file_path, "Hello, World!", Some("new"));

        let result = file_write(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        assert!(file_path.exists());
    }

    #[tokio::test]
    async fn test_file_write_append() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        tokio::fs::write(&file_path, "Initial ").await.unwrap();

        let params = text_params(&file_path, "Appended", Some("append"));

        let result = file_write(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());

        let content = tokio::fs::read_to_string(&file_path).await.unwrap();
        assert_eq!(content, "Initial Appended");
    }

    #[tokio::test]
    async fn test_file_write_outside_working_dir() {
        let temp_dir = TempDir::new().unwrap();

        let params = text_params(Path::new("/etc/test.txt"), "test", Some("new"));

        let result = file_write(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());

        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                assert!(text.text.contains("\"success\": false"));
            }
        }
    }

    #[tokio::test]
    async fn test_file_write_multiple() {
        let temp_dir = TempDir::new().unwrap();
        let file1 = temp_dir.path().join("a.txt");
        let file2 = temp_dir.path().join("b.txt");

        let params = WriteParams {
            files: vec![
                FileWriteItem {
                    path: file1.to_string_lossy().to_string(),
                    content: "File A".to_string(),
                    mode: Some("new".to_string()),
                },
                FileWriteItem {
                    path: file2.to_string_lossy().to_string(),
                    content: "File B".to_string(),
                    mode: Some("new".to_string()),
                },
            ],
            extra: HashMap::new(),
        };

        let result = file_write(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        assert!(file1.exists());
        assert!(file2.exists());
    }

    // ---- fix2 batch 1: items targeting one file run in input order ----

    #[tokio::test]
    async fn test_file_write_same_path_overwrite_then_append() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("compose.txt");

        let params = WriteParams {
            files: vec![
                FileWriteItem {
                    path: file_path.to_string_lossy().to_string(),
                    content: "base".to_string(),
                    mode: Some("overwrite".to_string()),
                },
                FileWriteItem {
                    path: file_path.to_string_lossy().to_string(),
                    content: "-tail".to_string(),
                    mode: Some("append".to_string()),
                },
            ],
            extra: HashMap::new(),
        };

        let result = file_write(Parameters(params), temp_dir.path())
            .await
            .unwrap();
        let text = first_text(&result);
        assert_eq!(text.matches("\"success\": true").count(), 2, "{text}");

        // Sequential composition: the append lands on the overwritten content.
        // Concurrent execution could truncate it away after it reported success.
        let content = tokio::fs::read_to_string(&file_path).await.unwrap();
        assert_eq!(content, "base-tail");
    }

    #[tokio::test]
    async fn test_file_write_same_path_appends_keep_input_order() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("appends.txt");

        let params = WriteParams {
            files: ["1", "2", "3", "4"]
                .iter()
                .map(|chunk| FileWriteItem {
                    path: file_path.to_string_lossy().to_string(),
                    content: (*chunk).to_string(),
                    mode: Some("append".to_string()),
                })
                .collect(),
            extra: HashMap::new(),
        };

        let result = file_write(Parameters(params), temp_dir.path())
            .await
            .unwrap();
        let text = first_text(&result);
        assert_eq!(text.matches("\"success\": true").count(), 4, "{text}");

        let content = tokio::fs::read_to_string(&file_path).await.unwrap();
        assert_eq!(content, "1234");
    }

    #[tokio::test]
    async fn test_file_write_results_keep_input_order_with_repeated_path() {
        let temp_dir = TempDir::new().unwrap();
        let first = temp_dir.path().join("first.txt");
        let second = temp_dir.path().join("second.txt");

        let params = WriteParams {
            files: vec![
                FileWriteItem {
                    path: second.to_string_lossy().to_string(),
                    content: "B".to_string(),
                    mode: Some("new".to_string()),
                },
                FileWriteItem {
                    path: first.to_string_lossy().to_string(),
                    content: "A".to_string(),
                    mode: Some("new".to_string()),
                },
                FileWriteItem {
                    path: first.to_string_lossy().to_string(),
                    content: "+A2".to_string(),
                    mode: Some("append".to_string()),
                },
            ],
            extra: HashMap::new(),
        };

        let result = file_write(Parameters(params), temp_dir.path())
            .await
            .unwrap();
        let results: serde_json::Value = serde_json::from_str(&first_text(&result)).unwrap();
        let paths: Vec<&str> = results
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["path"].as_str().unwrap())
            .collect();
        assert!(paths[0].ends_with("second.txt"), "{paths:?}");
        assert!(paths[1].ends_with("first.txt"), "{paths:?}");
        assert!(paths[2].ends_with("first.txt"), "{paths:?}");

        assert_eq!(tokio::fs::read_to_string(&first).await.unwrap(), "A+A2");
        assert_eq!(tokio::fs::read_to_string(&second).await.unwrap(), "B");
    }

    // ---- T11: Write office removal regression (§8.1) ----

    #[tokio::test]
    async fn test_file_write_office_file_redirects_to_office_tool() {
        let temp_dir = TempDir::new().unwrap();

        // (a) Office path extension: text must not be written into a .docx.
        let docx_path = temp_dir.path().join("legacy.docx");
        let params = text_params(&docx_path, "markdown as text", Some("new"));
        let result = file_write(Parameters(params), temp_dir.path())
            .await
            .unwrap();
        let text = first_text(&result);
        assert!(text.contains("moved to the Office tool (v0.5+)"), "{text}");
        assert!(text.contains("Creating DOCX files"), "{text}");
        assert!(text.contains("file_type=\\\"docx\\\""), "{text}");
        assert!(!text.contains("Failed to"), "{text}");
        assert!(
            !docx_path.exists(),
            "office path must not be written as text"
        );

        // (b) Removed office parameters (captured by the schema catch-all).
        let txt_path = temp_dir.path().join("notes.txt");
        let mut params = text_params(&txt_path, "", Some("new"));
        params
            .extra
            .insert("file_type".to_string(), serde_json::json!("pptx"));
        params
            .extra
            .insert("pptx_slides".to_string(), serde_json::json!([]));
        let result = file_write(Parameters(params), temp_dir.path())
            .await
            .unwrap();
        let text = first_text(&result);
        assert!(text.contains("Creating PPTX files"), "{text}");
        assert!(text.contains("file_type=\\\"pptx\\\""), "{text}");
        assert!(!text.contains("Failed to"), "{text}");
        assert!(!txt_path.exists());
    }

    #[test]
    fn test_write_params_schema_has_no_office_fields() {
        let schema = serde_json::to_string(&rmcp::schemars::schema_for!(WriteParams)).unwrap();
        for key in REMOVED_OFFICE_PARAMS {
            assert!(
                !schema.contains(&format!("\"{}\"", key)),
                "schema leaked removed parameter {key}: {schema}"
            );
        }
        assert!(!schema.contains("\"extra\""), "catch-all leaked: {schema}");
    }

    /// The catch-all must capture real client JSON (the schema hides it, but a
    /// legacy call still deserializes and gets the §8.1 pointer).
    #[test]
    fn test_write_params_deserializes_removed_office_params() {
        let params: WriteParams = serde_json::from_str(
            r##"{"files":[{"path":"a.txt","content":"x"}],"file_type":"docx","office_markdown":"# t"}"##,
        )
        .expect("legacy office call should still deserialize");
        assert_eq!(params.files.len(), 1);
        assert!(params.extra.contains_key("file_type"));
        assert!(params.extra.contains_key("office_markdown"));
        let guidance = removed_office_param_guidance(&params).expect("guidance expected");
        assert!(guidance.contains("Creating DOCX files"), "{guidance}");
        assert!(guidance.contains("file_type=\"docx\""), "{guidance}");

        let plain: WriteParams =
            serde_json::from_str(r#"{"files":[{"path":"a.txt","content":"x"}]}"#).unwrap();
        assert!(plain.extra.is_empty());
        assert!(removed_office_param_guidance(&plain).is_none());
    }
}

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::JsonSchema;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

use crate::utils::file_utils::ensure_path_within_working_dir;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct NotebookEditParams {
    #[schemars(description = "Path to the .ipynb file to read or edit")]
    pub path: String,
    #[schemars(
        description = "Operation to perform: read, write, add_cell, edit_cell, delete_cell"
    )]
    pub operation: String,
    #[schemars(description = "Cells to write to the notebook (for write operation)")]
    pub cells: Option<Vec<CellInput>>,
    #[schemars(description = "Cell index to edit or delete (0-indexed)")]
    pub cell_index: Option<usize>,
    #[schemars(description = "New cell source content (for add_cell and edit_cell operations)")]
    pub cell_content: Option<String>,
    #[schemars(description = "Cell type for new cells: code, markdown, or raw. Default: code")]
    pub cell_type: Option<String>,
    #[schemars(description = "Output format: text (default) or json")]
    pub output_format: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CellInput {
    #[schemars(description = "Cell type: code, markdown, or raw")]
    pub cell_type: String,
    #[schemars(description = "Source lines of the cell")]
    pub source: Vec<String>,
}

fn cell_type_label(cell: &ipynb::Cell) -> &'static str {
    match cell {
        ipynb::Cell::Code(_) => "[code]",
        ipynb::Cell::Markdown(_) => "[markdown]",
        ipynb::Cell::Raw(_) => "[raw]",
    }
}

fn read_notebook(
    path: &str,
    working_dir: &Path,
    output_format: Option<&str>,
) -> Result<CallToolResult, String> {
    let file_path = ensure_path_within_working_dir(Path::new(path), working_dir)?;
    let data = std::fs::read(&file_path)
        .map_err(|e| format!("Failed to read file '{}': {}", file_path.display(), e))?;
    let notebook: ipynb::Notebook = serde_json::from_slice(&data)
        .map_err(|e| format!("Failed to parse notebook '{}': {}", file_path.display(), e))?;

    if output_format == Some("json") {
        let json = serde_json::to_string_pretty(&notebook)
            .map_err(|e| format!("Failed to serialize notebook: {}", e))?;
        return Ok(CallToolResult::success(vec![
            rmcp::model::ContentBlock::text(json),
        ]));
    }

    let mut output = String::new();
    output.push_str(&format!("Notebook: {}\n", file_path.display()));
    output.push_str(&format!(
        "Format: nbformat {}, nbformat_minor {}\n",
        notebook.nbformat, notebook.nbformat_minor
    ));
    output.push_str(&format!("Total cells: {}\n\n", notebook.cells.len()));

    for (i, cell) in notebook.cells.iter().enumerate() {
        let label = cell_type_label(cell);
        output.push_str(&format!("--- Cell {} {} ---\n", i, label));
        let source = match cell {
            ipynb::Cell::Code(c) => &c.source,
            ipynb::Cell::Markdown(c) => &c.source,
            ipynb::Cell::Raw(c) => &c.source,
        };
        for line in source {
            output.push_str(line);
        }
        output.push('\n');
    }

    Ok(CallToolResult::success(vec![
        rmcp::model::ContentBlock::text(output),
    ]))
}

/// Normalize a cell's source lines so the stored form does not depend on the
/// operation that produced it (P3-2): embedded newlines are split exactly like
/// `add_cell`/`edit_cell` always did (`split_inclusive`), and every line keeps
/// one trailing `\n` (`write` used to store lines verbatim, so the same cell
/// rendered differently depending on which operation created it).
///
/// Idempotent: already-normalized input is returned unchanged. `build_cell` is
/// the single normalization point every write path goes through.
fn normalize_source_lines(source: &[String]) -> Vec<String> {
    source
        .iter()
        .flat_map(|line| line.split_inclusive('\n'))
        .map(|line| {
            if line.ends_with('\n') {
                line.to_string()
            } else {
                format!("{}\n", line)
            }
        })
        .collect()
}

fn build_cell(input: &CellInput) -> ipynb::Cell {
    let source = normalize_source_lines(&input.source);
    let metadata = HashMap::new();
    match input.cell_type.as_str() {
        "markdown" => ipynb::Cell::Markdown(ipynb::MarkdownCell {
            metadata,
            id: None,
            attachments: None,
            source,
        }),
        "raw" => ipynb::Cell::Raw(ipynb::RawCell {
            metadata,
            id: None,
            source,
        }),
        _ => ipynb::Cell::Code(ipynb::CodeCell {
            metadata,
            source,
            id: None,
            execution_count: None,
            outputs: Vec::new(),
        }),
    }
}

fn validate_cells(cells: &[CellInput]) -> Result<(), String> {
    for (i, cell) in cells.iter().enumerate() {
        match cell.cell_type.as_str() {
            "code" | "markdown" | "raw" => {}
            other => return Err(format!("Invalid cell type '{}' at index {}", other, i)),
        }
    }
    Ok(())
}

fn write_notebook_atomic(file_path: &Path, notebook: &ipynb::Notebook) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(notebook)
        .map_err(|e| format!("Failed to serialize notebook: {}", e))?;
    let temp_path = file_path.with_extension("ipynb.tmp");
    std::fs::write(&temp_path, &json)
        .map_err(|e| format!("Failed to write temp file '{}': {}", temp_path.display(), e))?;
    #[cfg(windows)]
    {
        if let Err(e) = std::fs::rename(&temp_path, file_path) {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                std::fs::copy(&temp_path, file_path)
                    .map_err(|e| format!("Failed to copy temp file to target: {}", e))?;
                std::fs::remove_file(&temp_path)
                    .map_err(|e| format!("Failed to remove temp file after copy: {}", e))?;
            } else {
                return Err(format!("Failed to replace notebook with temp file: {}", e));
            }
        }
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(&temp_path, file_path)
            .map_err(|e| format!("Failed to replace notebook with temp file: {}", e))?;
    }
    Ok(())
}

fn write_notebook(
    path: &str,
    working_dir: &Path,
    cells: Option<Vec<CellInput>>,
) -> Result<CallToolResult, String> {
    let cells = cells.ok_or_else(|| "Missing 'cells' parameter for write operation".to_string())?;
    validate_cells(&cells)?;
    let file_path = ensure_path_within_working_dir(Path::new(path), working_dir)?;

    // 新建笔记本时补齐缺失的父目录（对齐 Write/Edit 的自动建目录语义）。
    if let Some(parent) = file_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            format!(
                "Failed to create parent directories for '{}': {}",
                file_path.display(),
                e
            )
        })?;
    }

    let notebook = ipynb::Notebook {
        cells: cells.iter().map(build_cell).collect(),
        metadata: HashMap::new(),
        nbformat: 4,
        nbformat_minor: 5,
    };

    write_notebook_atomic(&file_path, &notebook)?;

    let count = notebook.cells.len();
    Ok(CallToolResult::success(vec![
        rmcp::model::ContentBlock::text(format!(
            "Wrote {} cells to {}",
            count,
            file_path.display()
        )),
    ]))
}

fn add_cell_to_notebook(
    path: &str,
    working_dir: &Path,
    cell_content: Option<String>,
    cell_type: Option<String>,
) -> Result<CallToolResult, String> {
    let content = cell_content
        .ok_or_else(|| "Missing 'cell_content' parameter for add_cell operation".to_string())?;
    let ctype = cell_type.unwrap_or_else(|| "code".to_string());
    let file_path = ensure_path_within_working_dir(Path::new(path), working_dir)?;

    let data = std::fs::read(&file_path)
        .map_err(|e| format!("Failed to read file '{}': {}", file_path.display(), e))?;
    let mut notebook: ipynb::Notebook = serde_json::from_slice(&data)
        .map_err(|e| format!("Failed to parse notebook '{}': {}", file_path.display(), e))?;

    // P3-2: reuse the shared normalization (build_cell normalizes again, which
    // is an idempotent no-op) so add_cell/edit_cell keep appending `\n`.
    let input = CellInput {
        cell_type: ctype,
        source: normalize_source_lines(&[content]),
    };
    notebook.cells.push(build_cell(&input));

    write_notebook_atomic(&file_path, &notebook)?;

    Ok(CallToolResult::success(vec![
        rmcp::model::ContentBlock::text(format!(
            "Added cell at index {} to {}",
            notebook.cells.len() - 1,
            file_path.display()
        )),
    ]))
}

fn edit_cell_in_notebook(
    path: &str,
    working_dir: &Path,
    cell_index: Option<usize>,
    cell_content: Option<String>,
) -> Result<CallToolResult, String> {
    let index = cell_index
        .ok_or_else(|| "Missing 'cell_index' parameter for edit_cell operation".to_string())?;
    let content = cell_content
        .ok_or_else(|| "Missing 'cell_content' parameter for edit_cell operation".to_string())?;
    let file_path = ensure_path_within_working_dir(Path::new(path), working_dir)?;

    let data = std::fs::read(&file_path)
        .map_err(|e| format!("Failed to read file '{}': {}", file_path.display(), e))?;
    let mut notebook: ipynb::Notebook = serde_json::from_slice(&data)
        .map_err(|e| format!("Failed to parse notebook '{}': {}", file_path.display(), e))?;

    if index >= notebook.cells.len() {
        return Err(format!(
            "Cell index {} out of range (notebook has {} cells)",
            index,
            notebook.cells.len()
        ));
    }

    // P3-2: same shared normalization as add_cell; `build_cell` is not involved
    // on this path, so the helper result is assigned directly.
    let source = normalize_source_lines(&[content]);
    match &mut notebook.cells[index] {
        ipynb::Cell::Code(c) => c.source = source,
        ipynb::Cell::Markdown(c) => c.source = source,
        ipynb::Cell::Raw(c) => c.source = source,
    }

    write_notebook_atomic(&file_path, &notebook)?;

    Ok(CallToolResult::success(vec![
        rmcp::model::ContentBlock::text(format!(
            "Edited cell {} in {}",
            index,
            file_path.display()
        )),
    ]))
}

fn delete_cell_from_notebook(
    path: &str,
    working_dir: &Path,
    cell_index: Option<usize>,
) -> Result<CallToolResult, String> {
    let index = cell_index
        .ok_or_else(|| "Missing 'cell_index' parameter for delete_cell operation".to_string())?;
    let file_path = ensure_path_within_working_dir(Path::new(path), working_dir)?;

    let data = std::fs::read(&file_path)
        .map_err(|e| format!("Failed to read file '{}': {}", file_path.display(), e))?;
    let mut notebook: ipynb::Notebook = serde_json::from_slice(&data)
        .map_err(|e| format!("Failed to parse notebook '{}': {}", file_path.display(), e))?;

    if index >= notebook.cells.len() {
        return Err(format!(
            "Cell index {} out of range (notebook has {} cells)",
            index,
            notebook.cells.len()
        ));
    }

    notebook.cells.remove(index);

    write_notebook_atomic(&file_path, &notebook)?;

    Ok(CallToolResult::success(vec![
        rmcp::model::ContentBlock::text(format!(
            "Deleted cell {} from {}",
            index,
            file_path.display()
        )),
    ]))
}

pub async fn notebook_edit(
    params: Parameters<NotebookEditParams>,
    working_dir: &Path,
) -> Result<CallToolResult, String> {
    let params = params.0;
    let working_dir = working_dir.to_path_buf();

    tokio::task::spawn_blocking(move || match params.operation.as_str() {
        "read" => read_notebook(&params.path, &working_dir, params.output_format.as_deref()),
        "write" => write_notebook(&params.path, &working_dir, params.cells),
        "add_cell" => add_cell_to_notebook(
            &params.path,
            &working_dir,
            params.cell_content,
            params.cell_type,
        ),
        "edit_cell" => edit_cell_in_notebook(
            &params.path,
            &working_dir,
            params.cell_index,
            params.cell_content,
        ),
        "delete_cell" => delete_cell_from_notebook(&params.path, &working_dir, params.cell_index),
        _ => Err(format!(
            "Unknown operation: {}. Supported: read, write, add_cell, edit_cell, delete_cell",
            params.operation
        )),
    })
    .await
    .map_err(|e| format!("Notebook edit task failed: {}", e))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn make_temp_notebook(dir: &TempDir, name: &str, cells_json: &str) -> std::path::PathBuf {
        let path = dir.path().join(name);
        let raw = format!(
            r#"{{"cells":{},"metadata":{{}},"nbformat":4,"nbformat_minor":5}}"#,
            cells_json
        );
        std::fs::write(&path, &raw).unwrap();
        path
    }

    #[test]
    fn test_read_notebook_text() {
        let dir = TempDir::new().unwrap();
        let cells = r##"[
            {"cell_type":"code","metadata":{},"source":["print(\"hello\")\n"],"execution_count":null,"outputs":[],"id":"a"},
            {"cell_type":"markdown","metadata":{},"source":["# Title\n"],"id":"b"}
        ]"##;
        let path = make_temp_notebook(&dir, "test.ipynb", cells);
        let working_dir = dir.path().to_path_buf();

        let result = read_notebook(path.to_str().unwrap(), &working_dir, None).unwrap();

        assert!(!result.is_error.unwrap_or(false));
    }

    #[test]
    fn test_read_notebook_json() {
        let dir = TempDir::new().unwrap();
        let cells = r#"[
            {"cell_type":"code","metadata":{},"source":["print(\"x\")\n"],"execution_count":null,"outputs":[],"id":"c"}
        ]"#;
        let path = make_temp_notebook(&dir, "test2.ipynb", cells);
        let working_dir = dir.path().to_path_buf();

        let result = read_notebook(path.to_str().unwrap(), &working_dir, Some("json")).unwrap();

        assert!(!result.is_error.unwrap_or(false));
    }

    #[test]
    fn test_write_and_read_notebook() {
        let dir = TempDir::new().unwrap();
        let working_dir = dir.path().to_path_buf();
        let path = dir.path().join("new.ipynb");
        let path_str = path.to_str().unwrap().to_string();

        let cells = vec![
            CellInput {
                cell_type: "code".to_string(),
                source: vec!["print(1)\n".to_string()],
            },
            CellInput {
                cell_type: "markdown".to_string(),
                source: vec!["## Hello\n".to_string()],
            },
        ];

        let write_result = write_notebook(&path_str, &working_dir, Some(cells)).unwrap();
        assert!(!write_result.is_error.unwrap_or(false));

        let read_result = read_notebook(&path_str, &working_dir, None).unwrap();
        assert!(!read_result.is_error.unwrap_or(false));
    }

    #[test]
    fn test_write_creates_missing_parent_directories() {
        let dir = TempDir::new().unwrap();
        let working_dir = dir.path().to_path_buf();
        // 两级目录均不存在：write 必须自建父目录而不是报 OS 错误。
        let path = working_dir.join("out").join("sub").join("nested.ipynb");
        let path_str = path.to_str().unwrap().to_string();
        assert!(!path.parent().unwrap().exists());

        let cells = vec![CellInput {
            cell_type: "code".to_string(),
            source: vec!["print(1)\n".to_string()],
        }];

        let write_result = write_notebook(&path_str, &working_dir, Some(cells)).unwrap();
        assert!(!write_result.is_error.unwrap_or(false));
        assert!(
            path.is_file(),
            "notebook was not written to {}",
            path.display()
        );

        // 回读确认落盘内容是合法笔记本（同一工具入口）。
        let read_result = read_notebook(&path_str, &working_dir, None).unwrap();
        assert!(!read_result.is_error.unwrap_or(false));
    }

    #[test]
    fn test_write_invalid_cells_leaves_no_directory() {
        let dir = TempDir::new().unwrap();
        let working_dir = dir.path().to_path_buf();
        // 非法 cell_type 在 validate_cells 阶段即被拒绝，早于建目录与写文件，
        // 因此目标父目录不得被创建（失败路径零副作用）。
        let path = working_dir.join("out").join("sub").join("bad.ipynb");
        let path_str = path.to_str().unwrap().to_string();

        let cells = vec![CellInput {
            cell_type: "invalid".to_string(),
            source: vec!["print(1)\n".to_string()],
        }];

        let err = match write_notebook(&path_str, &working_dir, Some(cells)) {
            Ok(_) => panic!("invalid cells must be rejected"),
            Err(e) => e,
        };
        assert!(err.contains("Invalid cell type"), "got: {err}");
        assert!(
            !path.parent().unwrap().exists(),
            "invalid cells must not create the parent directory"
        );
    }

    #[test]
    fn test_add_cell() {
        let dir = TempDir::new().unwrap();
        let cells = r#"[
            {"cell_type":"code","metadata":{},"source":["x=1\n"],"execution_count":null,"outputs":[],"id":"d"}
        ]"#;
        let path = make_temp_notebook(&dir, "base.ipynb", cells);
        let path_str = path.to_str().unwrap().to_string();
        let working_dir = dir.path().to_path_buf();

        let result = add_cell_to_notebook(
            &path_str,
            &working_dir,
            Some("y = 2".to_string()),
            Some("code".to_string()),
        )
        .unwrap();
        assert!(!result.is_error.unwrap_or(false));

        let data = std::fs::read_to_string(&path).unwrap();
        let nb: ipynb::Notebook = serde_json::from_str(&data).unwrap();
        assert_eq!(nb.cells.len(), 2);
    }

    #[test]
    fn test_edit_cell() {
        let dir = TempDir::new().unwrap();
        let cells = r#"[
            {"cell_type":"code","metadata":{},"source":["old\n"],"execution_count":null,"outputs":[],"id":"e"}
        ]"#;
        let path = make_temp_notebook(&dir, "edit.ipynb", cells);
        let path_str = path.to_str().unwrap().to_string();
        let working_dir = dir.path().to_path_buf();

        let result =
            edit_cell_in_notebook(&path_str, &working_dir, Some(0), Some("new".to_string()))
                .unwrap();
        assert!(!result.is_error.unwrap_or(false));

        let data = std::fs::read_to_string(&path).unwrap();
        let nb: ipynb::Notebook = serde_json::from_str(&data).unwrap();
        let source = match &nb.cells[0] {
            ipynb::Cell::Code(c) => &c.source,
            ipynb::Cell::Markdown(c) => &c.source,
            ipynb::Cell::Raw(c) => &c.source,
        };
        assert_eq!(source.join(""), "new\n");
    }

    #[test]
    fn test_delete_cell() {
        let dir = TempDir::new().unwrap();
        let cells = r#"[
            {"cell_type":"code","metadata":{},"source":["a\n"],"execution_count":null,"outputs":[],"id":"f"},
            {"cell_type":"code","metadata":{},"source":["b\n"],"execution_count":null,"outputs":[],"id":"g"}
        ]"#;
        let path = make_temp_notebook(&dir, "del.ipynb", cells);
        let path_str = path.to_str().unwrap().to_string();
        let working_dir = dir.path().to_path_buf();

        let result = delete_cell_from_notebook(&path_str, &working_dir, Some(0)).unwrap();
        assert!(!result.is_error.unwrap_or(false));

        let data = std::fs::read_to_string(&path).unwrap();
        let nb: ipynb::Notebook = serde_json::from_str(&data).unwrap();
        assert_eq!(nb.cells.len(), 1);
    }

    #[test]
    fn test_edit_cell_out_of_range() {
        let dir = TempDir::new().unwrap();
        let cells = r#"[
            {"cell_type":"code","metadata":{},"source":["a\n"],"execution_count":null,"outputs":[],"id":"h"}
        ]"#;
        let path = make_temp_notebook(&dir, "oor.ipynb", cells);
        let path_str = path.to_str().unwrap().to_string();
        let working_dir = dir.path().to_path_buf();

        let result =
            edit_cell_in_notebook(&path_str, &working_dir, Some(5), Some("nope".to_string()));
        assert!(result.is_err());
    }

    fn cell_source(notebook: &ipynb::Notebook, index: usize) -> &Vec<String> {
        match &notebook.cells[index] {
            ipynb::Cell::Code(c) => &c.source,
            ipynb::Cell::Markdown(c) => &c.source,
            ipynb::Cell::Raw(c) => &c.source,
        }
    }

    /// P3-2: `write` used to store source lines verbatim while add_cell /
    /// edit_cell appended `\n`, so the same cell rendered differently
    /// depending on the operation that created it.
    #[test]
    fn test_write_normalizes_source_lines() {
        let dir = TempDir::new().unwrap();
        let working_dir = dir.path().to_path_buf();
        let path = dir.path().join("normalized.ipynb");
        let path_str = path.to_str().unwrap().to_string();
        let expected = vec!["x = 21 * 2\n".to_string(), "x\n".to_string()];

        let cells = vec![CellInput {
            cell_type: "code".to_string(),
            source: vec!["x = 21 * 2".to_string(), "x".to_string()],
        }];
        write_notebook(&path_str, &working_dir, Some(cells)).unwrap();

        let data = std::fs::read_to_string(&path).unwrap();
        let nb: ipynb::Notebook = serde_json::from_str(&data).unwrap();
        assert_eq!(cell_source(&nb, 0), &expected);

        // Idempotent: writing the already-normalized source back changes nothing.
        let cells = vec![CellInput {
            cell_type: "code".to_string(),
            source: expected.clone(),
        }];
        write_notebook(&path_str, &working_dir, Some(cells)).unwrap();
        let data = std::fs::read_to_string(&path).unwrap();
        let nb: ipynb::Notebook = serde_json::from_str(&data).unwrap();
        assert_eq!(cell_source(&nb, 0), &expected);
    }

    /// P3-2 helper edges: embedded newlines split like the old add/edit logic,
    /// empty input stays empty.
    #[test]
    fn test_normalize_source_lines_edges() {
        assert_eq!(normalize_source_lines(&[]), Vec::<String>::new());
        assert_eq!(
            normalize_source_lines(&["".to_string()]),
            Vec::<String>::new()
        );
        assert_eq!(
            normalize_source_lines(&["a\nb".to_string()]),
            vec!["a\n".to_string(), "b\n".to_string()]
        );
        assert_eq!(
            normalize_source_lines(&["a\n".to_string(), "\n".to_string()]),
            vec!["a\n".to_string(), "\n".to_string()]
        );
    }
}

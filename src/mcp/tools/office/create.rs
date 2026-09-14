//! Office create face: `operation=create|create_from_template` dispatch.
//!
//! Migrated from the Write tool's office creation face (D-16/D-17):
//! `create_office_file` and the seven format factories. Two behaviours differ
//! from the old Write face: creation refuses to overwrite an existing file
//! (§5.5/O-7) and `create_from_template` (P0-2) fills a template DOCX with
//! markdown through the DOCX insert chain.

use super::docx_content::{self, ContentBlock};
use super::read::{check_office_uncompressed_size, MAX_OFFICE_UNCOMPRESSED_SIZE};
use super::{blocks_provided, edit_docx, pptx_content, pptx_package, OfficeParams};
use crate::tool_err;
use crate::utils::file_utils::{check_file_size, ensure_path_within_working_dir, strip_unc_prefix};
use rmcp::model::CallToolResult;
use serde::Serialize;
use std::path::Path;

/// Operations served by this module.
pub(crate) const CREATE_OPERATIONS: &[&str] = &["create", "create_from_template"];

/// Content-size limit for `markdown`/`csv` (same 100 MB cap as the old
/// Write office face, §5.5).
const MAX_OFFICE_CONTENT_SIZE: usize = 100 * 1024 * 1024;

const OFFICE_FILE_TYPES: &[&str] = &["docx", "pptx", "xlsx", "pdf", "ipynb"];

/// Create result: the old Write office JSON shape (`FileWriteResult`), plus
/// `created` for the Office tool contract (§5.4).
#[derive(Debug, Serialize)]
struct CreateResult {
    path: String,
    success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bytes_written: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    created: Option<bool>,
}

fn create_ok(path: &str, message: String) -> CreateResult {
    CreateResult {
        path: path.to_string(),
        success: true,
        error: None,
        message: Some(message),
        bytes_written: None,
        created: Some(true),
    }
}

fn create_error(path: &str, error: String) -> CreateResult {
    CreateResult {
        path: path.to_string(),
        success: false,
        error: Some(error),
        message: None,
        bytes_written: None,
        created: None,
    }
}

/// Entry point for the create family.
///
/// Results keep the Write tool's JSON shape (`success`/`error` inside a
/// successful MCP result), matching the read/edit faces of the Office tool.
pub(crate) async fn handle_create(
    params: OfficeParams,
    working_dir: &Path,
) -> Result<CallToolResult, String> {
    let fallback_path = params.path.clone();

    // §5.5: the template DOCX is the only existing file this face opens, so
    // the file-size gate applies to it before any work starts (the ZIP-bomb
    // gate runs in `create_from_template` before the template is read).
    if params
        .operation
        .trim()
        .eq_ignore_ascii_case("create_from_template")
    {
        if let Some(template) = params
            .template_path
            .as_deref()
            .filter(|template| !template.is_empty())
        {
            if let Ok(canonical) = ensure_path_within_working_dir(Path::new(template), working_dir)
            {
                if canonical.is_file() {
                    if let Err(e) = check_file_size(&canonical).await {
                        return create_response(create_error(&fallback_path, e));
                    }
                }
            }
        }
    }

    let working_dir = working_dir.to_path_buf();
    let result =
        match tokio::task::spawn_blocking(move || create_blocking(&params, &working_dir)).await {
            Ok(r) => r,
            Err(e) => create_error(&fallback_path, format!("Task panicked: {}", e)),
        };
    create_response(result)
}

fn create_response(result: CreateResult) -> Result<CallToolResult, String> {
    let json = serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?;
    Ok(CallToolResult::success(vec![
        rmcp::model::ContentBlock::text(json),
    ]))
}

fn create_blocking(params: &OfficeParams, working_dir: &Path) -> CreateResult {
    let operation = params.operation.trim().to_ascii_lowercase();
    let path = params.path.as_str();

    // Validate before touching the filesystem (T1).
    let file_type = match resolve_create_file_type(params) {
        Ok(ft) => ft,
        Err(e) => return create_error(path, e),
    };
    if operation == "create_from_template" && file_type != "docx" {
        return create_error(
            path,
            format!(
                "create_from_template only supports file_type=\"docx\" (got \"{}\").",
                file_type
            ),
        );
    }
    if blocks_provided(params.blocks.as_deref()) && file_type != "docx" {
        return create_error(
            path,
            format!(
                "'blocks' is only supported for file_type=\"docx\" (got \"{}\").",
                file_type
            ),
        );
    }
    // P2-2: the batch-2 format/table parameters belong to the edit face; a
    // create call receives them only by mistake, so fail loudly. (`properties`
    // is different: `create` reads `properties.author` for the creator.)
    if params.format_options.is_some() || params.table_options.is_some() {
        return create_error(
            path,
            "'format_options'/'table_options' are only supported by operation=\"format\"/\"insert_table\"; operation=\"create\" does not consume them."
                .to_string(),
        );
    }
    if params.image_options.is_some() || params.end_text.is_some() {
        return create_error(
            path,
            "'image_options'/'end_text' are not consumed by operation=\"create\" (they belong to insert_image and to replace/delete with location=\"block_between\")."
                .to_string(),
        );
    }
    // r6-office-56 修正轮: `chart_data` addresses an existing chart
    // (operation="set_chart_data"); a create call receives it only by mistake.
    if params.chart_data.is_some() {
        return create_error(
            path,
            "'chart_data' is only supported by operation=\"set_chart_data\"; operation=\"create\" does not consume it."
                .to_string(),
        );
    }
    if matches!(
        params.location.as_deref(),
        Some("block_below" | "block_between")
    ) {
        return create_error(
            path,
            "'location'=\"block_below\"/\"block_between\" is only used by operation=\"replace\"/\"delete\"."
                .to_string(),
        );
    }
    // r6-pdf-a P2-1: the PDF encryption / page-structure / text parameters
    // belong to the read and edit faces; a create call receives them only by
    // mistake, so fail loudly instead of dropping them (plan §2.1).
    for (name, provided) in [
        ("password", params.password.is_some()),
        ("rotation", params.rotation.is_some()),
        ("page_indices", params.page_indices.is_some()),
        ("output_path", params.output_path.is_some()),
        ("output_dir", params.output_dir.is_some()),
        ("position_x", params.position_x.is_some()),
        ("position_y", params.position_y.is_some()),
        ("font_size", params.font_size.is_some()),
        ("color", params.color.is_some()),
        ("font_file", params.font_file.is_some()),
    ] {
        if provided {
            return create_error(
                path,
                format!(
                    "'{}' is only supported by the PDF read/edit operations; operation=\"create\" does not consume it.",
                    name
                ),
            );
        }
    }

    let canonical_path = match ensure_path_within_working_dir(Path::new(path), working_dir) {
        Ok(p) => p,
        Err(e) => return create_error(path, e),
    };
    let display_path = strip_unc_prefix(&canonical_path.to_string_lossy());

    // §5.5 / O-7: creation refuses to overwrite (aligned with Write's default
    // `new` mode; the old office face had no existence check).
    if canonical_path.exists() {
        return create_error(
            &display_path,
            format!(
                "File '{}' already exists. Creation refuses to overwrite; \
                 pick another path or use operation=\"insert\"/\"replace_text\" to edit it.",
                display_path
            ),
        );
    }

    if let Some(parent) = canonical_path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            return create_error(&display_path, tool_err!("create parent directories", e));
        }
    }

    if let Some(ref md) = params.markdown {
        if md.len() > MAX_OFFICE_CONTENT_SIZE {
            return create_error(
                &display_path,
                format!(
                    "markdown content size ({}) exceeds maximum allowed size ({})",
                    md.len(),
                    MAX_OFFICE_CONTENT_SIZE
                ),
            );
        }
    }
    if let Some(ref csv) = params.csv {
        if csv.len() > MAX_OFFICE_CONTENT_SIZE {
            return create_error(
                &display_path,
                format!(
                    "csv content size ({}) exceeds maximum allowed size ({})",
                    csv.len(),
                    MAX_OFFICE_CONTENT_SIZE
                ),
            );
        }
    }

    if operation == "create_from_template" {
        return create_from_template(params, &canonical_path, &display_path, working_dir);
    }

    match file_type.as_str() {
        "docx" => {
            if let Err(e) = docx_content::reject_markdown_and_blocks(
                params.markdown.as_deref(),
                params.blocks.as_deref(),
            ) {
                return create_error(&display_path, e);
            }
            if let Some(ref blocks) = params.blocks {
                if let Err(e) = create_docx_from_blocks(blocks, &canonical_path, working_dir) {
                    return create_error(&display_path, e);
                }
                if let Err(e) = apply_create_properties(&canonical_path, params) {
                    return created_file_error(&canonical_path, &display_path, e);
                }
                return create_ok(
                    &display_path,
                    format!(
                        "DOCX file '{}' created from {} structured block(s)",
                        display_path,
                        blocks.len()
                    ),
                );
            }
            if let Some(ref md) = params.markdown {
                let warnings = match create_docx_from_markdown(md, &canonical_path, working_dir) {
                    Ok(warnings) => warnings,
                    Err(e) => return create_error(&display_path, e),
                };
                if let Err(e) = apply_create_properties(&canonical_path, params) {
                    return created_file_error(&canonical_path, &display_path, e);
                }
                let mut message =
                    format!("DOCX file created from markdown at '{}'", display_path);
                if !warnings.is_empty() {
                    message.push_str(&format!(". {}", warnings.join("; ")));
                }
                return create_ok(&display_path, message);
            }
            let paragraphs = match params.paragraphs.as_ref() {
                Some(p) => p,
                None => {
                    return create_error(
                        &display_path,
                        "paragraphs, blocks or markdown is required for docx creation".to_string(),
                    )
                }
            };
            if let Err(e) = create_docx(paragraphs, &canonical_path) {
                return create_error(&display_path, e);
            }
            if let Err(e) = apply_create_properties(&canonical_path, params) {
                return created_file_error(&canonical_path, &display_path, e);
            }
            create_ok(
                &display_path,
                format!(
                    "DOCX file '{}' created with {} paragraph(s)",
                    display_path,
                    paragraphs.len()
                ),
            )
        }
        "xlsx" => {
            // P3-4 (RUN-2B): `csv` used to win silently over `sheets`. An
            // ambiguous call now fails loudly (the acceptance run showed the
            // sheets being dropped without any warning).
            if params.csv.is_some() && params.sheets.is_some() {
                return create_error(
                    &display_path,
                    "'sheets' and 'csv' are mutually exclusive for xlsx creation; pass exactly one."
                        .to_string(),
                );
            }
            if let Some(ref csv) = params.csv {
                if let Err(e) = create_xlsx_from_csv(csv, &canonical_path) {
                    return create_error(&display_path, e);
                }
                return create_ok(
                    &display_path,
                    format!("XLSX file created from CSV at '{}'", display_path),
                );
            }
            let sheets = match params.sheets.as_ref() {
                Some(s) => s,
                None => {
                    return create_error(
                        &display_path,
                        "sheets or csv is required for xlsx creation".to_string(),
                    )
                }
            };
            if let Err(e) = create_xlsx(sheets, &canonical_path) {
                return create_error(&display_path, e);
            }
            create_ok(
                &display_path,
                format!(
                    "XLSX file '{}' created with {} sheet(s)",
                    display_path,
                    sheets.len()
                ),
            )
        }
        "pptx" => {
            let slides = match params.slides.as_ref() {
                Some(s) => s,
                None => {
                    return create_error(
                        &display_path,
                        "slides is required for pptx creation".to_string(),
                    )
                }
            };
            let summary = match create_pptx(slides, &canonical_path, working_dir) {
                Ok(summary) => summary,
                Err(e) => return create_error(&display_path, e),
            };
            if let Err(e) = apply_create_properties(&canonical_path, params) {
                return created_file_error(&canonical_path, &display_path, e);
            }
            create_ok(
                &display_path,
                format!(
                    "PPTX file '{}' created with {} slide(s){}",
                    display_path,
                    slides.len(),
                    summary
                ),
            )
        }
        "ipynb" => {
            let cells = match params.cells.as_ref() {
                Some(c) => c,
                None => {
                    return create_error(
                        &display_path,
                        "cells is required for ipynb creation".to_string(),
                    )
                }
            };
            if let Err(e) = create_ipynb(cells, &canonical_path) {
                return create_error(&display_path, e);
            }
            create_ok(
                &display_path,
                format!(
                    "IPYNB file '{}' created with {} cell(s)",
                    display_path,
                    cells.len()
                ),
            )
        }
        "pdf" => {
            let md = match params.markdown.as_ref() {
                Some(m) => m,
                None => {
                    return create_error(
                        &display_path,
                        "markdown is required for PDF creation".to_string(),
                    )
                }
            };
            // Pure-Rust engine (r6-pdf-cd D2): no LibreOffice, no external
            // program; markdown image references stay restricted to the
            // working directory (P2-1).
            if let Err(e) =
                crate::utils::pdf_create::create_pdf_from_markdown(md, &canonical_path, working_dir)
            {
                return create_error(&display_path, e);
            }
            create_ok(
                &display_path,
                format!("PDF file created from markdown at '{}'", display_path),
            )
        }
        other => create_error(
            &display_path,
            format!("Unsupported office file type: {}", other),
        ),
    }
}

// ============================================================================
// §5.10 create property fix: generation time + a human creator
// ============================================================================

/// Reports a failure of the post-creation property pass: the file that was
/// just created is removed again (creation stays "all or nothing", P3-5).
fn created_file_error(path: &Path, display_path: &str, error: String) -> CreateResult {
    let _ = std::fs::remove_file(path);
    create_error(display_path, error)
}

/// Writes the generation timestamp and a human creator into the created file's
/// `docProps/core.xml` (plus any `properties` the caller passed).
///
/// The DOCX and PPTX writers fill these fields with placeholders (`unknown` /
/// `docx-rs` / `pptx-rs`, 1970-01-01 dates), which makes every generated file
/// look like it was authored by the library; this pass replaces them through
/// the zip-level engine of §5.10 (only `docProps/core.xml` is rewritten).
fn apply_create_properties(path: &Path, params: &OfficeParams) -> Result<(), String> {
    let properties = params.properties.clone().unwrap_or_default();
    let timestamp = generation_timestamp();
    let creator = default_creator();
    edit_docx::rewrite_document_properties(
        path,
        &edit_docx::PropertyUpdates {
            properties: &properties,
            timestamp: Some(&timestamp),
            creator_fallback: &creator,
        },
    )
    .map(|_| ())
}

/// Current time as an RFC 3339 UTC timestamp (`dcterms:W3CDTF`).
fn generation_timestamp() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Creator for generated files: the OS user name when available, otherwise a
/// neutral default — never an implementation name.
fn default_creator() -> String {
    ["USERNAME", "USER"]
        .iter()
        .filter_map(|key| std::env::var(key).ok())
        .map(|value| value.trim().to_string())
        .find(|value| !value.is_empty())
        .unwrap_or_else(|| "User".to_string())
}

/// P0-2: copy a template DOCX and append the content through the DOCX insert
/// chain (§5.2 #6) — the template's own content is preserved. Content source is
/// `markdown` or `blocks` (mutually exclusive).
fn create_from_template(
    params: &OfficeParams,
    canonical_path: &Path,
    display_path: &str,
    working_dir: &Path,
) -> CreateResult {
    if let Err(e) = docx_content::reject_markdown_and_blocks(
        params.markdown.as_deref(),
        params.blocks.as_deref(),
    ) {
        return create_error(display_path, e);
    }
    let has_markdown = params
        .markdown
        .as_deref()
        .is_some_and(|markdown| !markdown.is_empty());
    let has_blocks = params
        .blocks
        .as_deref()
        .is_some_and(|blocks| !blocks.is_empty());
    if !has_markdown && !has_blocks {
        return create_error(
            display_path,
            "markdown or blocks is required for create_from_template".to_string(),
        );
    }
    let template_path = match params.template_path.as_deref() {
        Some(p) if !p.is_empty() => p,
        _ => {
            return create_error(
                display_path,
                "template_path is required for create_from_template".to_string(),
            )
        }
    };
    let canonical_template =
        match ensure_path_within_working_dir(Path::new(template_path), working_dir) {
            Ok(p) => p,
            Err(e) => return create_error(display_path, e),
        };
    if !canonical_template.is_file() {
        return create_error(
            display_path,
            format!("Template DOCX '{}' does not exist", template_path),
        );
    }
    if !canonical_template
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("docx"))
    {
        return create_error(
            display_path,
            format!("Template '{}' must be a .docx file", template_path),
        );
    }

    // §5.5: ZIP-bomb gate before the template is read (same 500 MB cap as the
    // read/edit faces; the file-size gate already ran in `handle_create`).
    if let Err(e) =
        check_office_uncompressed_size(&canonical_template, MAX_OFFICE_UNCOMPRESSED_SIZE)
    {
        return create_error(display_path, e);
    }

    let data = match std::fs::read(&canonical_template) {
        Ok(d) => d,
        Err(e) => return create_error(display_path, tool_err!("read template DOCX", e)),
    };
    if let Err(e) = std::fs::write(canonical_path, &data) {
        return create_error(display_path, tool_err!("write DOCX file", e));
    }

    let filled = edit_docx::edit_docx_complex(canonical_path, params, "office_insert", working_dir);
    if !filled.success {
        // Do not leave a half-filled template behind.
        let _ = std::fs::remove_file(canonical_path);
        return create_error(
            display_path,
            filled
                .error
                .unwrap_or_else(|| "template fill failed".to_string()),
        );
    }
    // §5.10: the DOCX insert chain rebuilds the package through docx-rs, which
    // writes placeholder core properties; stamp the generation time and a human
    // creator like the other create paths.
    if let Err(e) = apply_create_properties(canonical_path, params) {
        return created_file_error(canonical_path, display_path, e);
    }
    create_ok(
        display_path,
        format!(
            "DOCX file '{}' created from template '{}' with {} inserted element(s)",
            display_path,
            template_path,
            filled.inserted_lines.unwrap_or(0)
        ),
    )
}

/// T1: `file_type` is required for create (§5.3) and must agree with an
/// Office path extension when one is present.
fn resolve_create_file_type(params: &OfficeParams) -> Result<String, String> {
    let file_type = params
        .file_type
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase();
    if file_type.is_empty() {
        return Err(
            "file_type is required for operation=\"create\" (docx|pptx|xlsx|pdf|ipynb)."
                .to_string(),
        );
    }
    if !OFFICE_FILE_TYPES.contains(&file_type.as_str()) {
        return Err(format!(
            "Invalid file_type '{}': use docx|pptx|xlsx|pdf|ipynb.",
            file_type
        ));
    }
    if let Some(ext) = Path::new(&params.path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
    {
        let office_ext = OFFICE_FILE_TYPES.contains(&ext.as_str())
            || matches!(ext.as_str(), "doc" | "ppt" | "xls");
        if office_ext && ext != file_type {
            return Err(format!(
                "file_type \"{}\" does not match path extension '.{}' for '{}'.",
                file_type, ext, params.path
            ));
        }
    }
    Ok(file_type)
}

fn create_docx(paragraphs: &[String], path: &Path) -> Result<(), String> {
    use docx_rs::*;

    let mut docx = Docx::new();
    for para_text in paragraphs {
        docx = docx.add_paragraph(Paragraph::new().add_run(Run::new().add_text(para_text)));
    }
    let output = docx_content::pack_docx_bytes(docx)?;
    std::fs::write(path, &output).map_err(|e| tool_err!("write DOCX file", e))?;
    Ok(())
}

/// Markdown → DOCX. Returns the image warnings of the conversion (D05): an
/// `![alt](path)` that cannot be embedded is reported instead of being
/// replaced by literal `[Image: …]` text.
fn create_docx_from_markdown(
    markdown: &str,
    path: &Path,
    working_dir: &Path,
) -> Result<Vec<String>, String> {
    use docx_rs::*;

    let mut docx = Docx::new();
    docx_content::ensure_docx_styles(&mut docx, &[]);
    let (children, warnings) = {
        // F3-02: markdown lists become real `w:numPr` lists; the sink registers
        // their definitions on the document being built.
        let mut numbering = docx_content::markdown_list_numbering(&mut docx);
        docx_content::markdown_to_children_with_images(markdown, working_dir, &mut numbering)?
    };
    for child in children {
        match child {
            DocumentChild::Paragraph(p) => {
                docx = docx.add_paragraph(*p);
            }
            DocumentChild::Table(t) => {
                docx = docx.add_table(*t);
            }
            DocumentChild::Section(s) => {
                docx = docx.add_section(*s);
            }
            DocumentChild::BookmarkStart(_)
            | DocumentChild::BookmarkEnd(_)
            | DocumentChild::CommentStart(_)
            | DocumentChild::CommentEnd(_)
            | DocumentChild::StructuredDataTag(_)
            | DocumentChild::TableOfContents(_) => {
                tracing::warn!("Unsupported DocumentChild variant in markdown-to-DOCX conversion; element skipped");
            }
        }
    }

    let output = docx_content::pack_docx_bytes(docx)?;
    std::fs::write(path, &output).map_err(|e| tool_err!("write DOCX file", e))?;
    Ok(warnings)
}

/// F-D2/F-D3: build a DOCX from the structured `blocks` model. Style baseline
/// and list numbering are registered before the blocks are mapped, so the
/// generated document carries real heading styles and real `w:numPr` lists.
fn create_docx_from_blocks(
    blocks: &[ContentBlock],
    path: &Path,
    working_dir: &Path,
) -> Result<(), String> {
    use docx_rs::*;

    let mut docx = Docx::new();
    docx_content::ensure_docx_styles(&mut docx, blocks);
    let numbering = if docx_content::blocks_need_numbering(blocks) {
        Some(docx_content::ensure_list_numbering(&mut docx, blocks))
    } else {
        None
    };
    let children = docx_content::blocks_to_children(blocks, working_dir, numbering.as_ref())?;

    for child in children {
        match child {
            DocumentChild::Paragraph(p) => {
                docx = docx.add_paragraph(*p);
            }
            DocumentChild::Table(t) => {
                docx = docx.add_table(*t);
            }
            DocumentChild::TableOfContents(toc) => {
                docx = docx.add_table_of_contents(*toc);
            }
            other => docx.document.children.push(other),
        }
    }

    let output = docx_content::pack_docx_bytes(docx)?;
    std::fs::write(path, &output).map_err(|e| tool_err!("write DOCX file", e))?;
    Ok(())
}

/// Excel's sheet-name rules, checked before the workbook is built.
///
/// fullfix RUN-2B (P2-2): `rust_xlsxwriter` only reports a duplicate name when
/// `Workbook::save` runs, i.e. after the target file has already been created
/// — the acceptance run was left with a zero-byte `.xlsx` that locked the path
/// for every later `create`. Validating first (and saving atomically) keeps a
/// rejected creation free of residue.
fn validate_sheet_names<'a, I>(names: I) -> Result<(), String>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut seen: Vec<String> = Vec::new();
    for name in names {
        if name.is_empty() {
            return Err("Worksheet name must not be blank.".to_string());
        }
        if name.chars().count() > 31 {
            return Err(format!(
                "Worksheet name '{}' exceeds Excel's 31-character limit.",
                name
            ));
        }
        if name.contains(['*', '?', ':', '[', ']', '\\', '/']) {
            return Err(format!(
                "Worksheet name '{}' contains an invalid character (Excel rejects * ? : [ ] \\ /).",
                name
            ));
        }
        if name.starts_with('\'') || name.ends_with('\'') {
            return Err(format!(
                "Worksheet name '{}' must not start or end with an apostrophe.",
                name
            ));
        }
        let folded = name.to_lowercase();
        if seen.contains(&folded) {
            return Err(format!(
                "Worksheet name '{}' has already been used in this workbook (Excel sheet names are case-insensitive).",
                name
            ));
        }
        seen.push(folded);
    }
    Ok(())
}

/// Save the workbook through a temporary file in the target directory and
/// rename it into place: a save-time failure leaves no partial file and the
/// path stays reusable (P2-2).
fn save_xlsx_atomically(workbook: &mut rust_xlsxwriter::Workbook, path: &Path) -> Result<(), String> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let temp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| tool_err!("create temporary XLSX file", e))?;    workbook
        .save(temp.path())
        .map_err(|e| tool_err!("save XLSX file", e))?;
    let temp_path = temp.into_temp_path();
    std::fs::rename(&temp_path, path).map_err(|e| super::save_failure(path, &e))?;
    Ok(())
}

fn create_xlsx(sheets: &[crate::mcp::tools::write::SheetInput], path: &Path) -> Result<(), String> {
    use rust_xlsxwriter::Workbook;

    validate_sheet_names(sheets.iter().map(|sheet| sheet.name.as_str()))?;

    let mut workbook = Workbook::new();
    for sheet in sheets {
        let worksheet = workbook.add_worksheet();
        worksheet
            .set_name(&sheet.name)
            .map_err(|e| tool_err!(format!("set sheet name '{}'", sheet.name), e))?;
        for (row_idx, row) in sheet.rows.iter().enumerate() {
            for (col_idx, cell) in row.iter().enumerate() {
                worksheet
                    .write(row_idx as u32, col_idx as u16, cell.as_str())
                    .map_err(|e| {
                        tool_err!(
                            format!(
                                "write cell ({}, {}) in sheet '{}'",
                                row_idx, col_idx, sheet.name
                            ),
                            e
                        )
                    })?;
            }
        }
    }
    save_xlsx_atomically(&mut workbook, path)
}

fn parse_csv_line(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if in_quotes {
            if chars[i] == '"' {
                if i + 1 < chars.len() && chars[i + 1] == '"' {
                    current.push('"');
                    i += 2;
                } else {
                    in_quotes = false;
                    i += 1;
                }
            } else {
                current.push(chars[i]);
                i += 1;
            }
        } else {
            if chars[i] == '"' && current.is_empty() {
                in_quotes = true;
                i += 1;
            } else if chars[i] == ',' {
                cells.push(current.trim().to_string());
                current.clear();
                i += 1;
            } else {
                current.push(chars[i]);
                i += 1;
            }
        }
    }
    cells.push(current.trim().to_string());
    cells
}

fn parse_csv_records(csv: &str) -> Vec<(String, Vec<Vec<String>>)> {
    let mut all_sheets: Vec<(String, Vec<Vec<String>>)> = Vec::new();
    let mut current_sheet_name = "Sheet1".to_string();
    let mut current_rows: Vec<Vec<String>> = Vec::new();
    let mut is_first_sheet = true;

    let mut in_quotes = false;
    let mut current_line = String::new();
    let mut chars = csv.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '"' {
            current_line.push(ch);
            if in_quotes {
                // If next char is also ", it's an escaped quote inside the field
                if chars.peek() == Some(&'"') {
                    chars.next(); // consume the escaped quote
                    current_line.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                in_quotes = true;
            }
        } else if ch == '\n' && !in_quotes {
            let trimmed = current_line.trim();
            if trimmed.starts_with("--- ") && trimmed.ends_with(" ---") {
                if !is_first_sheet || !current_rows.is_empty() {
                    all_sheets.push((
                        current_sheet_name.clone(),
                        std::mem::take(&mut current_rows),
                    ));
                }
                current_sheet_name = trimmed
                    .trim_start_matches("--- ")
                    .trim_end_matches(" ---")
                    .to_string();
                is_first_sheet = false;
            } else if !trimmed.is_empty() || !current_rows.is_empty() {
                let cells = parse_csv_line(trimmed);
                current_rows.push(cells);
            }
            current_line.clear();
        } else {
            current_line.push(ch);
        }
    }

    // Handle final line
    if !current_line.is_empty() || !current_rows.is_empty() {
        let trimmed = current_line.trim();
        if trimmed.starts_with("--- ") && trimmed.ends_with(" ---") {
            if !is_first_sheet || !current_rows.is_empty() {
                all_sheets.push((
                    current_sheet_name.clone(),
                    std::mem::take(&mut current_rows),
                ));
            }
            current_sheet_name = trimmed
                .trim_start_matches("--- ")
                .trim_end_matches(" ---")
                .to_string();
            all_sheets.push((current_sheet_name, current_rows));
        } else {
            if !trimmed.is_empty() {
                let cells = parse_csv_line(trimmed);
                current_rows.push(cells);
            }
            all_sheets.push((current_sheet_name, current_rows));
        }
    } else if is_first_sheet {
        all_sheets.push((current_sheet_name, current_rows));
    }

    all_sheets
}

fn create_xlsx_from_csv(csv: &str, path: &Path) -> Result<(), String> {
    use rust_xlsxwriter::Workbook;

    let all_sheets = parse_csv_records(csv);
    validate_sheet_names(all_sheets.iter().map(|(name, _)| name.as_str()))?;

    let mut workbook = Workbook::new();
    for (name, rows) in &all_sheets {
        let worksheet = workbook.add_worksheet();
        worksheet
            .set_name(name)
            .map_err(|e| tool_err!("set sheet name", e))?;
        for (row_idx, row) in rows.iter().enumerate() {
            for (col_idx, cell) in row.iter().enumerate() {
                if !cell.is_empty() {
                    worksheet
                        .write(row_idx as u32, col_idx as u16, cell.as_str())
                        .map_err(|e| tool_err!("write cell", e))?;
                }
            }
        }
    }

    save_xlsx_atomically(&mut workbook, path)
}

/// Builds the PPTX deck for `operation="create"`.
///
/// Legacy `title`/`content`/`layout` input keeps its exact former behaviour;
/// `elements` (F-P1/F-P2) are mapped per slide and their formatting/background
/// is written by the [`pptx_content`] post-processing pass, which only touches
/// the slides generated here. Returns a summary suffix for the response.
fn create_pptx(
    slides: &[crate::mcp::tools::write::SlideInput],
    path: &Path,
    working_dir: &Path,
) -> Result<String, String> {
    use ppt_rs::{Presentation, SlideContent};

    let empty_title = String::new();
    let title = slides
        .first()
        .and_then(|s| s.title.as_ref())
        .unwrap_or(&empty_title);

    let mut pres = Presentation::with_title(title);
    let mut plans = Vec::with_capacity(slides.len());
    let mut element_count: usize = 0;
    let mut stacked_slides: Vec<usize> = Vec::new();

    for (idx, slide_input) in slides.iter().enumerate() {
        let slide_title = slide_input.title.as_deref().unwrap_or("");
        let mut slide = SlideContent::new(slide_title);
        if let Some(ref layout) = slide_input.layout {
            slide = slide.with_layout(parse_pptx_layout(layout, idx)?);
        }
        if let Some(ref content) = slide_input.content {
            for bullet in content {
                slide = slide.add_bullet(bullet);
            }
        }
        // D-4: `title`/`content` stay valid; `elements` are applied on top.
        let elements = slide_input
            .elements
            .as_deref()
            .filter(|elements| !elements.is_empty());
        if let Some(elements) = elements {
            element_count += elements.len();
            if !slide_title.is_empty() || !slide.content.is_empty() {
                stacked_slides.push(idx + 1);
            }
        }
        let (slide, plan) = pptx_content::apply_elements(slide, elements, idx, working_dir)?;
        let slide = match docx_content::non_empty(slide_input.notes.as_deref()) {
            Some(notes) => slide.notes(notes),
            None => slide,
        };
        pres = pres.add_slide(slide);
        plans.push(plan);
    }

    let bytes = pres.build().map_err(|e| tool_err!("build PPTX file", e))?;
    // N02: a page asked for a `title`/`content` its layout cannot host fails
    // here, before the deck reaches the disk (create refuses to overwrite, so
    // the path stays reusable).
    pptx_package::ensure_deck_slides_host_title_content(&bytes, slides)?;
    pptx_content::write_pptx_deck(path, &bytes, &plans)?;

    let mut summary = String::new();
    if element_count > 0 {
        summary.push_str(&format!("; {} element(s) applied in total", element_count));
        if !stacked_slides.is_empty() {
            summary.push_str(&format!(
                " (elements follow title/content on slide(s) {})",
                stacked_slides
                    .iter()
                    .map(usize::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    Ok(summary)
}

/// P1-2: map `SlideInput.layout` to a ppt-rs layout (case-insensitive).
fn parse_pptx_layout(layout: &str, slide_index: usize) -> Result<ppt_rs::SlideLayout, String> {
    use ppt_rs::SlideLayout;

    match layout.trim().to_ascii_lowercase().as_str() {
        "centeredtitle" => Ok(SlideLayout::CenteredTitle),
        "titleandcontent" => Ok(SlideLayout::TitleAndContent),
        "twocolumn" => Ok(SlideLayout::TwoColumn),
        "sectionheader" => Ok(SlideLayout::SectionHeader),
        "blank" => Ok(SlideLayout::Blank),
        "titleonly" => Ok(SlideLayout::TitleOnly),
        "titleandbigcontent" => Ok(SlideLayout::TitleAndBigContent),
        other => Err(format!(
            "Invalid layout '{}' for slide {}. Use one of: \
             centeredTitle|titleAndContent|twoColumn|sectionHeader|blank|titleOnly|titleAndBigContent.",
            other, slide_index
        )),
    }
}

fn create_ipynb(cells: &[crate::mcp::tools::write::CellInput], path: &Path) -> Result<(), String> {
    use ipynb::{Cell, CodeCell, MarkdownCell, Notebook, RawCell};
    use std::collections::HashMap;

    let notebook_cells: Vec<Cell> = cells
        .iter()
        .map(|ci| match ci.cell_type.as_str() {
            "markdown" => Ok(Cell::Markdown(MarkdownCell {
                source: ci.source.clone(),
                metadata: HashMap::new(),
                id: None,
                attachments: None,
            })),
            "code" => Ok(Cell::Code(CodeCell {
                source: ci.source.clone(),
                metadata: HashMap::new(),
                id: None,
                execution_count: None,
                outputs: vec![],
            })),
            "raw" => Ok(Cell::Raw(RawCell {
                source: ci.source.clone(),
                metadata: HashMap::new(),
                id: None,
            })),
            other => Err(format!("Unknown cell type: {}", other)),
        })
        .collect::<Result<Vec<_>, String>>()?;

    let notebook = Notebook {
        cells: notebook_cells,
        metadata: HashMap::new(),
        nbformat: 4,
        nbformat_minor: 5,
    };

    let json =
        serde_json::to_string_pretty(&notebook).map_err(|e| tool_err!("serialize IPYNB", e))?;
    std::fs::write(path, json).map_err(|e| tool_err!("write IPYNB file", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tools::write::{CellInput, SheetInput, SlideInput};

    fn params(operation: &str, file_type: Option<&str>, path: &Path) -> OfficeParams {
        let mut params = crate::mcp::tools::office::test_fixtures::office_params(operation, path);
        params.file_type = file_type.map(str::to_string);
        params
    }

    async fn run_create(params: OfficeParams, dir: &Path) -> serde_json::Value {
        let result = handle_create(params, dir)
            .await
            .expect("handle_create should return a result");
        assert!(!result.is_error.unwrap_or(false), "{result:?}");
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default();
        serde_json::from_str(&text)
            .unwrap_or_else(|e| panic!("create result should be JSON: {e}: {text}"))
    }

    fn read_zip_entry(path: &Path, entry: &str) -> String {
        let data = std::fs::read(path).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
        let mut file = archive.by_name(entry).unwrap();
        let mut out = String::new();
        std::io::Read::read_to_string(&mut file, &mut out).unwrap();
        out
    }

    #[tokio::test]
    async fn test_create_docx() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.docx");

        let mut p = params("create", Some("docx"), &file_path);
        p.paragraphs = Some(vec![
            "Heading Paragraph".to_string(),
            "This is the second paragraph.".to_string(),
        ]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["created"], true, "{v}");
        assert!(file_path.exists());
        assert!(file_path.metadata().unwrap().len() > 0);
    }

    #[tokio::test]
    async fn test_create_xlsx() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.xlsx");

        let mut p = params("create", Some("xlsx"), &file_path);
        p.sheets = Some(vec![SheetInput {
            name: "Sheet1".to_string(),
            rows: vec![
                vec!["Name".to_string(), "Age".to_string()],
                vec!["Alice".to_string(), "30".to_string()],
            ],
        }]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(file_path.exists());
        assert!(file_path.metadata().unwrap().len() > 0);
    }

    #[tokio::test]
    async fn test_create_pptx() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.pptx");

        let mut p = params("create", Some("pptx"), &file_path);
        p.slides = Some(vec![
            SlideInput {
                title: Some("Slide 1".to_string()),
                content: Some(vec!["Bullet 1".to_string(), "Bullet 2".to_string()]),
                layout: None,
                elements: None,
                notes: None,
            },
            SlideInput {
                title: Some("Slide 2".to_string()),
                content: Some(vec!["Another bullet".to_string()]),
                layout: None,
                elements: None,
                notes: None,
            },
        ]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(file_path.exists());
        assert!(file_path.metadata().unwrap().len() > 0);
    }

    #[tokio::test]
    async fn test_create_ipynb() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.ipynb");

        let mut p = params("create", Some("ipynb"), &file_path);
        p.cells = Some(vec![
            CellInput {
                cell_type: "markdown".to_string(),
                source: vec!["# My Notebook".to_string()],
            },
            CellInput {
                cell_type: "code".to_string(),
                source: vec!["print('Hello')".to_string()],
            },
        ]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(file_path.exists());

        let content = std::fs::read_to_string(&file_path).unwrap();
        let nb: serde_json::Value = serde_json::from_str(&content).unwrap();
        assert_eq!(nb["nbformat"].as_i64().unwrap(), 4);
        assert_eq!(nb["cells"].as_array().unwrap().len(), 2);
    }

    // ---- T1: create validation ----

    #[tokio::test]
    async fn test_office_create_requires_file_type() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("a.docx");
        let mut p = params("create", None, &file_path);
        p.paragraphs = Some(vec!["x".to_string()]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("file_type is required"),
            "{v}"
        );
        assert!(!file_path.exists());
    }

    #[tokio::test]
    async fn test_office_create_invalid_file_type() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("a.txt");
        let mut p = params("create", Some("txt"), &file_path);
        p.markdown = Some("x".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("Invalid file_type 'txt'"),
            "{v}"
        );
    }

    #[tokio::test]
    async fn test_office_create_file_type_extension_mismatch() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("a.xlsx");
        let mut p = params("create", Some("docx"), &file_path);
        p.markdown = Some("# x".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("does not match path extension '.xlsx'"),
            "{v}"
        );
        assert!(!file_path.exists());
    }

    #[tokio::test]
    async fn test_office_create_missing_content() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("a.docx");
        let v = run_create(params("create", Some("docx"), &file_path), temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("paragraphs, blocks or markdown is required"),
            "{v}"
        );
        assert!(!file_path.exists());
    }

    // ---- O-7: creation refuses to overwrite ----

    #[tokio::test]
    async fn test_office_create_refuses_overwrite() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("exists.docx");
        std::fs::write(&file_path, b"pre-existing").unwrap();

        let mut p = params("create", Some("docx"), &file_path);
        p.markdown = Some("# new".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("already exists"),
            "{v}"
        );
        assert_eq!(std::fs::read(&file_path).unwrap(), b"pre-existing");
    }

    #[tokio::test]
    async fn test_office_create_path_outside_working_dir_rejected() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let outside = std::env::temp_dir().join("outside-office-create.docx");
        let mut p = params("create", Some("docx"), &outside);
        p.markdown = Some("# x".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("Access denied"),
            "{v}"
        );
        assert!(!outside.exists());
    }

    // ---- T7: create_from_template (P0-2) ----

    #[tokio::test]
    async fn test_office_create_from_template_keeps_template_and_appends() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let template = temp_dir.path().join("template.docx");
        let mut tp = params("create", Some("docx"), &template);
        tp.markdown = Some("# Template Title\n\nTemplate body paragraph.".to_string());
        let v = run_create(tp, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let out = temp_dir.path().join("filled.docx");
        let mut p = params("create_from_template", Some("docx"), &out);
        p.template_path = Some(template.to_string_lossy().to_string());
        p.markdown = Some("## Appended Section\n\nappended body".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["created"], true, "{v}");
        assert!(out.exists());

        let text = read_zip_entry(&out, "word/document.xml");
        assert!(
            text.contains("Template Title"),
            "template text lost: {text}"
        );
        assert!(
            text.contains("Template body paragraph."),
            "template text lost: {text}"
        );
        assert!(
            text.contains("Appended Section"),
            "appended content missing: {text}"
        );
        assert!(
            text.contains("appended body"),
            "appended content missing: {text}"
        );
    }

    #[tokio::test]
    async fn test_office_create_from_template_requires_template() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let out = temp_dir.path().join("filled.docx");
        let mut p = params("create_from_template", Some("docx"), &out);
        p.markdown = Some("## x".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("template_path is required"),
            "{v}"
        );

        let mut p = params("create_from_template", Some("docx"), &out);
        p.template_path = Some(
            temp_dir
                .path()
                .join("missing.docx")
                .to_string_lossy()
                .to_string(),
        );
        p.markdown = Some("## x".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("does not exist"),
            "{v}"
        );
    }

    #[tokio::test]
    async fn test_office_create_from_template_rejects_non_docx() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let out = temp_dir.path().join("out.xlsx");
        let mut p = params("create_from_template", Some("xlsx"), &out);
        p.markdown = Some("## x".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("only supports file_type=\"docx\""),
            "{v}"
        );
    }

    // ---- 修正轮：§5.5 模板防护门 + 越界/半成品清理用例 ----

    fn tiny_bmp_bytes() -> Vec<u8> {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            2,
            2,
            image::Rgb([0, 128, 255]),
        ));
        let mut cursor = std::io::Cursor::new(Vec::new());
        img.write_to(&mut cursor, image::ImageFormat::Bmp).unwrap();
        cursor.into_inner()
    }

    /// `word/media/*` entries with their raw bytes (fix2-office imgfix).
    fn read_zip_media(path: &Path) -> Vec<(String, Vec<u8>)> {
        let data = std::fs::read(path).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
        let mut out = Vec::new();
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).unwrap();
            let name = entry.name().to_string();
            if name.starts_with("word/media/") && !name.ends_with('/') {
                let mut bytes = Vec::new();
                std::io::Read::read_to_end(&mut entry, &mut bytes).unwrap();
                out.push((name, bytes));
            }
        }
        out
    }

    #[tokio::test]
    async fn test_office_create_from_template_keeps_template_image_bytes() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let template = temp_dir.path().join("template-image.docx");
        let image = tiny_bmp_bytes();
        let docx = docx_rs::Docx::new()
            .add_paragraph(
                docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("Template body")),
            )
            .add_paragraph(docx_rs::Paragraph::new().add_run(
                docx_rs::Run::new().add_image(docx_rs::Pic::new_with_dimensions(
                    image.clone(),
                    2,
                    2,
                )),
            ));
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .expect("pack template docx");
        std::fs::write(&template, output).unwrap();

        let out = temp_dir.path().join("filled.docx");
        let mut p = params("create_from_template", Some("docx"), &out);
        p.template_path = Some(template.to_string_lossy().to_string());
        p.markdown = Some("## Appended Section\n\nappended body".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let media = read_zip_media(&out);
        assert_eq!(media.len(), 1, "template media part expected");
        assert_eq!(
            media[0].1, image,
            "create_from_template must keep the template image bytes"
        );
    }

    /// Valid DOCX with a forged uncompressed-size declaration in the central
    /// directory (same bomb trick as the read/edit T10 fixtures).
    fn docx_zip_bomb(declared_size: u32) -> Vec<u8> {
        let pic = docx_rs::Pic::new_with_dimensions(tiny_bmp_bytes(), 2, 2);
        let docx = docx_rs::Docx::new()
            .add_paragraph(docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_image(pic)));
        let mut cursor = std::io::Cursor::new(Vec::new());
        docx.build().pack(&mut cursor).unwrap();
        let mut bytes = cursor.into_inner();
        let pos = bytes
            .windows(4)
            .position(|w| w == b"PK\x01\x02")
            .expect("central directory header");
        bytes[pos + 24..pos + 28].copy_from_slice(&declared_size.to_le_bytes());
        bytes
    }

    /// Valid ZIP that is not a DOCX (passes the ZIP-bomb gate, fails DOCX parse).
    fn write_fake_zip_docx(path: &Path) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file("hello.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut zip, b"not a docx").unwrap();
        zip.finish().unwrap();
    }

    #[tokio::test]
    async fn test_office_create_from_template_zip_bomb_rejected() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let template = temp_dir.path().join("bomb.docx");
        std::fs::write(&template, docx_zip_bomb(600 * 1024 * 1024)).unwrap();

        let out = temp_dir.path().join("filled.docx");
        let mut p = params("create_from_template", Some("docx"), &out);
        p.template_path = Some(template.to_string_lossy().to_string());
        p.markdown = Some("## x".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("exceeds maximum allowed"),
            "{v}"
        );
        assert!(
            !out.exists(),
            "target must not be created for a rejected template"
        );
    }

    #[tokio::test]
    async fn test_office_create_from_template_oversized_template_rejected() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let template = temp_dir.path().join("huge.docx");
        std::fs::File::create(&template)
            .unwrap()
            .set_len(crate::utils::file_utils::MAX_READ_FILE_SIZE + 1)
            .unwrap();

        let out = temp_dir.path().join("filled.docx");
        let mut p = params("create_from_template", Some("docx"), &out);
        p.template_path = Some(template.to_string_lossy().to_string());
        p.markdown = Some("## x".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("exceeds the"),
            "{v}"
        );
        assert!(!out.exists());
    }

    #[tokio::test]
    async fn test_office_create_from_template_template_outside_working_dir_rejected() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let outside = std::env::temp_dir().join("outside-office-template.docx");
        std::fs::write(&outside, b"not a docx").unwrap();

        let out = temp_dir.path().join("filled.docx");
        let mut p = params("create_from_template", Some("docx"), &out);
        p.template_path = Some(outside.to_string_lossy().to_string());
        p.markdown = Some("## x".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("Access denied"),
            "{v}"
        );
        assert!(!out.exists());

        let _ = std::fs::remove_file(&outside);
    }

    #[tokio::test]
    async fn test_office_create_from_template_fill_failure_removes_target() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let template = temp_dir.path().join("bad.docx");
        write_fake_zip_docx(&template);

        let out = temp_dir.path().join("filled.docx");
        let mut p = params("create_from_template", Some("docx"), &out);
        p.template_path = Some(template.to_string_lossy().to_string());
        p.markdown = Some("## x".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"].as_str().unwrap_or_default().contains("DOCX"),
            "{v}"
        );
        assert!(!out.exists(), "half-filled target must be removed");
    }

    // ---- P1-2: PPTX layout ----

    #[tokio::test]
    async fn test_office_create_pptx_layout() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("layout.pptx");
        let mut p = params("create", Some("pptx"), &file_path);
        p.slides = Some(vec![SlideInput {
            title: Some("Two Columns".to_string()),
            content: Some(vec!["left".to_string()]),
            layout: Some("twoColumn".to_string()),
            elements: None,
            notes: None,
        }]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        // ppt-rs maps TwoColumn to slideLayout3.xml (SlideLayout::layout_number).
        let rels = read_zip_entry(&file_path, "ppt/slides/_rels/slide1.xml.rels");
        assert!(rels.contains("slideLayout3.xml"), "got: {rels}");
    }

    #[tokio::test]
    async fn test_office_create_pptx_invalid_layout() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("bad-layout.pptx");
        let mut p = params("create", Some("pptx"), &file_path);
        p.slides = Some(vec![SlideInput {
            title: Some("Bad".to_string()),
            content: None,
            layout: Some("fancy".to_string()),
            elements: None,
            notes: None,
        }]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("Invalid layout 'fancy'"),
            "{v}"
        );
        assert!(!file_path.exists());
    }

    // ---- fix2-office 批 1: DOCX blocks + style baseline (F-D1/D2/D3) ----

    /// Style ids referenced by `w:pStyle` in `document.xml`.
    fn pstyle_refs(document: &str) -> Vec<String> {
        let mut refs = Vec::new();
        let mut rest = document;
        while let Some(pos) = rest.find("<w:pStyle w:val=\"") {
            let start = pos + "<w:pStyle w:val=\"".len();
            let end = rest[start..].find('"').map(|e| start + e).unwrap_or(start);
            refs.push(rest[start..end].to_string());
            rest = &rest[end..];
        }
        refs
    }

    /// Style ids declared in `styles.xml`.
    fn style_ids(styles: &str) -> Vec<String> {
        let mut ids = Vec::new();
        let mut rest = styles;
        while let Some(pos) = rest.find("w:styleId=\"") {
            let start = pos + "w:styleId=\"".len();
            let end = rest[start..].find('"').map(|e| start + e).unwrap_or(start);
            ids.push(rest[start..end].to_string());
            rest = &rest[end..];
        }
        ids
    }

    fn block_params(operation: &str, path: &Path, blocks: serde_json::Value) -> OfficeParams {
        let mut p = params(operation, Some("docx"), path);
        p.blocks = Some(serde_json::from_value(blocks).expect("blocks must deserialize"));
        p
    }

    fn write_tiny_bmp(dir: &Path) -> std::path::PathBuf {
        let path = dir.join("pixel.bmp");
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            2,
            2,
            image::Rgb([0, 128, 255]),
        ));
        img.save_with_format(&path, image::ImageFormat::Bmp)
            .unwrap();
        path
    }

    #[tokio::test]
    async fn test_office_create_docx_blocks_registers_style_baseline() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("styles.docx");
        let p = block_params(
            "create",
            &file_path,
            serde_json::json!([{"type": "heading", "level": 1, "text": "Title"}]),
        );
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let styles = read_zip_entry(&file_path, "word/styles.xml");
        let ids = style_ids(&styles);
        for id in [
            "Heading1",
            "Heading2",
            "Heading3",
            "Heading4",
            "Heading5",
            "Heading6",
            "Heading7",
            "Heading8",
            "Heading9",
            "Title",
            "Subtitle",
            "Quote",
            "CodeBlock",
            "Hyperlink",
        ] {
            assert!(ids.contains(&id.to_string()), "styles.xml lacks {id}");
        }
        // §5.4: explicit fonts/colors, never theme references.
        assert!(!styles.contains("themeColor"), "{styles}");
        assert!(styles.contains("Calibri"), "{styles}");

        // no dangling pStyle: every reference resolves in styles.xml.
        let document = read_zip_entry(&file_path, "word/document.xml");
        let refs = pstyle_refs(&document);
        assert!(refs.contains(&"Heading1".to_string()), "{document}");
        for reference in refs {
            assert!(
                ids.contains(&reference) || reference == "Normal",
                "dangling pStyle '{reference}'"
            );
        }
    }

    #[tokio::test]
    async fn test_office_create_docx_blocks_registers_custom_styles() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("custom.docx");
        let p = block_params(
            "create",
            &file_path,
            serde_json::json!([{"type": "paragraph", "text": "custom", "style": "MyCustom"}]),
        );
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let styles = read_zip_entry(&file_path, "word/styles.xml");
        let ids = style_ids(&styles);
        assert!(ids.contains(&"MyCustom".to_string()), "{styles}");
        let document = read_zip_entry(&file_path, "word/document.xml");
        for reference in pstyle_refs(&document) {
            assert!(
                ids.contains(&reference) || reference == "Normal",
                "dangling pStyle '{reference}'"
            );
        }
    }

    #[tokio::test]
    async fn test_office_create_docx_blocks_ten_types() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("blocks.docx");
        let bmp = write_tiny_bmp(temp_dir.path());
        let p = block_params(
            "create",
            &file_path,
            serde_json::json!([
                {"type": "paragraph", "text": "body text", "align": "center"},
                {"type": "heading", "level": 2, "text": "Section"},
                {"type": "list", "ordered": true, "items": [{"text": "one"}, {"text": "two"}]},
                {"type": "table", "headers": ["col a", "col b"], "rows": [["1", "2"]], "options": {"style": "MyTable"}},
                {"type": "image", "path": bmp.to_string_lossy(), "width": 1.5},
                {"type": "page_break"},
                {"type": "toc", "title": "Contents", "max_level": 2},
                {"type": "hyperlink", "text": "example", "url": "https://example.com"},
                {"type": "quote", "text": "quoted line"},
                {"type": "code", "language": "rust", "text": "fn main() {\nprintln!(\"hi\");\n}"}
            ]),
        );
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["created"], true, "{v}");

        let document = read_zip_entry(&file_path, "word/document.xml");
        assert!(document.contains("body text"), "{document}");
        assert!(
            document.contains(r#"<w:pStyle w:val="Heading2" />"#),
            "{document}"
        );
        assert!(document.contains("<w:numPr>"), "{document}");
        assert!(document.contains("<w:tblBorders>"), "{document}");
        assert!(document.contains("<w:drawing>"), "{document}");
        assert!(document.contains(r#"<w:br w:type="page" />"#), "{document}");
        // F-D8 / M-4: the TOC is a real Word field (`w:instrText`) marked dirty
        // so Word refreshes it when the document is opened.
        assert!(document.contains("<w:instrText"), "{document}");
        assert!(document.contains("TOC \\o"), "{document}");
        assert!(document.contains(r#"w:dirty="true""#), "{document}");
        assert!(document.contains("<w:hyperlink"), "{document}");
        assert!(
            document.contains(r#"<w:shd w:val="clear" w:color="auto" w:fill="F0F0F0" />"#),
            "{document}"
        );
        assert!(
            document.contains(r#"w:rFonts w:ascii="Consolas""#),
            "{document}"
        );

        // hyperlink relationship is registered.
        let rels = read_zip_entry(&file_path, "word/_rels/document.xml.rels");
        assert!(rels.contains("https://example.com"), "{rels}");

        let styles = read_zip_entry(&file_path, "word/styles.xml");
        let ids = style_ids(&styles);
        for reference in pstyle_refs(&document) {
            assert!(
                ids.contains(&reference) || reference == "Normal",
                "dangling pStyle '{reference}'"
            );
        }
        // P1-1: the requested table style is applied AND defined (no dead style,
        // no dangling tblStyle reference).
        assert!(
            document.contains(r#"<w:tblStyle w:val="MyTable" />"#),
            "{document}"
        );
        assert!(ids.contains(&"MyTable".to_string()), "{styles}");
    }

    #[tokio::test]
    async fn test_office_create_docx_blocks_real_list_numbering() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("lists.docx");
        let p = block_params(
            "create",
            &file_path,
            serde_json::json!([
                {"type": "list", "ordered": false, "items": [{"text": "bullet"}]},
                {"type": "list", "ordered": true, "items": [{"text": "first"}, {"text": "second", "level": 1}]}
            ]),
        );
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let numbering = read_zip_entry(&file_path, "word/numbering.xml");
        assert!(numbering.contains("<w:abstractNum"), "{numbering}");
        assert!(numbering.contains("<w:num "), "{numbering}");
        assert!(
            numbering.contains(r#"<w:numFmt w:val="bullet" />"#),
            "{numbering}"
        );
        assert!(
            numbering.contains(r#"<w:numFmt w:val="decimal" />"#),
            "{numbering}"
        );

        let document = read_zip_entry(&file_path, "word/document.xml");
        assert!(document.contains("<w:numPr>"), "{document}");
        // bullet keeps the shared numId 100; the ordered list got a fresh
        // instance numId (102) in this document (P2-3).
        assert!(
            document.contains(r#"<w:numId w:val="100" />"#),
            "{document}"
        );
        assert!(
            document.contains(r#"<w:numId w:val="102" />"#),
            "{document}"
        );
        assert!(document.contains(r#"<w:ilvl w:val="1" />"#), "{document}");

        // no character-prefix fallback text in the numbered paragraphs.
        assert!(!document.contains("\u{2022}"), "{document}");
    }

    #[tokio::test]
    async fn test_office_create_docx_blocks_roundtrip() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("roundtrip.docx");
        let p = block_params(
            "create",
            &file_path,
            serde_json::json!([
                {"type": "heading", "level": 1, "text": "Main Title"},
                {"type": "paragraph", "text": "Body paragraph."},
                {"type": "list", "ordered": true, "items": [{"text": "item one"}]},
                {"type": "quote", "text": "quoted line"},
                {"type": "hyperlink", "text": "site", "url": "https://example.com"},
                {"type": "table", "headers": ["h1", "h2"], "rows": [["a", "b"]]}
            ]),
        );
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let data = std::fs::read(&file_path).unwrap();
        let markdown =
            crate::utils::office_extract::extract_docx_markdown(&data).expect("read back");
        assert!(markdown.contains("# Main Title"), "{markdown}");
        assert!(markdown.contains("Body paragraph."), "{markdown}");
        assert!(markdown.contains("item one"), "{markdown}");
        assert!(markdown.contains("1. "), "{markdown}");
        assert!(markdown.contains("> quoted line"), "{markdown}");
        // D09: the read face resolves the hyperlink relationship of
        // `word/_rels/document.xml.rels` back to the target URL (the docx-rs
        // reader only fills `rid`; `HyperlinkData::External.path` is a
        // writer-only field).
        assert!(
            markdown.contains("[site](https://example.com)"),
            "{markdown}"
        );
        assert!(markdown.contains("| --- | --- |"), "{markdown}");
        assert!(markdown.contains("h1"), "{markdown}");
    }

    #[tokio::test]
    async fn test_d08_read_text_distinguishes_bullet_and_ordered_lists() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("d08.docx");
        let p = block_params(
            "create",
            &file_path,
            serde_json::json!([
                {"type": "list", "ordered": false, "items": [{"text": "BulletA"}, {"text": "BulletNested", "level": 1}, {"text": "BulletB"}]},
                {"type": "list", "ordered": true, "items": [{"text": "OrderedA"}, {"text": "OrderedB"}]}
            ]),
        );
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let data = std::fs::read(&file_path).unwrap();
        let markdown =
            crate::utils::office_extract::extract_docx_markdown(&data).expect("read back");
        // D08: `w:numFmt="bullet"` levels used to render as `1.` like the
        // ordered ones.
        assert!(markdown.contains("- BulletA"), "{markdown}");
        assert!(markdown.contains("\n    - BulletNested"), "{markdown}");
        assert!(markdown.contains("- BulletB"), "{markdown}");
        assert!(!markdown.contains("1. BulletA"), "{markdown}");
        assert!(markdown.contains("1. OrderedA"), "{markdown}");
        assert!(markdown.contains("2. OrderedB"), "{markdown}");
    }

    /// F3-02: markdown lists become real Word lists (`w:numPr` + `w:ilvl`)
    /// instead of the literal `• `/`1. ` text this path used to write, and the
    /// nesting depth survives (the parser used to measure the indent of the
    /// *trimmed* line, so every level ended up at `left=720`).
    #[tokio::test]
    async fn test_f3_02_markdown_lists_use_real_numbering_and_nesting() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("md_lists.docx");
        let mut p = params("create", Some("docx"), &file_path);
        p.markdown = Some(
            concat!(
                "# Markdown Lists\n\n",
                "- 一级无序 L1BulletA\n",
                "  - 二级无序 L2BulletA\n",
                "    - 三级无序 L3BulletA\n",
                "- 一级无序 L1BulletB\n\n",
                "1. 一级有序 L1OrderedA\n",
                "   1. 二级有序 L2OrderedA\n",
                "   1. 二级有序 L2OrderedB\n",
                "2. 一级有序 L1OrderedB\n",
            )
            .to_string(),
        );
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let numbering = read_zip_entry(&file_path, "word/numbering.xml");
        assert!(
            numbering.contains(r#"<w:numFmt w:val="bullet" />"#),
            "{numbering}"
        );
        assert!(
            numbering.contains(r#"<w:numFmt w:val="decimal" />"#),
            "{numbering}"
        );

        let document = read_zip_entry(&file_path, "word/document.xml");
        // The shared bullet instance (100) and the ordered list's own instance
        // (102 over the decimal abstract definition 101) — the same ids the
        // blocks face allocates.
        assert!(
            document.contains(r#"<w:numId w:val="100" />"#),
            "{document}"
        );
        assert!(
            document.contains(r#"<w:numId w:val="102" />"#),
            "{document}"
        );
        // Three nesting levels reach `w:ilvl` 0..2.
        for level in 0..=2 {
            assert!(
                document.contains(&format!(r#"<w:ilvl w:val="{level}" />"#)),
                "{document}"
            );
        }
        // No literal marker text survives in the runs.
        assert!(!document.contains('\u{2022}'), "{document}");
        assert!(!document.contains("1. 一级有序"), "{document}");

        let data = std::fs::read(&file_path).unwrap();
        let markdown =
            crate::utils::office_extract::extract_docx_markdown(&data).expect("read back");
        assert!(markdown.contains("- 一级无序 L1BulletA"), "{markdown}");
        assert!(markdown.contains("\n    - 二级无序 L2BulletA"), "{markdown}");
        assert!(
            markdown.contains("\n        - 三级无序 L3BulletA"),
            "{markdown}"
        );
        assert!(markdown.contains("1. 一级有序 L1OrderedA"), "{markdown}");
        assert!(markdown.contains("\n    1. 二级有序 L2OrderedA"), "{markdown}");
        assert!(markdown.contains("2. 一级有序 L1OrderedB"), "{markdown}");
    }

    /// F3-02/P2-3: consecutive ordered lists keep separate counters — the
    /// second list restarts at 1 instead of continuing the first.
    #[tokio::test]
    async fn test_f3_02_markdown_ordered_lists_restart_at_one() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("md_ordered_twice.docx");
        let mut p = params("create", Some("docx"), &file_path);
        p.markdown = Some("1. first one\n2. second one\n\n1. fresh list\n".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let numbering = read_zip_entry(&file_path, "word/numbering.xml");
        assert!(
            numbering.contains(r#"<w:numFmt w:val="decimal" />"#),
            "{numbering}"
        );

        // Each list owns a `w:num` instance: the second list's paragraphs carry
        // a different `numId` than the first list's.
        let document = read_zip_entry(&file_path, "word/document.xml");
        let num_ids: Vec<&str> = document
            .split(r#"<w:numId w:val=""#)
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .collect();
        assert_eq!(num_ids.len(), 3, "{document}");
        assert_ne!(num_ids[0], num_ids[2], "{document}");

        let data = std::fs::read(&file_path).unwrap();
        let markdown =
            crate::utils::office_extract::extract_docx_markdown(&data).expect("read back");
        assert!(markdown.contains("1. first one"), "{markdown}");
        assert!(markdown.contains("2. second one"), "{markdown}");
        assert!(markdown.contains("1. fresh list"), "{markdown}");
        assert!(!markdown.contains("3. fresh list"), "{markdown}");
    }

    #[tokio::test]
    async fn test_d18_markdown_table_writes_one_grid_col_per_column() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("d18.docx");
        let mut p = params("create", Some("docx"), &file_path);
        p.markdown =
            Some("| a | b | c |\n| --- | --- | --- |\n| 1 | 2 | 3 |\n| 4 | 5 | 6 |".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let document = read_zip_entry(&file_path, "word/document.xml");
        // D18: the markdown path used to emit an empty `<w:tblGrid />`, which
        // readers such as python-docx report as `3 x 0` columns.
        assert_eq!(
            document.matches("<w:gridCol ").count(),
            3,
            "{document}"
        );
        assert!(!document.contains("<w:tblGrid />"), "{document}");
        assert!(!document.contains("<w:tblGrid></w:tblGrid>"), "{document}");
        // The widths add up to the default content width (8504 twips).
        let widths: Vec<u32> = document
            .split("<w:gridCol ")
            .skip(1)
            .filter_map(|chunk| {
                chunk
                    .split("w:w=\"")
                    .nth(1)?
                    .split('"')
                    .next()?
                    .parse::<u32>()
                    .ok()
            })
            .collect();
        assert_eq!(widths.iter().sum::<u32>(), 8504, "{document}");
    }

    #[tokio::test]
    async fn test_d20_markdown_link_is_a_real_hyperlink_and_quote_matches_blocks() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("d20.docx");
        let mut p = params("create", Some("docx"), &file_path);
        p.markdown = Some("[site](https://example.com/lnk)\n\n> quoted line".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let document = read_zip_entry(&file_path, "word/document.xml");
        // D20④: the target used to live only in styled text.
        assert!(document.contains("<w:hyperlink"), "{document}");
        let rels = read_zip_entry(&file_path, "word/_rels/document.xml.rels");
        assert!(rels.contains("https://example.com/lnk"), "{rels}");
        // D20③: the markdown path now writes the same `Quote` style the
        // `blocks` face writes.
        assert!(
            document.contains(r#"<w:pStyle w:val="Quote" />"#),
            "{document}"
        );

        let data = std::fs::read(&file_path).unwrap();
        let markdown =
            crate::utils::office_extract::extract_docx_markdown(&data).expect("read back");
        assert!(
            markdown.contains("[site](https://example.com/lnk)"),
            "{markdown}"
        );
        assert!(markdown.contains("> quoted line"), "{markdown}");
    }

    #[tokio::test]
    async fn test_d15_info_images_counts_media_files() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let png = temp_dir.path().join("dot.png");
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            2,
            2,
            image::Rgb([0, 128, 255]),
        ))
        .save_with_format(&png, image::ImageFormat::Png)
        .expect("write test image");

        let file_path = temp_dir.path().join("d15.pptx");
        let mut p = params("create", Some("pptx"), &file_path);
        p.slides = Some(vec![
            serde_json::from_value(serde_json::json!({
                "title": "One",
                "content": ["bullet"],
                "elements": [{"type": "image", "path": png.to_string_lossy()}]
            }))
            .expect("slide fixture"),
            serde_json::from_value(serde_json::json!({"title": "Two"}))
                .expect("slide fixture"),
        ]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let stats = crate::utils::office_stats::get_office_document_stats(
            &std::fs::read(&file_path).unwrap(),
            "pptx",
        );
        // D15: `ppt/slides/_rels/*` used to be counted as images too, so a deck
        // reported one image per relationship entry (11 for a one-picture
        // deck). The media directory is the bookkeeping `read_mode=images` uses.
        assert_eq!(stats.images, Some(1), "{stats:?}");
        assert_eq!(stats.pages, Some(2), "{stats:?}");
    }

    #[tokio::test]
    async fn test_d16_outline_marks_image_and_page_break_paragraphs() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let png = temp_dir.path().join("dot.png");
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            2,
            2,
            image::Rgb([255, 0, 0]),
        ))
        .save_with_format(&png, image::ImageFormat::Png)
        .expect("write test image");

        let file_path = temp_dir.path().join("d16.docx");
        let p = block_params(
            "create",
            &file_path,
            serde_json::json!([
                {"type": "paragraph", "text": "before"},
                {"type": "image", "path": png.to_string_lossy(), "width": 1.0},
                {"type": "page_break"},
                {"type": "paragraph", "text": "after"}
            ]),
        );
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let outline = crate::utils::office_extract::extract_docx_outline(
            &std::fs::read(&file_path).unwrap(),
        )
        .expect("outline");
        // D16: both paragraphs used to read `(empty)`.
        assert!(outline.contains("\"(image)\""), "{outline}");
        assert!(outline.contains("\"(page break)\""), "{outline}");
    }

    #[tokio::test]
    async fn test_d09_read_text_resolves_external_hyperlink_target() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("d09.docx");
        let p = block_params(
            "create",
            &file_path,
            serde_json::json!([
                {"type": "paragraph", "text": "before"},
                {"type": "hyperlink", "text": "site", "url": "https://example.com/hl"},
                {"type": "paragraph", "text": "after"}
            ]),
        );
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let data = std::fs::read(&file_path).unwrap();
        let markdown =
            crate::utils::office_extract::extract_docx_markdown(&data).expect("read back");
        assert!(
            markdown.contains("[site](https://example.com/hl)"),
            "{markdown}"
        );
    }

    #[tokio::test]
    async fn test_d09_read_text_without_the_hyperlink_relationship_falls_back_to_text() {
        // A document whose `w:hyperlink` points at an `r:id` no relationship
        // defines must still be readable: the link degrades to its bare text,
        // nothing panics. The hyperlink is built from the struct (not
        // `Hyperlink::new`) so docx-rs registers no relationship for it.
        let link = docx_rs::Hyperlink {
            link: docx_rs::HyperlinkData::External {
                rid: "rIdMissing".to_string(),
                path: String::new(),
            },
            history: None,
            children: vec![docx_rs::ParagraphChild::Run(Box::new(
                docx_rs::Run::new().add_text("site"),
            ))],
        };
        let docx = docx_rs::Docx::new().add_paragraph(
            docx_rs::Paragraph::new().add_hyperlink(link),
        );
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .expect("pack");

        let data = output;
        let markdown =
            crate::utils::office_extract::extract_docx_markdown(&data).expect("read back");
        assert!(markdown.contains("site"), "{markdown}");
        assert!(!markdown.contains("https://example.com/hl"), "{markdown}");
    }

    #[tokio::test]
    async fn test_office_create_docx_markdown_registers_heading_styles() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("markdown.docx");
        let mut p = params("create", Some("docx"), &file_path);
        p.markdown = Some("# Markdown Title\n\nbody".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let styles = read_zip_entry(&file_path, "word/styles.xml");
        assert!(
            styles.contains(r#"w:styleId="Heading1""#),
            "markdown path must register heading styles: {styles}"
        );

        let data = std::fs::read(&file_path).unwrap();
        let markdown =
            crate::utils::office_extract::extract_docx_markdown(&data).expect("read back");
        assert!(markdown.contains("# "), "{markdown}");
        assert!(markdown.contains("Markdown Title"), "{markdown}");
    }

    #[tokio::test]
    async fn test_office_create_docx_blocks_empty_rejected() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("empty-blocks.docx");
        let p = block_params("create", &file_path, serde_json::json!([]));
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'blocks' must not be empty"),
            "{v}"
        );
        assert!(!file_path.exists());
    }

    #[tokio::test]
    async fn test_office_create_docx_blocks_with_empty_markdown_string() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("empty-markdown.docx");
        let mut p = block_params(
            "create",
            &file_path,
            serde_json::json!([{"type": "paragraph", "text": "blocks win"}]),
        );
        // P2-1: clients commonly send "" for optional strings; that is "absent".
        p.markdown = Some(String::new());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        let document = read_zip_entry(&file_path, "word/document.xml");
        assert!(document.contains("blocks win"), "{document}");
    }

    #[tokio::test]
    async fn test_office_create_docx_blocks_markdown_conflict() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("conflict.docx");
        let mut p = block_params(
            "create",
            &file_path,
            serde_json::json!([{"type": "paragraph", "text": "blocks"}]),
        );
        p.markdown = Some("# markdown".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("mutually exclusive"),
            "{v}"
        );
        assert!(!file_path.exists());
    }

    #[tokio::test]
    async fn test_office_create_docx_blocks_rejected_for_pptx() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("slides.pptx");
        let mut p = params("create", Some("pptx"), &file_path);
        p.blocks = Some(vec![ContentBlock::PageBreak]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'blocks' is only supported for file_type=\"docx\""),
            "{v}"
        );
        assert!(!file_path.exists());
    }

    #[tokio::test]
    async fn test_office_create_pptx_empty_blocks_array_is_not_provided() {
        // P3-A: `blocks: []` counts as "not provided", so the pptx guard does
        // not fire; the response names the missing content source instead.
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("empty-blocks.pptx");
        let mut p = params("create", Some("pptx"), &file_path);
        p.blocks = Some(Vec::new());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("slides is required for pptx creation"),
            "{v}"
        );
        assert!(!file_path.exists());
    }

    #[tokio::test]
    async fn test_office_create_rejects_format_and_table_options() {
        // P2-2: the batch-2 edit-only parameters must not be silently dropped
        // by the create face (they belong to operation=format/insert_table).
        let temp_dir = tempfile::TempDir::new().unwrap();

        let file_path = temp_dir.path().join("guard-format.docx");
        let mut p = params("create", Some("docx"), &file_path);
        p.markdown = Some("# Title".to_string());
        p.format_options =
            Some(serde_json::from_str(r#"{"text":{"bold":true}}"#).expect("format options"));
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains(
                    "'format_options'/'table_options' are only supported by operation=\"format\"/\"insert_table\""
                ),
            "{v}"
        );
        assert!(!file_path.exists());

        let table_path = temp_dir.path().join("guard-table.docx");
        let mut p = params("create", Some("docx"), &table_path);
        p.markdown = Some("# Title".to_string());
        p.table_options = Some(serde_json::from_str(r#"{"header":true}"#).expect("table options"));
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'format_options'/'table_options' are only supported"),
            "{v}"
        );
        assert!(!table_path.exists());
    }

    #[tokio::test]
    async fn test_office_create_docx_blocks_invalid_value_reports_index() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("bad-block.docx");
        let p = block_params(
            "create",
            &file_path,
            serde_json::json!([
                {"type": "paragraph", "text": "ok"},
                {"type": "paragraph", "text": "bad", "align": "sideways"}
            ]),
        );
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        let error = v["error"].as_str().unwrap_or_default();
        assert!(error.contains("blocks[1]"), "{v}");
        assert!(error.contains("Invalid align"), "{v}");
        assert!(!file_path.exists());
    }

    #[tokio::test]
    async fn test_office_create_docx_blocks_image_outside_working_dir_rejected() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("outside-image.docx");
        let outside = std::env::temp_dir().join("outside-office-blocks-image.bmp");
        std::fs::write(&outside, tiny_bmp_bytes()).unwrap();
        let p = block_params(
            "create",
            &file_path,
            serde_json::json!([{"type": "image", "path": outside.to_string_lossy()}]),
        );
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("Access denied"),
            "{v}"
        );
        assert!(!file_path.exists());
        let _ = std::fs::remove_file(&outside);
    }

    #[tokio::test]
    async fn test_office_create_from_template_accepts_blocks() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let template = temp_dir.path().join("template.docx");
        let mut tp = params("create", Some("docx"), &template);
        tp.markdown = Some("# Template Title\n\nTemplate body.".to_string());
        let v = run_create(tp, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let out = temp_dir.path().join("filled-blocks.docx");
        let mut p = block_params(
            "create_from_template",
            &out,
            serde_json::json!([{"type": "heading", "level": 2, "text": "Appended Section"}]),
        );
        p.template_path = Some(template.to_string_lossy().to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let document = read_zip_entry(&out, "word/document.xml");
        assert!(document.contains("Template Title"), "{document}");
        assert!(document.contains("Appended Section"), "{document}");
    }

    // ---- §5.10: create 产物属性（生成时刻 + 非 unknown 类 creator）----

    /// `created`/`modified` must carry the generation time, not the writers'
    /// 1970 placeholder.
    fn assert_generation_timestamp(element: &str, core: &str) {
        let prefix = chrono::Utc::now().format("%Y-%m-%dT").to_string();
        assert!(
            core.contains(element) && core.contains(&prefix),
            "{element} must carry today's date: {core}"
        );
        assert!(!core.contains("1970-01-01"), "{core}");
    }

    #[tokio::test]
    async fn test_office_create_docx_writes_generation_properties() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("create-props.docx");
        let mut p = params("create", Some("docx"), &file_path);
        p.markdown = Some("# Title\n\nbody".to_string());
        p.properties = Some(
            serde_json::from_str(r#"{"author":"Alice","title":"Report"}"#).expect("properties"),
        );
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let core = read_zip_entry(&file_path, "docProps/core.xml");
        assert!(core.contains("<dc:creator>Alice</dc:creator>"), "{core}");
        assert!(
            core.contains("<cp:lastModifiedBy>Alice</cp:lastModifiedBy>"),
            "{core}"
        );
        assert!(core.contains("<dc:title>Report</dc:title>"), "{core}");
        assert!(core.contains("<dcterms:created"), "{core}");
        assert_generation_timestamp("<dcterms:created", &core);
        assert_generation_timestamp("<dcterms:modified", &core);
    }

    #[tokio::test]
    async fn test_office_create_docx_without_author_has_a_human_creator() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("create-props-default.docx");
        let mut p = params("create", Some("docx"), &file_path);
        p.markdown = Some("plain".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let core = read_zip_entry(&file_path, "docProps/core.xml");
        assert!(!core.contains("<dc:creator>unknown</dc:creator>"), "{core}");
        assert!(!core.contains("docx-rs"), "{core}");
        // non-empty creator (OS user name or the neutral fallback).
        let creator = core
            .split("<dc:creator>")
            .nth(1)
            .and_then(|rest| rest.split("</dc:creator>").next())
            .unwrap_or_default()
            .to_string();
        assert!(
            !creator.trim().is_empty(),
            "creator must not be empty: {core}"
        );
    }

    #[tokio::test]
    async fn test_office_create_pptx_writes_generation_properties() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("create-props.pptx");
        let mut p = params("create", Some("pptx"), &file_path);
        p.slides = Some(vec![SlideInput {
            title: Some("Slide".to_string()),
            content: Some(vec!["body".to_string()]),
            layout: None,
            elements: None,
            notes: None,
        }]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let core = read_zip_entry(&file_path, "docProps/core.xml");
        assert!(!core.contains("pptx-rs"), "{core}");
        assert!(!core.contains("<dc:creator>unknown</dc:creator>"), "{core}");
        assert_generation_timestamp("<dcterms:created", &core);
        assert_generation_timestamp("<dcterms:modified", &core);
    }

    #[tokio::test]
    async fn test_office_create_rejects_edit_only_parameters() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("guarded.docx");
        let mut p = params("create", Some("docx"), &file_path);
        p.markdown = Some("body".to_string());
        p.image_options = Some(serde_json::from_str(r#"{"height":2.0}"#).expect("image options"));
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("image_options"),
            "{v}"
        );
        assert!(!file_path.exists());

        // r6-office-56 修正轮: `chart_data` belongs to set_chart_data too.
        let mut p = params("create", Some("docx"), &file_path);
        p.markdown = Some("body".to_string());
        p.chart_data = Some(
            serde_json::from_str(r#"{"categories":["Q1"],"series":[{"name":"s","values":[1.0]}]}"#)
                .expect("chart data"),
        );
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'chart_data' is only supported by operation=\"set_chart_data\""),
            "{v}"
        );
        assert!(!file_path.exists());
    }

    /// r6-pdf-cd D2: `operation="create"` produces a PDF through the pure-Rust
    /// engine (no LibreOffice) and the result reads back (§6.1 creation row).
    /// The font comes from `PDFRS_UNICODE_FONT_PATH`, which `main` sets once at
    /// startup — the test emulates that through the shared guard (R3: same lock
    /// as `utils::pdf_create`, so the default parallel `cargo test` cannot race).
    #[tokio::test]
    async fn test_office_create_pdf_from_markdown() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file = temp_dir.path().join("created.pdf");
        let detected = crate::utils::pdf_font::detect_system_font()
            .ok()
            .map(|(path, _)| path);
        let _env_guard = crate::utils::pdf_create::test_env::EnvFontGuard::set(detected.as_deref());
        let markdown = if detected.is_some() {
            "# 标题\n\n中文段落 Mixed Latin text.\n"
        } else {
            "# Title\n\nLatin only.\n"
        };

        let mut p = params("create", Some("pdf"), &file);
        p.markdown = Some(markdown.to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let data = std::fs::read(&file).unwrap();
        let document = lopdf::Document::load_mem(&data).expect("created PDF parses");
        assert!(!document.get_pages().is_empty());
        let (text, _) = crate::utils::office_extract::extract_pdf_text_with_stats(&data, None)
            .expect("created PDF reads back");
        if detected.is_some() {
            assert!(text.contains("标题"), "got: {text}");
            assert!(text.contains("中文段落"), "got: {text}");
        }
        assert!(text.contains("Latin"), "got: {text}");

        // Creation still refuses to overwrite.
        let mut p = params("create", Some("pdf"), &file);
        p.markdown = Some("other".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("already exists"),
            "{v}"
        );

        // P2-1: an image reference outside the working directory is refused.
        let outside = temp_dir.path().join("outside.png");
        std::fs::write(&outside, b"not an image").unwrap();
        let sandbox = temp_dir.path().join("sandbox");
        std::fs::create_dir_all(&sandbox).unwrap();
        let nested = sandbox.join("nested.pdf");
        let mut p = params("create", Some("pdf"), &nested);
        p.markdown = Some(format!("# T\n\n![x]({})\n", outside.display()));
        let v = run_create(p, &sandbox).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("is restricted to the working directory"),
            "{v}"
        );
        assert!(!nested.exists());
    }

    /// r6-pdf-a P2-1: PDF read/edit-only parameters must fail loudly on the
    /// create face instead of being silently ignored (plan §2.1 guard rule).
    #[tokio::test]
    async fn test_office_create_rejects_pdf_face_parameters() {
        let temp_dir = tempfile::TempDir::new().unwrap();

        for (name, apply) in [
            (
                "password",
                (|p: &mut OfficeParams| p.password = Some("secret".to_string()))
                    as fn(&mut OfficeParams),
            ),
            ("rotation", |p: &mut OfficeParams| p.rotation = Some(90)),
            ("page_indices", |p: &mut OfficeParams| {
                p.page_indices = Some(vec![0])
            }),
            ("output_path", |p: &mut OfficeParams| {
                p.output_path = Some("out.pdf".to_string())
            }),
            ("output_dir", |p: &mut OfficeParams| {
                p.output_dir = Some("out".to_string())
            }),
            ("position_x", |p: &mut OfficeParams| {
                p.position_x = Some(10.0)
            }),
            ("position_y", |p: &mut OfficeParams| {
                p.position_y = Some(10.0)
            }),
            ("font_size", |p: &mut OfficeParams| p.font_size = Some(10.0)),
            ("color", |p: &mut OfficeParams| {
                p.color = Some("#000000".to_string())
            }),
            ("font_file", |p: &mut OfficeParams| {
                p.font_file = Some("f.ttf".to_string())
            }),
        ] {
            let file_path = temp_dir.path().join(format!("guarded-{name}.docx"));
            let mut p = params("create", Some("docx"), &file_path);
            p.markdown = Some("body".to_string());
            apply(&mut p);
            let v = run_create(p, temp_dir.path()).await;
            assert_eq!(v["success"], false, "{name}: {v}");
            assert!(
                v["error"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(&format!("'{}' is only supported", name)),
                "{name}: {v}"
            );
            assert!(!v.to_string().contains("secret"), "{name}: {v}");
            assert!(!file_path.exists(), "{name}");
        }
    }

    // ---- fix2-office 批 4: PPTX elements + generation-time XML post-processing ----

    /// 1x1 transparent PNG fixture (same bytes the ppt-rs docs use).
    const TINY_PNG_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    fn write_tiny_png(dir: &Path) -> std::path::PathBuf {
        use base64::Engine as _;
        let path = dir.join("tiny.png");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(TINY_PNG_BASE64)
            .expect("decode PNG fixture");
        std::fs::write(&path, bytes).expect("write PNG fixture");
        path
    }

    fn zip_entries(path: &Path) -> Vec<String> {
        let data = std::fs::read(path).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
        (0..archive.len())
            .map(|index| archive.by_index(index).unwrap().name().to_string())
            .collect()
    }

    /// A slide built from an `elements` JSON literal (no title/content).
    fn element_slide(title: &str, elements_json: &str, notes: Option<&str>) -> SlideInput {
        slide_with(title, None, None, Some(elements_json), notes)
    }

    /// A slide with an explicit layout and optional title/content.
    fn slide_with(
        title: &str,
        content: Option<&[&str]>,
        layout: Option<&str>,
        elements_json: Option<&str>,
        notes: Option<&str>,
    ) -> SlideInput {
        SlideInput {
            title: Some(title.to_string()),
            content: content
                .map(|bullets| bullets.iter().map(|bullet| bullet.to_string()).collect()),
            layout: layout.map(str::to_string),
            elements: elements_json.map(|json| serde_json::from_str(json).expect("elements JSON")),
            notes: notes.map(str::to_string),
        }
    }

    /// (shape id, first text, first run size) for every `p:sp` of a slide XML.
    fn slide_shapes(xml: &str) -> Vec<(u32, String, Option<u32>)> {
        let root = ppt_rs::oxml::XmlParser::parse_str(xml).expect("parse slide XML");
        let sp_tree = root.find_descendant("spTree").expect("p:spTree");
        sp_tree
            .find_all("sp")
            .into_iter()
            .map(|sp| {
                let id = sp
                    .find_descendant("cNvPr")
                    .and_then(|node| node.attr("id"))
                    .and_then(|id| id.parse().ok())
                    .unwrap_or(0);
                let text = sp
                    .find_descendant("t")
                    .map(|node| node.text.clone())
                    .unwrap_or_default();
                let size = sp
                    .find_descendant("rPr")
                    .and_then(|node| node.attr("sz"))
                    .and_then(|size| size.parse().ok());
                (id, text, size)
            })
            .collect()
    }

    #[tokio::test]
    async fn test_office_create_pptx_elements_all_types() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("elements.pptx");
        write_tiny_png(temp_dir.path());

        let elements = r#"[
            {"type":"text_box","text":"Summary","left":0.5,"top":0.5,"width":4.0,"height":1.0,
             "font":{"name":"Arial","size":20,"bold":true,"color":"C00000"},
             "align":"center","bullets":[{"text":"first point","level":0}]},
            {"type":"table","rows":[["Metric","Target"],["Revenue","12"]],"header":true},
            {"type":"chart","chart_type":"pie","title":"Split","categories":["A","B"],
             "series":[{"name":"s","values":[1.0,2.0]}]},
            {"type":"image","path":"tiny.png"},
            {"type":"shape","shape_type":"star5","fill":"FFD966","line_color":"000000",
             "text":"star","font":{"size":12}},
            {"type":"connector","connector_type":"straight","start":[0.5,6.5],"end":[3.5,6.5]},
            {"type":"background","kind":"solid","color":"1F3864"}
        ]"#;

        let mut p = params("create", Some("pptx"), &file_path);
        p.slides = Some(vec![
            element_slide("Elements", elements, Some("Speaker note text")),
            SlideInput {
                title: Some("Legacy".to_string()),
                content: Some(vec!["plain bullet".to_string()]),
                layout: None,
                elements: None,
                notes: None,
            },
        ]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(
            v["message"]
                .as_str()
                .unwrap_or_default()
                .contains("7 element(s) applied in total"),
            "{v}"
        );

        let slide1 = read_zip_entry(&file_path, "ppt/slides/slide1.xml");
        for expected in [
            "graphicFrame",
            "<a:tbl>",
            "<a:t>Metric</a:t>",
            "c:chart",
            "<p:pic>",
            "prstGeom prst=\"star5\"",
            "cxnSp",
            "sz=\"2000\"",
            "<a:srgbClr val=\"C00000\"/>",
            "<a:buChar",
            "algn=\"ctr\"",
        ] {
            assert!(slide1.contains(expected), "missing {expected} in: {slide1}");
        }
        // Background: bgRef replaced by the requested fill (§9.1 v1.1).
        assert!(!slide1.contains("bgRef"), "{slide1}");
        assert!(slide1.contains("<p:bgPr>"), "{slide1}");
        assert!(slide1.contains("<a:srgbClr val=\"1F3864\"/>"), "{slide1}");

        // The control slide keeps the generator's own background reference.
        let slide2 = read_zip_entry(&file_path, "ppt/slides/slide2.xml");
        assert!(slide2.contains("<p:bgRef"), "{slide2}");
        assert!(slide2.contains("<a:t>plain bullet</a:t>"), "{slide2}");

        let entries = zip_entries(&file_path);
        for part in [
            "ppt/charts/chart1.xml",
            "ppt/charts/_rels/chart1.xml.rels",
            "ppt/embeddings/Microsoft_Excel_Sheet1.xlsx",
            "ppt/notesSlides/notesSlide1.xml",
            "ppt/media/image1.png",
        ] {
            assert!(
                entries.iter().any(|entry| entry == part),
                "missing {part} in {entries:?}"
            );
        }
        let notes = read_zip_entry(&file_path, "ppt/notesSlides/notesSlide1.xml");
        assert!(notes.contains("Speaker note text"), "{notes}");
    }

    #[tokio::test]
    async fn test_office_create_pptx_elements_order_invariant() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("order.pptx");
        let elements = r#"[
            {"type":"text_box","text":"one","font":{"size":10}},
            {"type":"text_box","text":"two","font":{"size":20}},
            {"type":"text_box","text":"three","font":{"size":30}},
            {"type":"text_box","text":"four","font":{"size":40}},
            {"type":"text_box","text":"five","font":{"size":50}}
        ]"#;
        let mut p = params("create", Some("pptx"), &file_path);
        p.slides = Some(vec![element_slide("Order", elements, None)]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let xml = read_zip_entry(&file_path, "ppt/slides/slide1.xml");
        let shapes = slide_shapes(&xml);
        let element_shapes: Vec<&(u32, String, Option<u32>)> =
            shapes.iter().filter(|(id, _, _)| *id >= 1000).collect();
        assert_eq!(element_shapes.len(), 5, "{shapes:?}");
        for (index, (id, text, size)) in element_shapes.iter().enumerate() {
            assert_eq!(*id, 1000 + index as u32, "{shapes:?}");
            assert_eq!(
                *size,
                Some((index as u32 + 1) * 1000),
                "formatting landed on the wrong shape: {id} ({text})"
            );
        }
        for (index, expected_text) in ["one", "two", "three", "four", "five"].iter().enumerate() {
            assert_eq!(&element_shapes[index].1, expected_text, "{shapes:?}");
        }
    }

    /// M-1 + §3.2 family assertions + X-1/X-9 (round 6 batch 1), end to end
    /// through `create`: 2 slides with 1 and 4 charts, every part checked by
    /// its family root node and family reference rules, every embedded
    /// workbook by calamine read-back.
    #[tokio::test]
    async fn test_office_create_pptx_chart_families_end_to_end() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("chart-families.pptx");
        let mut p = params("create", Some("pptx"), &file_path);
        p.slides = Some(vec![
            element_slide(
                "Categories",
                r#"[{"type":"chart","chart_type":"bar","title":"bar-one","categories":["Q1","Q2"],
                     "series":[{"name":"s1","values":[1.0,2.0]},{"name":"s2","values":[3.0,4.0]}]}]"#,
                None,
            ),
            element_slide(
                "Others",
                r#"[{"type":"chart","chart_type":"pie","title":"pie-two","categories":["Q1","Q2"],
                     "series":[{"name":"s-pie","values":[3.0,4.0]}]},
                    {"type":"chart","chart_type":"doughnut","title":"doughnut-three","categories":["Q1","Q2"],
                     "series":[{"name":"s-do","values":[5.0,6.0]}]},
                    {"type":"chart","chart_type":"scatter","title":"scatter-four","categories":["Q1","Q2"],
                     "series":[{"name":"s-sc","values":[7.0,8.0]},{"name":"s-sc2","values":[9.0,10.0]}]},
                    {"type":"chart","chart_type":"bubble","title":"bubble-five","categories":["Q1","Q2"],
                     "series":[{"name":"s-bub","values":[2.0,-3.0]}]}]"#,
                None,
            ),
        ]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        // M-1: sum(charts) == chart part count, numbered across the deck.
        let entries = zip_entries(&file_path);
        let chart_count = entries
            .iter()
            .filter(|entry| entry.starts_with("ppt/charts/chart") && entry.ends_with(".xml"))
            .count();
        assert_eq!(chart_count, 5, "chart part count: {entries:?}");

        let part =
            |index: usize| read_zip_entry(&file_path, &format!("ppt/charts/chart{index}.xml"));
        for (index, (root, title)) in [
            (1, ("barChart", "bar-one")),
            (2, ("pieChart", "pie-two")),
            (3, ("doughnutChart", "doughnut-three")),
            (4, ("scatterChart", "scatter-four")),
            (5, ("bubbleChart", "bubble-five")),
        ] {
            let xml = part(index);
            assert!(xml.contains(root), "chart{index} is not {root}: {xml}");
            assert!(xml.contains(title), "chart{index} is not '{title}': {xml}");
        }

        // Category family: series i → its own column, renumbered points,
        // c:ptCount, untouched categories.
        let categories = part(1);
        assert!(categories.contains("Sheet1!$B$2:$B$3"), "{categories}");
        assert!(categories.contains("Sheet1!$C$2:$C$3"), "{categories}");
        assert!(categories.contains("Sheet1!$A$2:$A$3"), "{categories}");
        assert_eq!(num_cache_pt_counts(&categories), vec![2, 2], "{categories}");
        assert_eq!(
            num_cache_point_indices(&categories),
            vec!["0", "1", "0", "1"],
            "X-9: point indices must not repeat the literal 0: {categories}"
        );

        // Pie: references untouched (B val / A cat), inline rich name, just ptCount.
        let pie = part(2);
        assert!(pie.contains("Sheet1!$B$2:$B$3"), "{pie}");
        assert!(pie.contains("Sheet1!$A$2:$A$3"), "{pie}");
        assert!(
            !pie.contains("Sheet1!$B$1"),
            "pie names stay inline rich: {pie}"
        );
        assert_eq!(num_cache_pt_counts(&pie), vec![2], "{pie}");

        // Doughnut: name formula reads $B$1, references untouched.
        let doughnut = part(3);
        assert!(doughnut.contains("Sheet1!$B$1"), "{doughnut}");
        assert!(doughnut.contains("Sheet1!$B$2:$B$3"), "{doughnut}");
        assert!(doughnut.contains("Sheet1!$A$2:$A$3"), "{doughnut}");
        assert_eq!(num_cache_pt_counts(&doughnut), vec![2], "{doughnut}");

        // Scatter: x keeps the numeric A column, y and the name cell split per
        // series, every numeric cache carries ptCount.
        let scatter = part(4);
        assert_eq!(scatter.matches("Sheet1!$A$2:$A$3").count(), 2, "{scatter}");
        assert!(scatter.contains("Sheet1!$B$2:$B$3"), "{scatter}");
        assert!(scatter.contains("Sheet1!$C$2:$C$3"), "{scatter}");
        assert!(scatter.contains("Sheet1!$B$1"), "{scatter}");
        assert!(scatter.contains("Sheet1!$C$1"), "{scatter}");
        assert_eq!(
            scatter.matches("Sheet1!$B$2:$B$3").count(),
            1,
            "yVal must be split per series: {scatter}"
        );
        assert_eq!(num_cache_pt_counts(&scatter), vec![2, 2, 2, 2], "{scatter}");

        // Bubble: the generated A/B/C references stay, every cache gains ptCount.
        let bubble = part(5);
        assert!(bubble.contains("Sheet1!$A$2:$A$3"), "{bubble}");
        assert!(bubble.contains("Sheet1!$B$2:$B$3"), "{bubble}");
        assert!(bubble.contains("Sheet1!$C$2:$C$3"), "{bubble}");
        assert_eq!(num_cache_pt_counts(&bubble), vec![2, 2, 2], "{bubble}");

        // X-1: every embedded workbook is the chart's real data, not the
        // ppt-rs reference file, and calamine reads the family layout back.
        for (index, rows) in [
            (
                1,
                vec![
                    vec!["", "s1", "s2"],
                    vec!["Q1", "1", "3"],
                    vec!["Q2", "2", "4"],
                ],
            ),
            (2, vec![vec!["", "s-pie"], vec!["Q1", "3"], vec!["Q2", "4"]]),
            (3, vec![vec!["", "s-do"], vec!["Q1", "5"], vec!["Q2", "6"]]),
            (
                4,
                vec![
                    vec!["", "s-sc", "s-sc2"],
                    vec!["1", "7", "9"],
                    vec!["2", "8", "10"],
                ],
            ),
            (
                5,
                vec![
                    vec!["", "s-bub", ""],
                    vec!["1", "2", "2"],
                    vec!["2", "-3", "3"],
                ],
            ),
        ] {
            let workbook = read_zip_bytes(
                &file_path,
                &format!("ppt/embeddings/Microsoft_Excel_Sheet{index}.xlsx"),
            );
            assert!(
                workbook.as_slice() != ppt_rs::generator::charts::reference_workbook_bytes(),
                "Sheet{index} must not be the static reference workbook (X-1)"
            );
            assert_eq!(read_workbook_rows(&workbook), rows, "Sheet{index}");
        }
    }

    /// Every one of the 21 chart types gets a real embedded workbook (the
    /// X-1 全族口径), readable with the generated category/value columns.
    #[tokio::test]
    async fn test_office_create_pptx_every_chart_type_gets_a_real_workbook() {
        use ppt_rs::ChartType;
        let temp_dir = tempfile::TempDir::new().unwrap();
        for chart_type in [
            ChartType::Bar,
            ChartType::BarHorizontal,
            ChartType::BarStacked,
            ChartType::BarStacked100,
            ChartType::Line,
            ChartType::LineMarkers,
            ChartType::LineStacked,
            ChartType::Pie,
            ChartType::Doughnut,
            ChartType::Area,
            ChartType::AreaStacked,
            ChartType::AreaStacked100,
            ChartType::Scatter,
            ChartType::ScatterLines,
            ChartType::ScatterSmooth,
            ChartType::Bubble,
            ChartType::Radar,
            ChartType::RadarFilled,
            ChartType::StockHLC,
            ChartType::StockOHLC,
            ChartType::Combo,
        ] {
            let file_path = temp_dir
                .path()
                .join(format!("{}.pptx", chart_type.as_str()));
            let chart = format!(
                r#"[{{"type":"chart","chart_type":"{}","categories":["Q1","Q2"],
                     "series":[{{"name":"s","values":[1.0,2.0]}}]}}]"#,
                chart_type.as_str()
            );
            let mut p = params("create", Some("pptx"), &file_path);
            p.slides = Some(vec![element_slide("T", &chart, None)]);
            let v = run_create(p, temp_dir.path()).await;
            assert_eq!(v["success"], true, "{}: {v}", chart_type.as_str());

            let xml = read_zip_entry(&file_path, "ppt/charts/chart1.xml");
            assert!(
                xml.contains(&format!("<c:{}", chart_root(chart_type))),
                "{}: unexpected chart root: {xml}",
                chart_type.as_str()
            );
            let counts = num_cache_pt_counts(&xml);
            assert!(
                !counts.is_empty() && counts.iter().all(|count| *count == 2),
                "{}: every numCache needs ptCount=2: {counts:?}",
                chart_type.as_str()
            );
            let workbook = read_zip_bytes(&file_path, "ppt/embeddings/Microsoft_Excel_Sheet1.xlsx");
            assert!(
                workbook.as_slice() != ppt_rs::generator::charts::reference_workbook_bytes(),
                "{}: the workbook is still the static reference file",
                chart_type.as_str()
            );
            let rows = read_workbook_rows(&workbook);
            assert_eq!(rows.len(), 3, "{}: {rows:?}", chart_type.as_str());
        }
    }

    /// The temp-deck path of `add_slide` rewrites the chart part before
    /// `plan_transfers` copies it into the target deck.
    #[tokio::test]
    async fn test_office_add_slide_chart_workbook_is_real_data() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("add-chart.pptx");
        let create = r#"[{"type":"text_box","text":"seed"}]"#;
        let mut p = params("create", Some("pptx"), &file_path);
        p.slides = Some(vec![element_slide("Seed", create, None)]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let mut p = params("add_slide", Some("pptx"), &file_path);
        p.elements = Some(
            serde_json::from_str(
                r#"[{"type":"chart","chart_type":"bar","title":"added","categories":["Q1","Q2"],
                    "series":[{"name":"s","values":[1.0,2.0]}]}]"#,
            )
            .expect("elements"),
        );
        let result = crate::mcp::tools::office::edit::handle_edit(p, temp_dir.path())
            .await
            .expect("handle_edit");
        assert!(!result.is_error.unwrap_or(false), "{result:?}");

        let chart = read_zip_entry(&file_path, "ppt/charts/chart1.xml");
        assert!(chart.contains("added"), "{chart}");
        assert!(chart.contains("Sheet1!$B$2:$B$3"), "{chart}");
        assert!(chart.contains("<c:ptCount val=\"2\"/>"), "{chart}");
        let workbook = read_zip_bytes(&file_path, "ppt/embeddings/Microsoft_Excel_Sheet1.xlsx");
        assert!(
            workbook.as_slice() != ppt_rs::generator::charts::reference_workbook_bytes(),
            "the added slide must carry the real workbook"
        );
        assert_eq!(
            read_workbook_rows(&workbook),
            vec![vec!["", "s"], vec!["Q1", "1"], vec!["Q2", "2"]]
        );
    }

    /// Root node the generator writes for one chart type (M-1 family check).
    fn chart_root(chart_type: ppt_rs::ChartType) -> &'static str {
        use ppt_rs::ChartType;
        match chart_type {
            ChartType::Bar
            | ChartType::BarHorizontal
            | ChartType::BarStacked
            | ChartType::BarStacked100 => "barChart",
            ChartType::Line | ChartType::LineMarkers | ChartType::LineStacked => "lineChart",
            ChartType::Area | ChartType::AreaStacked | ChartType::AreaStacked100 => "areaChart",
            ChartType::Radar | ChartType::RadarFilled => "radarChart",
            ChartType::StockHLC | ChartType::StockOHLC => "stockChart",
            ChartType::Combo => "barChart",
            ChartType::Pie => "pieChart",
            ChartType::Doughnut => "doughnutChart",
            ChartType::Scatter | ChartType::ScatterLines | ChartType::ScatterSmooth => {
                "scatterChart"
            }
            ChartType::Bubble => "bubbleChart",
        }
    }

    /// `c:ptCount` values of every `c:numCache` of a chart part, in document
    /// order (missing `c:ptCount` fails here — X-9).
    fn num_cache_pt_counts(xml: &str) -> Vec<usize> {
        let root = ppt_rs::oxml::xmlchemy::XmlParser::parse_str(xml).expect("parse chart XML");
        root.find_all_descendants("numCache")
            .into_iter()
            .map(|cache| {
                cache
                    .find("ptCount")
                    .and_then(|pt_count| pt_count.attr("val"))
                    .and_then(|value| value.parse::<usize>().ok())
                    .expect("every c:numCache needs a c:ptCount (X-9)")
            })
            .collect()
    }

    /// `c:pt@idx` values of every `c:numCache` of a chart part, in document
    /// order (X-9: the category family used to write `idx="0"` for every point).
    fn num_cache_point_indices(xml: &str) -> Vec<String> {
        let root = ppt_rs::oxml::xmlchemy::XmlParser::parse_str(xml).expect("parse chart XML");
        root.find_all_descendants("numCache")
            .into_iter()
            .flat_map(|cache| cache.find_all("pt"))
            .map(|point| point.attr("idx").unwrap_or_default().to_string())
            .collect()
    }

    fn read_zip_bytes(path: &Path, entry: &str) -> Vec<u8> {
        let data = std::fs::read(path).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
        let mut file = archive.by_name(entry).unwrap();
        let mut out = Vec::new();
        std::io::Read::read_to_end(&mut file, &mut out).unwrap();
        out
    }

    /// Sheet `Sheet1` of a workbook as cell strings per row.
    fn read_workbook_rows(bytes: &[u8]) -> Vec<Vec<String>> {
        use calamine::{open_workbook_auto_from_rs, Data, Reader};
        let mut workbook = open_workbook_auto_from_rs(std::io::Cursor::new(bytes.to_vec()))
            .expect("open workbook");
        assert_eq!(workbook.sheet_names(), ["Sheet1"]);
        let range = workbook.worksheet_range("Sheet1").expect("Sheet1 range");
        range
            .rows()
            .map(|row| {
                row.iter()
                    .map(|cell| match cell {
                        Data::Empty => String::new(),
                        Data::String(value) => value.clone(),
                        Data::Float(value) => {
                            if value.fract() == 0.0 {
                                format!("{}", *value as i64)
                            } else {
                                value.to_string()
                            }
                        }
                        Data::Int(value) => value.to_string(),
                        other => format!("{other:?}"),
                    })
                    .collect()
            })
            .collect()
    }

    #[tokio::test]
    async fn test_office_create_pptx_chart_part_numbering_invariant() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("chart-numbering.pptx");
        let mut p = params("create", Some("pptx"), &file_path);
        p.slides = Some(vec![
            element_slide(
                "First",
                r#"[{"type":"chart","chart_type":"bar","title":"bar-one","categories":["A","B"],
                     "series":[{"name":"s-bar","values":[1.0,2.0]}]}]"#,
                None,
            ),
            element_slide(
                "Second",
                r#"[{"type":"chart","chart_type":"pie","title":"pie-two","categories":["A","B"],
                     "series":[{"name":"s-pie","values":[3.0,4.0]}]},
                    {"type":"chart","chart_type":"scatter","title":"scatter-three","categories":["A","B"],
                     "series":[{"name":"s-scatter","values":[5.0,6.0]}]}]"#,
                None,
            ),
        ]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let entries = zip_entries(&file_path);
        let chart_count = entries
            .iter()
            .filter(|entry| entry.starts_with("ppt/charts/chart") && entry.ends_with(".xml"))
            .count();
        assert_eq!(chart_count, 3, "chart part count: {entries:?}");
        for (k, (root, title)) in [
            (1, ("barChart", "bar-one")),
            (2, ("pieChart", "pie-two")),
            (3, ("scatterChart", "scatter-three")),
        ] {
            let xml = read_zip_entry(&file_path, &format!("ppt/charts/chart{k}.xml"));
            assert!(xml.contains(root), "chart{k} is not {root}: {xml}");
            assert!(xml.contains(title), "chart{k} is not '{title}': {xml}");
        }
    }

    #[tokio::test]
    async fn test_office_create_pptx_elements_gradient_background_and_control() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("gradient.pptx");
        let mut p = params("create", Some("pptx"), &file_path);
        p.slides = Some(vec![
            element_slide(
                "Gradient",
                r#"[{"type":"background","kind":"gradient","colors":["FF0000","0000FF"],
                     "direction":"to_bottom_right"},
                    {"type":"text_box","text":"on gradient","font":{"size":12}}]"#,
                None,
            ),
            SlideInput {
                title: Some("Plain".to_string()),
                content: None,
                layout: None,
                elements: None,
                notes: None,
            },
        ]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let slide1 = read_zip_entry(&file_path, "ppt/slides/slide1.xml");
        assert!(!slide1.contains("bgRef"), "{slide1}");
        assert!(slide1.contains("<a:gradFill>"), "{slide1}");
        assert!(slide1.contains("<a:gs pos=\"0\">"), "{slide1}");
        assert!(slide1.contains("<a:gs pos=\"100000\">"), "{slide1}");
        assert!(slide1.contains("ang=\"2700000\""), "{slide1}");

        let slide2 = read_zip_entry(&file_path, "ppt/slides/slide2.xml");
        assert!(slide2.contains("<p:bgRef"), "{slide2}");
    }

    #[tokio::test]
    async fn test_office_create_pptx_elements_coexist_with_title_and_content() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("coexist.pptx");
        let mut p = params("create", Some("pptx"), &file_path);
        p.slides = Some(vec![SlideInput {
            title: Some("Coexist".to_string()),
            content: Some(vec!["bullet text".to_string()]),
            layout: None,
            elements: Some(
                serde_json::from_str(
                    r#"[{"type":"text_box","text":"overlay text","font":{"size":14,"italic":true}}]"#,
                )
                .expect("elements JSON"),
            ),
            notes: None,
        }]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(
            v["message"]
                .as_str()
                .unwrap_or_default()
                .contains("elements follow title/content on slide(s) 1"),
            "{v}"
        );

        let xml = read_zip_entry(&file_path, "ppt/slides/slide1.xml");
        assert!(xml.contains("<a:t>bullet text</a:t>"), "{xml}");
        assert!(xml.contains("<a:t>overlay text</a:t>"), "{xml}");
        assert!(xml.contains("i=\"1\""), "{xml}");
    }

    #[tokio::test]
    async fn test_office_create_pptx_empty_elements_and_notes_are_not_provided() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("empty-elements.pptx");
        let mut p = params("create", Some("pptx"), &file_path);
        // An empty `elements` array and an empty `notes` string count as
        // "not provided" (P3-A convention): the deck is the plain legacy one.
        p.slides = Some(vec![slide_with(
            "Legacy",
            Some(&["bullet"]),
            None,
            Some("[]"),
            Some("   "),
        )]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(
            !v["message"]
                .as_str()
                .unwrap_or_default()
                .contains("element(s) applied"),
            "{v}"
        );
        let xml = read_zip_entry(&file_path, "ppt/slides/slide1.xml");
        assert!(xml.contains("<p:bgRef"), "{xml}");
        let entries = zip_entries(&file_path);
        assert!(
            !entries
                .iter()
                .any(|entry| entry.starts_with("ppt/notesSlides/")),
            "{entries:?}"
        );
    }

    #[tokio::test]
    async fn test_office_create_pptx_elements_validation_errors() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        for (elements, layout, expected) in [
            (
                r#"[{"type":"shape","shape_type":"blob"}]"#,
                None,
                "invalid shape_type",
            ),
            (
                r#"[{"type":"table","rows":[["a"]]}]"#,
                Some("blank"),
                "titleAndContent",
            ),
            (
                r#"[{"type":"chart","chart_type":"mosaic","categories":["a"],
                     "series":[{"name":"s","values":[1.0]}]}]"#,
                None,
                "invalid chart_type",
            ),
            (
                r#"[{"type":"chart","chart_type":"bar","legend":"middle","categories":["a"],
                     "series":[{"name":"s","values":[1.0]}]}]"#,
                None,
                "invalid chart legend 'middle'",
            ),
            (
                r#"[{"type":"chart","chart_type":"pie","categories":["a"],
                     "series":[{"name":"s","values":[1.0]},{"name":"t","values":[2.0]}]}]"#,
                None,
                "supports a single data series",
            ),
            (
                r#"[{"type":"background","kind":"solid","color":"FFFFFF"},
                    {"type":"background","kind":"solid","color":"000000"}]"#,
                None,
                "at most one background",
            ),
            (
                r#"[{"type":"image","path":"../outside.png"}]"#,
                None,
                "outside working directory",
            ),
        ] {
            let file_path = temp_dir.path().join("errors.pptx");
            let mut p = params("create", Some("pptx"), &file_path);
            p.slides = Some(vec![slide_with(
                "Broken",
                None,
                layout,
                Some(elements),
                None,
            )]);
            let v = run_create(p, temp_dir.path()).await;
            assert_eq!(v["success"], false, "expected failure for {elements}: {v}");
            let error = v["error"].as_str().unwrap_or_default();
            assert!(
                error.contains(expected),
                "expected '{expected}' in: {error}"
            );
            assert!(error.contains("slide 0 element "), "{error}");
            assert!(!file_path.exists(), "no file must be left behind");
        }
    }

    #[tokio::test]
    async fn test_office_create_pptx_elements_readback() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("readback.pptx");
        let elements = r#"[
            {"type":"text_box","text":"Readback","font":{"size":18,"bold":true}},
            {"type":"table","rows":[["A","B","C"],["1","2","3"]],"header":true},
            {"type":"background","kind":"solid","color":"FFFFFF"}
        ]"#;
        let mut p = params("create", Some("pptx"), &file_path);
        p.slides = Some(vec![element_slide(
            "Deck title",
            elements,
            Some("Notes body"),
        )]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let reader =
            ppt_rs::oxml::PresentationReader::open(&file_path.to_string_lossy()).expect("reader");
        assert_eq!(reader.slide_count(), 1);
        let slide = reader.get_slide(0).expect("slide 0");
        assert_eq!(slide.title.as_deref(), Some("Deck title"));
        assert_eq!(slide.tables.len(), 1, "the table must be readable");
        assert_eq!(slide.tables[0].row_count(), 2);
        assert_eq!(slide.tables[0].col_count(), 3);
        assert!(
            slide
                .shapes
                .iter()
                .any(|shape| shape.text().contains("Readback")),
            "{:?}",
            slide
                .shapes
                .iter()
                .map(|shape| shape.text())
                .collect::<Vec<_>>()
        );
    }

    // ========================================================================
    // fullfix RUN-2B regression tests (P2-2 / P3-4)
    // ========================================================================

    /// P2-2: a rejected creation must leave no residue. The duplicate sheet
    /// name used to be reported by `Workbook::save`, i.e. after the target file
    /// had been created — leaving a zero-byte `.xlsx` that locked the path for
    /// every later `create` and broke `read` with "Could not find EOCD".
    #[tokio::test]
    async fn p2_2_duplicate_sheet_name_leaves_no_residue_and_keeps_the_path_reusable() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("dupsheet.xlsx");

        let mut p = params("create", Some("xlsx"), &file_path);
        p.sheets = Some(vec![
            SheetInput {
                name: "Same".to_string(),
                rows: vec![vec!["a".to_string()]],
            },
            SheetInput {
                name: "same".to_string(),
                rows: vec![vec!["b".to_string()]],
            },
        ]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("has already been used"),
            "{v}"
        );
        assert!(
            !file_path.exists(),
            "a rejected creation must not leave a file behind"
        );

        // The path stays reusable with a legal payload.
        let mut p = params("create", Some("xlsx"), &file_path);
        p.sheets = Some(vec![SheetInput {
            name: "Same".to_string(),
            rows: vec![vec!["a".to_string()]],
        }]);
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(file_path.metadata().unwrap().len() > 0, "a real workbook");
        assert!(read_zip_entry(&file_path, "[Content_Types].xml").contains("sheet"));

        // The other Excel sheet-name rules are pre-validated too.
        for (name, expected) in [
            ("", "must not be blank"),
            ("a/b", "invalid character"),
            ("'quoted'", "apostrophe"),
            ("0123456789012345678901234567890123456789", "31-character limit"),
        ] {
            let path = temp_dir.path().join("bad.xlsx");
            let mut p = params("create", Some("xlsx"), &path);
            p.sheets = Some(vec![SheetInput {
                name: name.to_string(),
                rows: vec![vec!["x".to_string()]],
            }]);
            let v = run_create(p, temp_dir.path()).await;
            assert_eq!(v["success"], false, "sheet name {name:?}: {v}");
            assert!(
                v["error"].as_str().unwrap_or_default().contains(expected),
                "sheet name {name:?}: {v}"
            );
            assert!(!path.exists(), "sheet name {name:?} left a file behind");
        }
    }

    /// P3-4: `sheets` and `csv` together used to let `csv` win silently (the
    /// sheets disappeared from the output). The ambiguous call fails now.
    #[tokio::test]
    async fn p3_4_xlsx_create_rejects_sheets_and_csv_together() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("both.xlsx");

        let mut p = params("create", Some("xlsx"), &file_path);
        p.sheets = Some(vec![SheetInput {
            name: "FromSheets".to_string(),
            rows: vec![vec!["from-sheets".to_string()]],
        }]);
        p.csv = Some("from-csv".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("mutually exclusive"),
            "{v}"
        );
        assert!(!file_path.exists(), "no file may be written for a rejected call");

        // Each form on its own still works.
        let mut p = params("create", Some("xlsx"), &file_path);
        p.csv = Some("from-csv".to_string());
        let v = run_create(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
    }
}

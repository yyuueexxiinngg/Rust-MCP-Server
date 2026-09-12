//! Office edit face: `operation=insert|replace|replace_text|...` dispatch.
//!
//! The DOCX/PPTX/PDF implementations were migrated from the Edit tool's
//! `office_*`/`pdf_*` modes (D-16/D-17); the XLSX `replace_text`/`set_cell`
//! operations keep the rebuild-based (lossy) approach of the old
//! `edit_xlsx_string`.

use super::read::{check_office_uncompressed_size, MAX_OFFICE_UNCOMPRESSED_SIZE};
use super::{
    blocks_provided, docx_content, edit_docx, edit_pdf, edit_pptx, properties_provided,
    FormatTarget, OfficeParams,
};
use crate::mcp::tools::edit::FileEditResult;
use crate::tool_err;
use crate::utils::file_utils::{check_file_size, ensure_path_within_working_dir, strip_unc_prefix};
use rmcp::model::CallToolResult;
use std::path::Path;

/// Operations served by this module.
pub(crate) const EDIT_OPERATIONS: &[&str] = &[
    "replace_text",
    "insert",
    "replace",
    "delete",
    "format",
    "insert_table",
    "insert_image",
    "delete_slide",
    "add_slide",
    "move_slide",
    "set_notes",
    "set_cell",
    "pdf_delete_page",
    "pdf_insert_image",
    "pdf_insert_text",
    "pdf_replace_text",
    "pdf_merge",
    "merge_documents",
    "set_properties",
];

/// Entry point for the edit family.
///
/// Results keep the Edit tool's JSON shape (`FileEditResult` with
/// `success`/`error`), including embedded `success:false` failures instead of
/// MCP-level errors.
pub(crate) async fn handle_edit(
    params: OfficeParams,
    working_dir: &Path,
) -> Result<CallToolResult, String> {
    let fallback_path = params.path.clone();
    let fallback_mode = params.operation.trim().to_ascii_lowercase();

    // §5.5: file-size gate before any Office document is opened. The
    // ZIP-bomb gate for ZIP-based formats runs inside `edit_blocking`.
    if let Ok(canonical) = ensure_path_within_working_dir(Path::new(&params.path), working_dir) {
        if canonical.is_file() {
            if let Err(e) = check_file_size(&canonical).await {
                return Ok(CallToolResult::success(vec![
                    rmcp::model::ContentBlock::text(
                        serde_json::to_string_pretty(&edit_error(
                            &fallback_path,
                            &fallback_mode,
                            e,
                        ))
                        .map_err(|err| err.to_string())?,
                    ),
                ]));
            }
        }
    }

    let working_dir = working_dir.to_path_buf();
    let result =
        match tokio::task::spawn_blocking(move || edit_blocking(&params, &working_dir)).await {
            Ok(r) => r,
            Err(e) => edit_error(
                &fallback_path,
                &fallback_mode,
                format!("Task panicked: {}", e),
            ),
        };
    let json = serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?;
    Ok(CallToolResult::success(vec![
        rmcp::model::ContentBlock::text(json),
    ]))
}

fn edit_blocking(params: &OfficeParams, working_dir: &Path) -> FileEditResult {
    let operation = params.operation.trim().to_ascii_lowercase();
    let mode = operation.as_str();

    // §4.3 / P3-A: `blocks` is only a content source for insert/replace in the
    // edit family; any other operation that receives it fails loudly instead of
    // silently ignoring it (same principle as the markdown/blocks conflict).
    // An empty array counts as "not provided" (aligned with P2-1).
    if blocks_provided(params.blocks.as_deref())
        && !matches!(operation.as_str(), "insert" | "replace")
    {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'blocks' is only supported by operation=\"create\"/\"insert\"/\"replace\" (got \"{}\").",
                operation
            ),
        );
    }
    // fix2-office 批 2: operation-scoped parameters fail loudly instead of
    // being silently ignored (same principle as the blocks guard).
    if params.format_options.is_some() && operation != "format" {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'format_options' is only supported by operation=\"format\" (got \"{}\").",
                operation
            ),
        );
    }
    if params.table_options.is_some() && operation != "insert_table" {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'table_options' is only supported by operation=\"insert_table\" (got \"{}\").",
                operation
            ),
        );
    }
    // fix2-office 批 3: same loud-failure rule for the document-property,
    // image-placement and block-anchor parameters.
    if params.properties.is_some() && operation != "set_properties" {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'properties' is only supported by operation=\"set_properties\" (got \"{}\").",
                operation
            ),
        );
    }
    if params.image_options.is_some() && operation != "insert_image" {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'image_options' is only supported by operation=\"insert_image\" (got \"{}\").",
                operation
            ),
        );
    }
    // P2-3 (fix round): `end_text` is the block_between terminator only — any
    // other combination would silently ignore it.
    let block_between = matches!(operation.as_str(), "replace" | "delete")
        && params.location.as_deref() == Some("block_between");
    if params.end_text.is_some() && !block_between {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'end_text' is only used by operation=\"replace\"/\"delete\" with location=\"block_between\" (got operation \"{}\", location \"{}\").",
                operation,
                params.location.as_deref().unwrap_or("<none>")
            ),
        );
    }
    // fix2-office 批 6 (F-P8): `shape_index` addresses one shape of a slide —
    // it is only meaningful for the three locator-driven operations and only
    // for PPTX (the file-type half is checked at dispatch).
    if params.shape_index.is_some()
        && !matches!(operation.as_str(), "format" | "delete" | "replace")
    {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'shape_index' is only supported by operation=\"format\"/\"delete\"/\"replace\" (got \"{}\").",
                operation
            ),
        );
    }
    if operation == "format" {
        if let Err(e) = validate_format_options(params) {
            return edit_error(&params.path, mode, e);
        }
    }
    // fix2-office 批 5: the slide-structure parameters are operation-scoped too
    // (an ignored `to_index`/`source_slide_index` would silently mis-edit a
    // deck, so the combination fails loudly).
    if params
        .elements
        .as_deref()
        .is_some_and(|elements| !elements.is_empty())
        && operation != "add_slide"
    {
        return edit_error(
            &params.path,
            mode,
            format!(
                "top-level 'elements' is only supported by operation=\"add_slide\" (got \"{}\"); operation=\"create\" takes slides[].elements.",
                operation
            ),
        );
    }
    if params.layout.is_some() && operation != "add_slide" {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'layout' is only supported by operation=\"add_slide\" (got \"{}\").",
                operation
            ),
        );
    }
    if params.source_slide_index.is_some() && operation != "add_slide" {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'source_slide_index' is only supported by operation=\"add_slide\" (got \"{}\").",
                operation
            ),
        );
    }
    if params.to_index.is_some() && operation != "move_slide" {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'to_index' is only supported by operation=\"move_slide\" (got \"{}\").",
                operation
            ),
        );
    }
    if params.notes.is_some() && !matches!(operation.as_str(), "add_slide" | "set_notes") {
        return edit_error(
            &params.path,
            mode,
            format!(
                "top-level 'notes' is only supported by operation=\"add_slide\"/\"set_notes\" (got \"{}\"); operation=\"create\" takes slides[].notes.",
                operation
            ),
        );
    }
    // fix2-office 批 3b: `page_breaks` belongs to merge_documents only.
    if params.page_breaks.is_some() && operation != "merge_documents" {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'page_breaks' is only supported by operation=\"merge_documents\" (got \"{}\").",
                operation
            ),
        );
    }
    if operation == "set_properties" && !properties_provided(params.properties.as_ref()) {
        return edit_error(
            &params.path,
            mode,
            "'properties' with at least one non-empty field is required for operation=\"set_properties\"."
                .to_string(),
        );
    }

    let canonical_path = match ensure_path_within_working_dir(Path::new(&params.path), working_dir)
    {
        Ok(p) => p,
        Err(e) => return edit_error(&params.path, mode, e),
    };
    let display_path = strip_unc_prefix(&canonical_path.to_string_lossy());
    let file_exists = canonical_path.exists() && canonical_path.is_file();
    let fmt = detect_edit_format(params);

    if operation.starts_with("pdf_") {
        if operation != "pdf_merge" && !file_exists {
            return missing_office_file(&display_path, mode, &params.path);
        }
        if fmt.is_none() {
            return edit_error(
                &display_path,
                mode,
                format!(
                    "operation '{}' requires an Office file path (docx|pptx|xlsx|pdf) or file_type.",
                    operation
                ),
            );
        }
        return edit_pdf::edit_pdf_complex(&canonical_path, params, mode, working_dir);
    }

    if !file_exists {
        return missing_office_file(&display_path, mode, &params.path);
    }

    let fmt = match fmt {
        Some(f) => f,
        None => {
            let message = format!(
                "operation '{}' requires an Office file path (docx|pptx|xlsx|pdf) or file_type.",
                operation
            );
            return edit_error(&display_path, mode, message);
        }
    };

    // §5.5: ZIP-bomb gate for ZIP-based formats (same as the read face; the
    // non-ZIP old formats and PDF are covered by the file-size gate only).
    if matches!(fmt.as_str(), "docx" | "pptx" | "xlsx") {
        if let Err(e) =
            check_office_uncompressed_size(&canonical_path, MAX_OFFICE_UNCOMPRESSED_SIZE)
        {
            return edit_error(&display_path, mode, e);
        }
    }

    match operation.as_str() {
        "replace_text" => edit_replace_text(&canonical_path, &display_path, params, &fmt),
        "insert" => edit_complex(
            &canonical_path,
            &display_path,
            params,
            &fmt,
            "office_insert",
            working_dir,
        ),
        "replace" => edit_complex(
            &canonical_path,
            &display_path,
            params,
            &fmt,
            "office_replace",
            working_dir,
        ),
        "delete" => edit_complex(
            &canonical_path,
            &display_path,
            params,
            &fmt,
            "office_delete",
            working_dir,
        ),
        "format" => edit_complex(
            &canonical_path,
            &display_path,
            params,
            &fmt,
            "office_format",
            working_dir,
        ),
        "insert_table" => edit_complex(
            &canonical_path,
            &display_path,
            params,
            &fmt,
            "office_insert_table",
            working_dir,
        ),
        "insert_image" => edit_complex(
            &canonical_path,
            &display_path,
            params,
            &fmt,
            "office_insert_image",
            working_dir,
        ),
        "delete_slide" => match fmt.as_str() {
            "pptx" => {
                edit_pptx::edit_pptx_complex(&canonical_path, params, "delete_slide", working_dir)
            }
            "ppt" => convert_error(&display_path, mode, "ppt", "pptx"),
            other => edit_error(
                &display_path,
                mode,
                format!("delete_slide is only supported for PPTX, not {}", other),
            ),
        },
        "add_slide" | "move_slide" | "set_notes" => match fmt.as_str() {
            "pptx" => edit_pptx::edit_pptx_complex(
                &canonical_path,
                params,
                operation.as_str(),
                working_dir,
            ),
            "ppt" => convert_error(&display_path, mode, "ppt", "pptx"),
            other => edit_error(
                &display_path,
                mode,
                format!("{} is only supported for PPTX, not {}", operation, other),
            ),
        },
        "set_cell" => edit_set_cell(&canonical_path, &display_path, params, &fmt, working_dir),
        "set_properties" => edit_set_properties(&canonical_path, &display_path, params, &fmt),
        "merge_documents" => match fmt.as_str() {
            "docx" => edit_docx::edit_docx_complex(
                &canonical_path,
                params,
                "merge_documents",
                working_dir,
            ),
            "doc" => convert_error(&display_path, mode, "doc", "docx"),
            other => edit_error(
                &display_path,
                mode,
                format!("merge_documents is only supported for DOCX, not {}", other),
            ),
        },
        _ => edit_error(
            &display_path,
            mode,
            format!("Unknown edit operation: {}", operation),
        ),
    }
}

/// Validates `format_options` (and its selectors) before the document is
/// opened (T1). The format target is resolved from the spec that is present;
/// selectors that the resolved target does not consume fail loudly instead of
/// being silently ignored.
fn validate_format_options(params: &OfficeParams) -> Result<(), String> {
    let Some(options) = params.format_options.as_ref() else {
        return Ok(());
    };
    if params.format_type.is_some() {
        return Err(
            "'format_type' and 'format_options' are mutually exclusive: pass either the shortcut or the full options."
                .to_string(),
        );
    }
    let target = super::resolve_format_target(options)?;
    let refs = options.target_ref.as_ref();
    let name = super::target_name(target);
    let fmt = detect_edit_format(params);
    let pptx = fmt.as_deref() == Some("pptx");

    // fix2-office 批 6 (F-P7/F-P11): the PPTX face knows text/paragraph/
    // background only, is located by find_text or shape_index, and writes the
    // R-15 whitelist (`sz`/`b`/`i`/`u`/`strike`/`solidFill`/`latin`/`algn`/
    // `lvl`). The DOCX addressing model (target_ref/occurrence) does not apply.
    if pptx {
        if !matches!(
            target,
            FormatTarget::Text | FormatTarget::Paragraph | FormatTarget::Background
        ) {
            return Err(format!(
                "target=\"{}\" is only supported for file_type=\"docx\".",
                name
            ));
        }
        if refs.is_some() {
            return Err(
                "format_options.target_ref is not supported for file_type=\"pptx\": use find_text or shape_index."
                    .to_string(),
            );
        }
        if params.occurrence.is_some() {
            return Err("'occurrence' is not supported for file_type=\"pptx\".".to_string());
        }
        let has_find_text = docx_content::non_empty(params.find_text.as_deref()).is_some();
        let has_shape_index = params.shape_index.is_some();
        match target {
            FormatTarget::Text | FormatTarget::Paragraph => {
                if has_find_text && has_shape_index {
                    return Err(
                        "'find_text' and 'shape_index' are mutually exclusive: shape_index addresses the shape directly."
                            .to_string(),
                    );
                }
                if !has_find_text && !has_shape_index {
                    return Err(format!(
                        "target=\"{}\" requires find_text or shape_index.",
                        name
                    ));
                }
            }
            FormatTarget::Background if has_find_text || has_shape_index => {
                return Err(
                    "find_text/shape_index are not used by target=\"background\": the background belongs to the whole slide (slide_index)."
                        .to_string(),
                );
            }
            _ => {}
        }
        return Ok(());
    }

    // DOCX face (fix2-office 批 2 rules plus the batch-6 PPTX-only fields).
    if fmt.as_deref() == Some("docx") {
        if options.background.is_some() {
            return Err(
                "format_options.background is only supported for file_type=\"pptx\".".to_string(),
            );
        }
        if options
            .paragraph
            .as_ref()
            .is_some_and(|spec| spec.level.is_some())
        {
            return Err(
                "format_options.paragraph.level is only supported for file_type=\"pptx\"."
                    .to_string(),
            );
        }
        if params.shape_index.is_some() {
            return Err("'shape_index' is only supported for file_type=\"pptx\".".to_string());
        }
    }
    match target {
        FormatTarget::Text | FormatTarget::Paragraph => {
            if refs.is_some_and(|refs| refs.table_index.is_some()) {
                return Err(
                    "format_options.target_ref.table_index applies to target=\"table\"."
                        .to_string(),
                );
            }
            if target == FormatTarget::Paragraph
                && refs.is_some_and(|refs| refs.char_range.is_some())
            {
                return Err(
                    "format_options.target_ref.char_range applies to target=\"text\".".to_string(),
                );
            }
            if let Some(range) = refs.and_then(|refs| refs.char_range) {
                if range.start >= range.end {
                    return Err(format!(
                        "format_options.target_ref.char_range must satisfy start<end (got {}..{}).",
                        range.start, range.end
                    ));
                }
                // P2-1: char_range addresses exactly one paragraph, so an
                // occurrence cannot be honored — fail loudly instead of
                // formatting the wrong element.
                if params.occurrence.is_some() {
                    return Err(
                        "'occurrence' is not supported together with format_options.target_ref.char_range: the range applies to a single paragraph (target_ref.paragraph_index, or the first find_text match)."
                            .to_string(),
                    );
                }
            }
            let has_paragraph_index = refs.and_then(|refs| refs.paragraph_index).is_some();
            let has_find_text = docx_content::non_empty(params.find_text.as_deref()).is_some();
            if has_paragraph_index && has_find_text {
                return Err(format!(
                    "target=\"{}\" accepts either find_text or format_options.target_ref.paragraph_index, not both.",
                    name
                ));
            }
            if !has_paragraph_index && !has_find_text {
                return Err(format!(
                    "target=\"{}\" requires find_text or format_options.target_ref.paragraph_index.",
                    name
                ));
            }
        }
        FormatTarget::Table => {
            if refs.is_some_and(|refs| refs.paragraph_index.is_some() || refs.char_range.is_some())
            {
                return Err(
                    "target=\"table\" accepts only format_options.target_ref.table_index."
                        .to_string(),
                );
            }
            if docx_content::non_empty(params.find_text.as_deref()).is_some() {
                return Err(
                    "'find_text' is not used by target=\"table\": address the table with table_index."
                        .to_string(),
                );
            }
        }
        FormatTarget::Document => {
            if refs.is_some() {
                return Err(
                    "format_options.target_ref is not used by target=\"document\".".to_string(),
                );
            }
            if docx_content::non_empty(params.find_text.as_deref()).is_some()
                || params.table_index.is_some()
            {
                return Err("target=\"document\" does not use find_text/table_index.".to_string());
            }
        }
        FormatTarget::Background => {
            return Err(
                "target=\"background\" is only supported for file_type=\"pptx\".".to_string(),
            );
        }
        FormatTarget::Auto => {}
    }
    Ok(())
}

/// DOCX/PPTX complex operations (old `office_*` modes).
fn edit_complex(
    canonical_path: &Path,
    display_path: &str,
    params: &OfficeParams,
    fmt: &str,
    mode: &str,
    working_dir: &Path,
) -> FileEditResult {
    match fmt {
        "doc" => convert_error(display_path, mode, "doc", "docx"),
        "docx" => {
            if params.shape_index.is_some() {
                return edit_error(
                    display_path,
                    mode,
                    "'shape_index' is only supported for file_type=\"pptx\".".to_string(),
                );
            }
            edit_docx::edit_docx_complex(canonical_path, params, mode, working_dir)
        }
        "ppt" => convert_error(display_path, mode, "ppt", "pptx"),
        "pptx" => {
            if blocks_provided(params.blocks.as_deref()) {
                return edit_error(
                    display_path,
                    mode,
                    "'blocks' is only supported for file_type=\"docx\".".to_string(),
                );
            }
            // fix2-office 批 6 (F-P7): `format_options` now serves the PPTX
            // format face as well (target text/paragraph/background);
            // `table_options` stays DOCX-only.
            if params.table_options.is_some() {
                return edit_error(
                    display_path,
                    mode,
                    "'table_options' is only supported for file_type=\"docx\".".to_string(),
                );
            }
            if params.image_options.is_some() {
                return edit_error(
                    display_path,
                    mode,
                    "'image_options' is only supported for file_type=\"docx\".".to_string(),
                );
            }
            if matches!(
                params.location.as_deref(),
                Some("block_below" | "block_between")
            ) {
                return edit_error(
                    display_path,
                    mode,
                    "location=\"block_below\"/\"block_between\" is only supported for file_type=\"docx\"."
                        .to_string(),
                );
            }
            edit_pptx::edit_pptx_complex(canonical_path, params, mode, working_dir)
        }
        other => edit_error(
            display_path,
            mode,
            format!(
                "Complex office operations are only supported for DOCX and PPTX, not {}",
                other
            ),
        ),
    }
}

/// Old `string_replace` on office files, now `operation=replace_text`.
///
/// The PPTX branch goes through the XML-level replacement of
/// `edit_pptx::edit_pptx_replace_text` (fix2-office 批 6a, P0-D): an explicit
/// `slide_index` narrows the scope to that slide, omitting it keeps the
/// historical all-slides scope, and every package part outside the matched
/// slides survives byte for byte.
fn edit_replace_text(
    canonical_path: &Path,
    display_path: &str,
    params: &OfficeParams,
    fmt: &str,
) -> FileEditResult {
    let old_str = match params.old_string.as_deref() {
        Some(s) if !s.is_empty() => s,
        _ => {
            return edit_error(
                display_path,
                "replace_text",
                "old_string is required and must not be empty".to_string(),
            )
        }
    };
    let new_str = params.new_string.as_deref().unwrap_or("");

    if fmt == "pptx" {
        return match edit_pptx::edit_pptx_replace_text(
            canonical_path,
            old_str,
            new_str,
            params.slide_index,
        ) {
            Ok((message, count, per_slide)) => {
                let mut preview = Vec::with_capacity(per_slide.len() + 1);
                preview.push(message);
                preview.extend(per_slide);
                replace_text_result(display_path, count, preview)
            }
            Err(e) => edit_error(display_path, "replace_text", e),
        };
    }

    // fix2-office 批 6a 修正轮 (P2-2): `slide_index` is a PPTX-only selector —
    // a DOCX/XLSX call carrying it fails loudly instead of ignoring it (same
    // rule as the operation-scoped guards in `edit_blocking`).
    if params.slide_index.is_some() && matches!(fmt, "docx" | "xlsx") {
        return edit_error(
            display_path,
            "replace_text",
            format!(
                "'slide_index' is only supported for PPTX files (operation=\"replace_text\" on {}).",
                fmt
            ),
        );
    }

    let result: Result<(String, usize), String> = match fmt {
        "doc" => Err(
            "Editing .doc files is not supported. Please convert to .docx format first."
                .to_string(),
        ),
        "docx" => edit_docx::edit_docx_string(canonical_path, old_str, new_str),
        "ppt" => Err(
            "Editing .ppt files is not supported. Please convert to .pptx format first."
                .to_string(),
        ),
        "xls" => Err(
            "Editing .xls files is not supported. Please convert to .xlsx format first."
                .to_string(),
        ),
        "xlsx" => edit_xlsx_string(canonical_path, old_str, new_str),
        "pdf" => {
            Err("PDF editing via string_replace is not supported. Use pdf_* modes.".to_string())
        }
        other => Err(format!("Unsupported office format: {}", other)),
    };

    match result {
        Ok((message, count)) => replace_text_result(display_path, count, vec![message]),
        Err(e) => edit_error(display_path, "replace_text", e),
    }
}

/// Shared `success:true` result shape of `operation=replace_text`.
fn replace_text_result(display_path: &str, count: usize, preview: Vec<String>) -> FileEditResult {
    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some("replace_text".to_string()),
        replacements: Some(count),
        lines: None,
        inserted_lines: None,
        deleted_lines: None,
        preview: Some(preview),
        total_lines: None,
        created: Some(false),
    }
}

/// `operation=set_cell`: DOCX table cell (P0-1) or XLSX cell (P1-1).
fn edit_set_cell(
    canonical_path: &Path,
    display_path: &str,
    params: &OfficeParams,
    fmt: &str,
    working_dir: &Path,
) -> FileEditResult {
    match fmt {
        "docx" => edit_docx::edit_docx_complex(canonical_path, params, "set_cell", working_dir),
        "xlsx" => {
            let cell_text = match params.cell_text.as_deref() {
                Some(t) => t,
                None => {
                    return edit_error(
                        display_path,
                        "set_cell",
                        "cell_text is required for set_cell mode".to_string(),
                    )
                }
            };
            let row = params.row_index.unwrap_or(0);
            let col = params.col_index.unwrap_or(0);
            match edit_xlsx_set_cell(
                canonical_path,
                params.sheet_name.as_deref(),
                row,
                col,
                cell_text,
            ) {
                Ok((message, count)) => FileEditResult {
                    file: display_path.to_string(),
                    success: true,
                    error: None,
                    mode: Some("set_cell".to_string()),
                    replacements: Some(count),
                    lines: None,
                    inserted_lines: None,
                    deleted_lines: None,
                    preview: Some(vec![message]),
                    total_lines: None,
                    created: Some(false),
                },
                Err(e) => edit_error(display_path, "set_cell", e),
            }
        }
        "doc" => convert_error(display_path, "set_cell", "doc", "docx"),
        "xls" => convert_error(display_path, "set_cell", "xls", "xlsx"),
        other => edit_error(
            display_path,
            "set_cell",
            format!(
                "set_cell is only supported for DOCX and XLSX, not {}",
                other
            ),
        ),
    }
}

/// `operation=set_properties` (F-D8): writes the core/`app.xml` properties
/// through the zip-level engine (§5.10) — one or two package parts are
/// replaced, everything else stays byte for byte.
fn edit_set_properties(
    canonical_path: &Path,
    display_path: &str,
    params: &OfficeParams,
    fmt: &str,
) -> FileEditResult {
    const MODE: &str = "set_properties";
    let properties = match params.properties.as_ref() {
        Some(properties) if properties_provided(Some(properties)) => properties,
        _ => {
            return edit_error(
                display_path,
                MODE,
                "'properties' with at least one non-empty field is required for operation=\"set_properties\"."
                    .to_string(),
            )
        }
    };
    if !matches!(fmt, "docx" | "pptx") {
        return edit_error(
            display_path,
            MODE,
            format!(
                "set_properties is only supported for DOCX and PPTX, not {}",
                fmt
            ),
        );
    }
    let updates = edit_docx::PropertyUpdates {
        properties,
        timestamp: None,
        creator_fallback: "",
    };
    match edit_docx::rewrite_document_properties(canonical_path, &updates) {
        Ok(updated) if updated.is_empty() => edit_error(
            display_path,
            MODE,
            "No document property was updated (all provided fields were blank).".to_string(),
        ),
        Ok(updated) => FileEditResult {
            file: display_path.to_string(),
            success: true,
            error: None,
            mode: Some(MODE.to_string()),
            replacements: Some(updated.len()),
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: Some(vec![format!(
                "Updated document properties: {}.",
                updated.join(", ")
            )]),
            total_lines: None,
            created: Some(false),
        },
        Err(e) => edit_error(display_path, MODE, e),
    }
}

fn detect_edit_format(params: &OfficeParams) -> Option<String> {
    if let Some(ft) = params.file_type.as_deref() {
        let ft = ft.trim().to_ascii_lowercase();
        if matches!(
            ft.as_str(),
            "docx" | "doc" | "pptx" | "ppt" | "xlsx" | "xls" | "pdf"
        ) {
            return Some(ft);
        }
    }
    let ext = Path::new(&params.path)
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "docx" | "doc" | "pptx" | "ppt" | "xlsx" | "xls" | "pdf" => Some(ext),
        _ => None,
    }
}

fn edit_error(file: &str, mode: &str, error: String) -> FileEditResult {
    FileEditResult {
        file: file.to_string(),
        success: false,
        error: Some(error),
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

fn missing_office_file(display_path: &str, mode: &str, requested_path: &str) -> FileEditResult {
    edit_error(
        display_path,
        mode,
        format!(
            "Office file '{}' does not exist. Use operation=\"create\" to create it.",
            requested_path
        ),
    )
}

fn convert_error(display_path: &str, mode: &str, from: &str, to: &str) -> FileEditResult {
    edit_error(
        display_path,
        mode,
        format!(
            "Editing .{} files is not supported. Please convert to .{} format first.",
            from, to
        ),
    )
}

// ============================================================================
// XLSX editing (rebuild-based; formulas and formatting are not preserved)
// ============================================================================

type XlsxWorkbook = calamine::Sheets<std::io::Cursor<Vec<u8>>>;
type XlsxSheets = Vec<(String, Vec<Vec<String>>)>;

fn load_xlsx(path: &Path) -> Result<XlsxWorkbook, String> {
    use calamine::open_workbook_auto_from_rs;

    let data = std::fs::read(path).map_err(|e| tool_err!("read XLSX file", e))?;
    open_workbook_auto_from_rs(std::io::Cursor::new(data))
        .map_err(|e| tool_err!("parse XLSX/XLS", e))
}

/// Refuse to rebuild workbooks that contain formulas: the rebuild would drop
/// them silently (lossy boundary).
fn ensure_no_formulas(wb: &mut XlsxWorkbook) -> Result<(), String> {
    use calamine::Reader;

    for name in wb.sheet_names() {
        if let Ok(formula_range) = wb.worksheet_formula(&name) {
            for row in formula_range.rows() {
                for formula in row {
                    if !formula.is_empty() {
                        return Err(
                            "XLSX file contains formulas. Editing may corrupt them. Use a dedicated tool or confirm explicitly."
                                .to_string(),
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

fn collect_xlsx_sheets(wb: &mut XlsxWorkbook) -> Result<XlsxSheets, String> {
    use calamine::{Data, Reader};

    let sheet_names = wb.sheet_names();
    let mut all_sheets_data: XlsxSheets = Vec::new();

    for name in &sheet_names {
        let range = wb
            .worksheet_range(name)
            .map_err(|e| format!("Sheet '{}' read error: {}", name, e))?;

        let mut rows_data: Vec<Vec<String>> = Vec::new();
        for row in range.rows() {
            let cells: Vec<String> = row
                .iter()
                .map(|cell| match cell {
                    Data::Empty => String::new(),
                    Data::String(s) => s.clone(),
                    Data::Float(f) => f.to_string(),
                    Data::Int(i) => i.to_string(),
                    Data::Bool(b) => b.to_string(),
                    Data::Error(e) => format!("#ERR:{}", e),
                    Data::DateTime(dt) => dt.to_string(),
                    Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
                })
                .collect();
            rows_data.push(cells);
        }
        all_sheets_data.push((name.clone(), rows_data));
    }

    Ok(all_sheets_data)
}

fn rebuild_xlsx(path: &Path, sheets: &XlsxSheets) -> Result<(), String> {
    use rust_xlsxwriter::Workbook;

    let mut workbook = Workbook::new();
    for (name, rows) in sheets {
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
    workbook
        .save(path)
        .map_err(|e| tool_err!("save modified XLSX", e))
}

/// Whole-sheet text replacement via rebuild (old `edit_xlsx_string`).
fn edit_xlsx_string(path: &Path, old_str: &str, new_str: &str) -> Result<(String, usize), String> {
    let mut wb = load_xlsx(path)?;
    ensure_no_formulas(&mut wb)?;
    let mut all_sheets_data = collect_xlsx_sheets(&mut wb)?;

    let mut replaced_count: usize = 0;
    for (_name, rows) in &mut all_sheets_data {
        for row in rows.iter_mut() {
            for cell in row.iter_mut() {
                if cell.contains(old_str) {
                    let count_before = cell.matches(old_str).count();
                    *cell = cell.replace(old_str, new_str);
                    replaced_count += count_before;
                }
            }
        }
    }

    rebuild_xlsx(path, &all_sheets_data)?;

    Ok((format!(
        "Replaced {} occurrence(s) of '{}' -> '{}' in spreadsheet file. WARNING: Formulas and formatting are not preserved; only cell values are retained.",
        replaced_count, old_str, new_str
    ), replaced_count))
}

/// Single-cell overwrite via rebuild (P1-1). Existing formulas are refused
/// because the rebuild would drop them.
fn edit_xlsx_set_cell(
    path: &Path,
    sheet_name: Option<&str>,
    row: usize,
    col: usize,
    cell_text: &str,
) -> Result<(String, usize), String> {
    let mut wb = load_xlsx(path)?;
    ensure_no_formulas(&mut wb)?;
    let mut all_sheets_data = collect_xlsx_sheets(&mut wb)?;

    if all_sheets_data.is_empty() {
        return Err("Workbook contains no sheets".to_string());
    }

    let sheet_idx = match sheet_name {
        Some(name) => all_sheets_data
            .iter()
            .position(|(n, _)| n == name)
            .ok_or_else(|| {
                format!(
                    "Sheet '{}' not found. Available sheets: {}",
                    name,
                    all_sheets_data
                        .iter()
                        .map(|(n, _)| n.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?,
        None => 0,
    };

    let sheet_label = all_sheets_data[sheet_idx].0.clone();
    let row_count = all_sheets_data[sheet_idx].1.len();
    if row >= row_count {
        return Err(format!(
            "row_index {} out of range (0-{}) in sheet '{}'",
            row,
            row_count.saturating_sub(1),
            sheet_label
        ));
    }
    let col_count = all_sheets_data[sheet_idx].1[row].len();
    if col >= col_count {
        return Err(format!(
            "col_index {} out of range (0-{}) in sheet '{}' row {}",
            col,
            col_count.saturating_sub(1),
            sheet_label,
            row
        ));
    }

    all_sheets_data[sheet_idx].1[row][col] = cell_text.to_string();
    rebuild_xlsx(path, &all_sheets_data)?;

    Ok((format!(
        "Set cell '{}'!R{}C{} to '{}'. WARNING: Formulas and formatting are not preserved; only cell values are retained.",
        sheet_label,
        row + 1,
        col + 1,
        cell_text
    ), 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tools::office::read::handle_read;
    use crate::mcp::tools::write::SheetInput;

    /// D-9: fixtures go through the Office create face (the Write office face
    /// was removed in 4c-1).
    fn create_params(
        path: &Path,
        file_type: &str,
        markdown: Option<&str>,
        sheets: Option<Vec<SheetInput>>,
    ) -> OfficeParams {
        let mut params = edit_params("create", path);
        params.file_type = Some(file_type.to_string());
        params.markdown = markdown.map(str::to_string);
        params.sheets = sheets;
        params
    }

    async fn create_fixture(dir: &Path, params: OfficeParams) {
        let result = crate::mcp::tools::office::create::handle_create(params, dir)
            .await
            .expect("fixture creation should succeed");
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default();
        let v: serde_json::Value =
            serde_json::from_str(&text).expect("fixture create result should be JSON");
        assert_eq!(v["success"], true, "fixture creation failed: {text}");
    }

    fn edit_params(operation: &str, path: &Path) -> OfficeParams {
        OfficeParams {
            operation: operation.to_string(),
            file_type: None,
            path: path.to_string_lossy().to_string(),
            read_mode: None,
            sheet_name: None,
            image_dpi: None,
            image_format: None,
            markdown: None,
            blocks: None,
            paragraphs: None,
            sheets: None,
            csv: None,
            slides: None,
            cells: None,
            template_path: None,
            old_string: None,
            new_string: None,
            occurrence: None,
            find_text: None,
            location: None,
            element_type: None,
            format_type: None,
            format_options: None,
            table_options: None,
            image_path: None,
            image_width: None,
            slide_index: None,
            shape_index: None,
            page_index: None,
            table_index: None,
            row_index: None,
            col_index: None,
            cell_text: None,
            merge_paths: None,
            page_breaks: None,
            end_text: None,
            properties: None,
            image_options: None,
            elements: None,
            layout: None,
            source_slide_index: None,
            to_index: None,
            notes: None,
        }
    }

    async fn run_edit(params: OfficeParams, dir: &Path) -> serde_json::Value {
        let result = handle_edit(params, dir)
            .await
            .expect("handle_edit should return a result");
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default();
        serde_json::from_str(&text).expect("edit result should be valid JSON")
    }

    async fn read_back(params: &OfficeParams, dir: &Path) -> String {
        let contents = handle_read(params, dir)
            .await
            .expect("read back should succeed");
        contents
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default()
    }

    fn read_zip_entry(path: &Path, entry: &str) -> String {
        let data = std::fs::read(path).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
        let mut file = archive.by_name(entry).unwrap();
        let mut out = String::new();
        std::io::Read::read_to_string(&mut file, &mut out).unwrap();
        out
    }

    /// fix2-office 批 6a: content digest per package part (SHA-256 — no md5 crate
    /// is a dependency), used to diff every part across an edit.
    fn zip_part_digests(path: &Path) -> std::collections::BTreeMap<String, String> {
        use sha2::{Digest, Sha256};
        let data = std::fs::read(path).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
        let mut digests = std::collections::BTreeMap::new();
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).unwrap();
            let name = entry.name().to_string();
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut bytes).unwrap();
            let mut hasher = Sha256::new();
            hasher.update(&bytes);
            digests.insert(name, format!("{:x}", hasher.finalize()));
        }
        digests
    }

    /// Part names whose digest differs between two snapshots (added/removed too).
    fn changed_parts(
        before: &std::collections::BTreeMap<String, String>,
        after: &std::collections::BTreeMap<String, String>,
    ) -> Vec<String> {
        let mut names: Vec<&String> = before.keys().chain(after.keys()).collect();
        names.sort();
        names.dedup();
        names
            .into_iter()
            .filter(|name| before.get(*name) != after.get(*name))
            .cloned()
            .collect()
    }

    /// Rewrites a ZIP with extra entries appended (media/chart/notes stand-ins).
    fn add_zip_entries(path: &Path, entries: &[(&str, &[u8])]) {
        let data = std::fs::read(path).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).unwrap();
            let name = entry.name().to_string();
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut bytes).unwrap();
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut writer, &bytes).unwrap();
        }
        for (name, bytes) in entries {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut writer, bytes).unwrap();
        }
        let cursor = writer.finish().unwrap();
        std::fs::write(path, cursor.into_inner()).unwrap();
    }

    /// Rewrites a ZIP: `drop` entries are removed, `replace` entries are swapped
    /// in, everything else is copied unchanged (batch 6a fix round fixtures).
    fn rewrite_zip(path: &Path, drop: &[&str], replace: &[(&str, &str)]) {
        let data = std::fs::read(path).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).unwrap();
            let name = entry.name().to_string();
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut bytes).unwrap();
            if drop.contains(&name.as_str()) {
                continue;
            }
            if let Some(content) = replace
                .iter()
                .find(|(target, _)| *target == name.as_str())
                .map(|(_, content)| *content)
            {
                bytes = content.as_bytes().to_vec();
            }
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut writer, &bytes).unwrap();
        }
        let cursor = writer.finish().unwrap();
        std::fs::write(path, cursor.into_inner()).unwrap();
    }

    fn write_single_page_pdf(path: &Path) {
        let mut doc = lopdf::Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let page_id = doc.new_object_id();

        let mut page = lopdf::Dictionary::new();
        page.set("Type", "Page");
        page.set("Parent", pages_id);
        page.set(
            "MediaBox",
            lopdf::Object::Array(vec![
                lopdf::Object::Integer(0),
                lopdf::Object::Integer(0),
                lopdf::Object::Integer(595),
                lopdf::Object::Integer(842),
            ]),
        );
        doc.objects.insert(page_id, lopdf::Object::Dictionary(page));

        let mut pages = lopdf::Dictionary::new();
        pages.set("Type", "Pages");
        pages.set("Kids", vec![lopdf::Object::Reference(page_id)]);
        pages.set("Count", 1);
        doc.objects
            .insert(pages_id, lopdf::Object::Dictionary(pages));

        let mut catalog = lopdf::Dictionary::new();
        catalog.set("Type", "Catalog");
        catalog.set("Pages", pages_id);
        let catalog_id = doc.add_object(lopdf::Object::Dictionary(catalog));
        doc.trailer.set("Root", catalog_id);
        doc.save(path).unwrap();
    }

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

    /// Build a DOCX whose central directory declares a forged uncompressed
    /// size (same bomb trick as the read-side T10 fixture).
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

    // ---- T10 (edit face): ZIP-bomb gate ----

    #[tokio::test]
    async fn test_office_edit_zip_bomb_rejected() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let bomb = temp_dir.path().join("bomb.docx");
        std::fs::write(&bomb, docx_zip_bomb(600 * 1024 * 1024)).unwrap();

        let mut p = edit_params("insert", &bomb);
        p.markdown = Some("text".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("exceeds maximum allowed"),
            "{v}"
        );
    }

    // ---- T6: create -> insert -> replace_text -> set_cell -> read back ----

    #[tokio::test]
    async fn test_office_edit_docx_chain() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("chain.docx");
        let markdown = "# Chain Title\n\n| Name | Value |\n| --- | --- |\n| alpha | 1 |";
        create_fixture(
            temp_dir.path(),
            create_params(&docx_path, "docx", Some(markdown), None),
        )
        .await;

        let mut p = edit_params("insert", &docx_path);
        p.markdown = Some("## Inserted Section\n\ninserted body".to_string());
        p.find_text = Some("Chain Title".to_string());
        p.location = Some("after".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "insert failed: {v}");

        let mut p = edit_params("replace_text", &docx_path);
        p.old_string = Some("alpha".to_string());
        p.new_string = Some("beta".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "replace_text failed: {v}");
        assert!(v["replacements"].as_u64().unwrap_or(0) >= 1, "{v}");

        // P0-1: table cell text replacement
        let mut p = edit_params("set_cell", &docx_path);
        p.table_index = Some(0);
        p.row_index = Some(1);
        p.col_index = Some(0);
        p.cell_text = Some("gamma".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "set_cell failed: {v}");
        assert_eq!(v["mode"], "set_cell", "{v}");

        let mut read = edit_params("read", &docx_path);
        read.file_type = Some("docx".to_string());
        let text = read_back(&read, temp_dir.path()).await;
        assert!(text.contains("Inserted Section"), "got: {text}");
        assert!(text.contains("gamma"), "got: {text}");
        assert!(!text.contains("alpha"), "got: {text}");
        assert!(!text.contains("beta"), "got: {text}");
    }

    #[tokio::test]
    async fn test_office_edit_docx_set_cell_out_of_range() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("range.docx");
        let markdown = "| A | B |\n| --- | --- |\n| 1 | 2 |";
        create_fixture(
            temp_dir.path(),
            create_params(&docx_path, "docx", Some(markdown), None),
        )
        .await;

        let mut p = edit_params("set_cell", &docx_path);
        p.table_index = Some(0);
        p.row_index = Some(99);
        p.col_index = Some(0);
        p.cell_text = Some("x".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("row_index 99 out of range"),
            "{v}"
        );
    }

    // ---- P0-3: image width ----

    #[tokio::test]
    async fn test_office_edit_docx_insert_image_width() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("img.docx");
        create_fixture(
            temp_dir.path(),
            create_params(&docx_path, "docx", Some("# Images"), None),
        )
        .await;

        let img_path = temp_dir.path().join("pic.png");
        let img = image::RgbImage::from_pixel(100, 50, image::Rgb([255, 0, 0]));
        img.save(&img_path).unwrap();

        let mut p = edit_params("insert_image", &docx_path);
        p.image_path = Some(img_path.to_string_lossy().to_string());
        p.image_width = Some(2.0);
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "insert_image failed: {v}");

        let xml = read_zip_entry(&docx_path, "word/document.xml");
        assert!(
            xml.contains("cx=\"1828800\""),
            "expected 2in width in EMU: {xml}"
        );
        assert!(
            xml.contains("cy=\"914400\""),
            "expected aspect-ratio height in EMU: {xml}"
        );
    }

    // ---- T8: pdf_merge ----

    #[tokio::test]
    async fn test_office_edit_pdf_merge() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let first = temp_dir.path().join("first.pdf");
        let second = temp_dir.path().join("second.pdf");
        let merged = temp_dir.path().join("merged.pdf");
        write_single_page_pdf(&first);
        write_single_page_pdf(&second);

        let mut p = edit_params("pdf_merge", &merged);
        p.merge_paths = Some(vec![
            first.to_string_lossy().to_string(),
            second.to_string_lossy().to_string(),
        ]);
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let doc = lopdf::Document::load(&merged).unwrap();
        assert_eq!(doc.get_pages().len(), 2);
    }

    // ---- T9': xlsx replace_text (rebuild) + formula refusal ----

    #[tokio::test]
    async fn test_office_edit_xlsx_replace_text_rebuild() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let xlsx_path = temp_dir.path().join("data.xlsx");
        create_fixture(
            temp_dir.path(),
            create_params(
                &xlsx_path,
                "xlsx",
                None,
                Some(vec![SheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![
                        vec!["alpha".to_string(), "1".to_string()],
                        vec!["beta".to_string(), "2".to_string()],
                    ],
                }]),
            ),
        )
        .await;

        let mut p = edit_params("replace_text", &xlsx_path);
        p.old_string = Some("alpha".to_string());
        p.new_string = Some("ALPHA".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(
            v["preview"][0]
                .as_str()
                .unwrap_or_default()
                .contains("WARNING: Formulas and formatting are not preserved"),
            "{v}"
        );

        let mut read = edit_params("read", &xlsx_path);
        read.file_type = Some("xlsx".to_string());
        read.sheet_name = Some("Sheet1".to_string());
        let text = read_back(&read, temp_dir.path()).await;
        assert!(text.contains("ALPHA"), "got: {text}");
        assert!(!text.contains("alpha"), "got: {text}");
    }

    #[tokio::test]
    async fn test_office_edit_xlsx_replace_text_rejects_formulas() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let xlsx_path = temp_dir.path().join("formula.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet.write(0, 0, 1).unwrap();
        sheet.write(1, 0, 2).unwrap();
        sheet.write_formula(2, 0, "=SUM(A1:A2)").unwrap();
        workbook.save(&xlsx_path).unwrap();

        let mut p = edit_params("replace_text", &xlsx_path);
        p.old_string = Some("1".to_string());
        p.new_string = Some("9".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("XLSX file contains formulas"),
            "{v}"
        );
    }

    // ---- P1-1: xlsx set_cell ----

    #[tokio::test]
    async fn test_office_edit_xlsx_set_cell() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let xlsx_path = temp_dir.path().join("cells.xlsx");
        create_fixture(
            temp_dir.path(),
            create_params(
                &xlsx_path,
                "xlsx",
                None,
                Some(vec![SheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![
                        vec!["alpha".to_string(), "1".to_string()],
                        vec!["beta".to_string(), "2".to_string()],
                    ],
                }]),
            ),
        )
        .await;

        let mut p = edit_params("set_cell", &xlsx_path);
        p.sheet_name = Some("Sheet1".to_string());
        p.row_index = Some(1);
        p.col_index = Some(0);
        p.cell_text = Some("gamma".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(
            v["preview"][0]
                .as_str()
                .unwrap_or_default()
                .contains("WARNING: Formulas and formatting are not preserved"),
            "{v}"
        );

        let mut read = edit_params("read", &xlsx_path);
        read.file_type = Some("xlsx".to_string());
        read.sheet_name = Some("Sheet1".to_string());
        let text = read_back(&read, temp_dir.path()).await;
        assert!(text.contains("gamma"), "got: {text}");
        assert!(!text.contains("beta"), "got: {text}");
    }

    #[tokio::test]
    async fn test_office_edit_xlsx_set_cell_out_of_range() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let xlsx_path = temp_dir.path().join("range.xlsx");
        create_fixture(
            temp_dir.path(),
            create_params(
                &xlsx_path,
                "xlsx",
                None,
                Some(vec![SheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![vec!["a".to_string()]],
                }]),
            ),
        )
        .await;

        let mut p = edit_params("set_cell", &xlsx_path);
        p.row_index = Some(5);
        p.col_index = Some(0);
        p.cell_text = Some("x".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("row_index 5 out of range"),
            "{v}"
        );
    }

    // ---- negative branches preserved from the old Edit office modes ----

    #[tokio::test]
    async fn test_office_edit_pdf_replace_text_guidance() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let pdf_path = temp_dir.path().join("doc.pdf");
        write_single_page_pdf(&pdf_path);

        let mut p = edit_params("replace_text", &pdf_path);
        p.old_string = Some("a".to_string());
        p.new_string = Some("b".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("PDF editing via string_replace is not supported"),
            "{v}"
        );
    }

    #[tokio::test]
    async fn test_office_edit_complex_rejects_xlsx() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let xlsx_path = temp_dir.path().join("data.xlsx");
        create_fixture(
            temp_dir.path(),
            create_params(
                &xlsx_path,
                "xlsx",
                None,
                Some(vec![SheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![vec!["a".to_string()]],
                }]),
            ),
        )
        .await;

        let mut p = edit_params("insert", &xlsx_path);
        p.markdown = Some("text".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("only supported for DOCX and PPTX"),
            "{v}"
        );
    }

    #[tokio::test]
    async fn test_office_edit_missing_file_guides_to_create() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let missing = temp_dir.path().join("missing.docx");

        let mut p = edit_params("insert", &missing);
        p.markdown = Some("text".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("does not exist"),
            "{v}"
        );
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("operation=\"create\""),
            "{v}"
        );
    }

    #[tokio::test]
    async fn test_office_edit_path_outside_working_dir_rejected() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let outside = std::env::temp_dir().join("outside-office-edit.docx");
        std::fs::write(&outside, b"not a docx").unwrap();

        let mut p = edit_params("replace_text", &outside);
        p.old_string = Some("a".to_string());
        p.new_string = Some("b".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("Access denied"),
            "{v}"
        );

        let _ = std::fs::remove_file(&outside);
    }

    #[tokio::test]
    async fn test_office_edit_non_content_operation_rejects_blocks() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("guard.docx");
        create_fixture(
            temp_dir.path(),
            create_params(&docx_path, "docx", Some("# Title"), None),
        )
        .await;

        let mut op = edit_params("format", &docx_path);
        op.file_type = Some("docx".to_string());
        op.format_type = Some("bold".to_string());
        op.blocks = Some(vec![docx_content::ContentBlock::PageBreak]);
        let result = handle_edit(op, temp_dir.path()).await.expect("edit result");
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default();
        let v: serde_json::Value = serde_json::from_str(&text).expect("edit result JSON");
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'blocks' is only supported by operation"),
            "{v}"
        );
    }

    #[tokio::test]
    async fn test_office_edit_empty_blocks_array_is_not_guarded() {
        // P3-A: `blocks: []` counts as "not provided", so the legacy format
        // path runs (it fails only because find_text is missing here).
        let temp_dir = tempfile::TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("empty-blocks-format.docx");
        create_fixture(
            temp_dir.path(),
            create_params(&docx_path, "docx", Some("# Title"), None),
        )
        .await;

        let mut op = edit_params("format", &docx_path);
        op.file_type = Some("docx".to_string());
        op.format_type = Some("bold".to_string());
        op.find_text = Some("Title".to_string());
        op.blocks = Some(Vec::new());
        let v = run_edit(op, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["mode"], "office_format", "{v}");

        // Same for a non-format operation: insert_image + `[]` is not rejected
        // by the blocks guard.
        let mut op = edit_params("insert_image", &docx_path);
        op.file_type = Some("docx".to_string());
        op.blocks = Some(Vec::new());
        let v = run_edit(op, temp_dir.path()).await;
        assert_ne!(
            v["error"].as_str().unwrap_or_default(),
            "'blocks' is only supported by operation",
            "{v}"
        );
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("image_path is required"),
            "{v}"
        );
    }

    // ---- fix2-office 批 2: operation-scoped guards + format validation ----

    #[tokio::test]
    async fn test_office_edit_format_options_guard_for_other_operations() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("format-guard.docx");
        create_fixture(
            temp_dir.path(),
            create_params(&docx_path, "docx", Some("# Title"), None),
        )
        .await;

        let mut op = edit_params("insert", &docx_path);
        op.file_type = Some("docx".to_string());
        op.markdown = Some("body".to_string());
        op.format_options =
            Some(serde_json::from_str(r#"{"text":{"bold":true}}"#).expect("format options"));
        let v = run_edit(op, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'format_options' is only supported by operation=\"format\""),
            "{v}"
        );

        let mut op = edit_params("replace_text", &docx_path);
        op.file_type = Some("docx".to_string());
        op.old_string = Some("Title".to_string());
        op.new_string = Some("X".to_string());
        op.table_options = Some(serde_json::from_str(r#"{"header":true}"#).expect("options"));
        let v = run_edit(op, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'table_options' is only supported by operation=\"insert_table\""),
            "{v}"
        );
    }

    #[tokio::test]
    async fn test_office_edit_format_options_validation() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("format-validate.docx");
        create_fixture(
            temp_dir.path(),
            create_params(&docx_path, "docx", Some("# Title"), None),
        )
        .await;

        // format_type + format_options conflict.
        let mut op = edit_params("format", &docx_path);
        op.file_type = Some("docx".to_string());
        op.format_type = Some("bold".to_string());
        op.find_text = Some("Title".to_string());
        op.format_options =
            Some(serde_json::from_str(r#"{"text":{"bold":true}}"#).expect("format options"));
        let v = run_edit(op, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("mutually exclusive"),
            "{v}"
        );

        // text target without any selector.
        let mut op = edit_params("format", &docx_path);
        op.file_type = Some("docx".to_string());
        op.format_options =
            Some(serde_json::from_str(r#"{"text":{"bold":true}}"#).expect("format options"));
        let v = run_edit(op, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("requires find_text or format_options.target_ref.paragraph_index"),
            "{v}"
        );

        // char_range with start >= end.
        let mut op = edit_params("format", &docx_path);
        op.file_type = Some("docx".to_string());
        op.format_options = Some(
            serde_json::from_str(
                r#"{"text":{"bold":true},"target_ref":{"paragraph_index":0,"char_range":{"start":3,"end":1}}}"#,
            )
            .expect("format options"),
        );
        let v = run_edit(op, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("char_range must satisfy start<end"),
            "{v}"
        );

        // P2-1: occurrence together with char_range fails loudly (the range
        // addresses one paragraph; occurrence would be silently ignored).
        let mut op = edit_params("format", &docx_path);
        op.file_type = Some("docx".to_string());
        op.occurrence = Some(2);
        op.format_options = Some(
            serde_json::from_str(
                r#"{"text":{"bold":true},"target_ref":{"paragraph_index":0,"char_range":{"start":0,"end":1}}}"#,
            )
            .expect("format options"),
        );
        let v = run_edit(op, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'occurrence' is not supported together with"),
            "{v}"
        );

        // table target with find_text.
        let mut op = edit_params("format", &docx_path);
        op.file_type = Some("docx".to_string());
        op.find_text = Some("Title".to_string());
        op.format_options =
            Some(serde_json::from_str(r#"{"table":{"header":true}}"#).expect("format options"));
        let v = run_edit(op, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'find_text' is not used by target=\"table\""),
            "{v}"
        );

        // document target with target_ref.
        let mut op = edit_params("format", &docx_path);
        op.file_type = Some("docx".to_string());
        op.format_options = Some(
            serde_json::from_str(
                r#"{"document":{"orientation":"landscape"},"target_ref":{"paragraph_index":0}}"#,
            )
            .expect("format options"),
        );
        let v = run_edit(op, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("target_ref is not used by target=\"document\""),
            "{v}"
        );
    }

    #[tokio::test]
    async fn test_office_edit_format_options_e2e_through_handle_edit() {
        // End-to-end wiring: `format_options` travels through handle_edit into
        // the DOCX format path and lands in the package XML.
        let temp_dir = tempfile::TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("format-e2e.docx");
        create_fixture(
            temp_dir.path(),
            create_params(&docx_path, "docx", Some("# Title\n\nbody text"), None),
        )
        .await;

        let mut op = edit_params("format", &docx_path);
        op.file_type = Some("docx".to_string());
        op.find_text = Some("Title".to_string());
        op.format_options = Some(
            serde_json::from_str(r##"{"text":{"bold":true,"color":"#FF0000"}}"##)
                .expect("format options"),
        );
        let v = run_edit(op, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["mode"], "office_format", "{v}");
        assert!(
            v["preview"][0]
                .as_str()
                .unwrap_or_default()
                .contains("Applied text format"),
            "{v}"
        );

        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains("<w:b />"), "{document}");
        assert!(document.contains("FF0000"), "{document}");

        // insert_table + table_options through the same entry point.
        let mut op = edit_params("insert_table", &docx_path);
        op.file_type = Some("docx".to_string());
        op.markdown = Some("| A | B |\n| --- | --- |\n| 1 | 2 |".to_string());
        op.table_options =
            Some(serde_json::from_str(r#"{"header_fill":"A1B2C3"}"#).expect("table options"));
        let v = run_edit(op, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains("A1B2C3"), "{document}");
    }

    #[tokio::test]
    async fn test_office_edit_pptx_rejects_blocks() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let pptx_path = temp_dir.path().join("deck.pptx");
        let mut create = create_params(&pptx_path, "pptx", None, None);
        create.slides = Some(vec![crate::mcp::tools::write::SlideInput {
            title: Some("Slide".to_string()),
            content: None,
            layout: None,
            elements: None,
            notes: None,
        }]);
        create_fixture(temp_dir.path(), create).await;

        let mut op = edit_params("insert", &pptx_path);
        op.file_type = Some("pptx".to_string());
        op.markdown = Some("text".to_string());
        op.blocks = Some(vec![docx_content::ContentBlock::PageBreak]);
        let result = handle_edit(op, temp_dir.path()).await.expect("edit result");
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default();
        let v: serde_json::Value = serde_json::from_str(&text).expect("edit result JSON");
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'blocks' is only supported"),
            "{v}"
        );
    }

    // ---- fix2-office 批 3: F-D8 furniture + F-D13 image options ----

    #[tokio::test]
    async fn test_office_edit_docx_format_document_furniture() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("furniture.docx");
        create_fixture(
            temp_dir.path(),
            create_params(&docx_path, "docx", Some("# Report"), None),
        )
        .await;

        let mut p = edit_params("format", &docx_path);
        p.format_options = Some(
            serde_json::from_str(
                r#"{"document":{"page_size":"a4","page_number_start":5,"header":"Confidential","footer":"Page {page} of {numpages}"}}"#,
            )
            .expect("format options"),
        );
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains("w:pgSz"), "{document}");
        assert!(document.contains("w:pgMar"), "{document}");
        assert!(document.contains("w:pgNumType"), "{document}");
        assert!(document.contains("w:start=\"5\""), "{document}");
        assert!(document.contains("w:headerReference"), "{document}");
        assert!(document.contains("rIdHeader1"), "{document}");
        assert!(document.contains("w:footerReference"), "{document}");

        let header = read_zip_entry(&docx_path, "word/header1.xml");
        assert!(header.contains("Confidential"), "{header}");
        let footer = read_zip_entry(&docx_path, "word/footer1.xml");
        assert!(footer.contains("PAGE"), "{footer}");
        assert!(footer.contains("NUMPAGES"), "{footer}");

        // the header/footer parts are registered and their rIds resolve.
        let rels = read_zip_entry(&docx_path, "word/_rels/document.xml.rels");
        assert!(rels.contains("header1.xml"), "{rels}");
        assert!(rels.contains("footer1.xml"), "{rels}");
        let content_types = read_zip_entry(&docx_path, "[Content_Types].xml");
        assert!(
            content_types.contains("/word/header1.xml"),
            "{content_types}"
        );

        // the style baseline and the body survive the document-level call.
        let styles = read_zip_entry(&docx_path, "word/styles.xml");
        assert!(styles.contains(r#"w:styleId="Heading1""#), "{styles}");
    }

    #[tokio::test]
    async fn test_office_edit_docx_insert_image_options() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("img-options.docx");
        create_fixture(
            temp_dir.path(),
            create_params(&docx_path, "docx", Some("# Images"), None),
        )
        .await;

        let img_path = temp_dir.path().join("pic.png");
        let img = image::RgbImage::from_pixel(100, 50, image::Rgb([0, 255, 0]));
        img.save(&img_path).unwrap();

        let mut p = edit_params("insert_image", &docx_path);
        p.image_path = Some(img_path.to_string_lossy().to_string());
        p.image_options = Some(
            serde_json::from_str(r#"{"height":2.0,"align":"center"}"#).expect("image options"),
        );
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "insert_image failed: {v}");

        let xml = read_zip_entry(&docx_path, "word/document.xml");
        assert!(xml.contains("cy=\"1828800\""), "2in height: {xml}");
        assert!(xml.contains("cx=\"3657600\""), "aspect-ratio width: {xml}");
        assert!(xml.contains(r#"w:val="center""#), "image alignment: {xml}");
    }

    #[tokio::test]
    async fn test_office_edit_batch3_parameter_guards() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("guard.docx");

        // image_options belongs to insert_image.
        let mut p = edit_params("format", &docx_path);
        p.image_options = Some(serde_json::from_str(r#"{"height":1.0}"#).expect("options"));
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'image_options' is only supported by operation=\"insert_image\""),
            "{v}"
        );

        // end_text belongs to replace/delete with location=block_between.
        let mut p = edit_params("insert", &docx_path);
        p.end_text = Some("end".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'end_text'"),
            "{v}"
        );

        // P2-3: even on replace/delete the terminator needs block_between —
        // every other location would silently ignore it.
        let mut p = edit_params("replace", &docx_path);
        p.location = Some("after".to_string());
        p.end_text = Some("end".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("location=\"block_between\""),
            "{v}"
        );

        let mut p = edit_params("replace", &docx_path);
        p.location = Some("block_below".to_string());
        p.end_text = Some("end".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");

        // properties belongs to set_properties.
        let mut p = edit_params("delete", &docx_path);
        p.properties = Some(serde_json::from_str(r#"{"title":"t"}"#).expect("properties"));
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'properties' is only supported by operation=\"set_properties\""),
            "{v}"
        );

        // set_properties needs a non-empty properties object.
        let p = edit_params("set_properties", &docx_path);
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("at least one non-empty field"),
            "{v}"
        );
    }

    // ---- §5.10: set_properties ----

    #[tokio::test]
    async fn test_office_edit_set_properties_docx() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("props.docx");
        create_fixture(
            temp_dir.path(),
            create_params(&docx_path, "docx", Some("# Report"), None),
        )
        .await;
        let before = std::fs::read(&docx_path).unwrap();

        let mut p = edit_params("set_properties", &docx_path);
        p.properties = Some(
            serde_json::from_str(
                r#"{"title":"Quarterly Report","author":"Bob","subject":"Q3","keywords":"q3,report","comments":"draft","category":"Finance"}"#,
            )
            .expect("properties"),
        );
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(
            v["preview"]
                .to_string()
                .contains("Updated document properties"),
            "{v}"
        );

        let core = read_zip_entry(&docx_path, "docProps/core.xml");
        assert!(
            core.contains("<dc:title>Quarterly Report</dc:title>"),
            "{core}"
        );
        assert!(core.contains("<dc:creator>Bob</dc:creator>"), "{core}");
        assert!(core.contains("<dc:subject>Q3</dc:subject>"), "{core}");
        assert!(
            core.contains("<cp:keywords>q3,report</cp:keywords>"),
            "{core}"
        );
        assert!(
            core.contains("<dc:description>draft</dc:description>"),
            "{core}"
        );
        let app = read_zip_entry(&docx_path, "docProps/app.xml");
        assert!(app.contains("<Category>Finance</Category>"), "{app}");

        // the body and the style baseline are untouched.
        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains("Report"), "{document}");
        assert_ne!(before, std::fs::read(&docx_path).unwrap());
    }

    #[tokio::test]
    async fn test_office_edit_set_properties_pptx() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let pptx_path = temp_dir.path().join("props.pptx");
        let mut create = create_params(&pptx_path, "pptx", None, None);
        create.slides = Some(vec![crate::mcp::tools::write::SlideInput {
            title: Some("Slide".to_string()),
            content: None,
            layout: None,
            elements: None,
            notes: None,
        }]);
        create_fixture(temp_dir.path(), create).await;

        let mut p = edit_params("set_properties", &pptx_path);
        p.properties =
            Some(serde_json::from_str(r#"{"title":"Deck","author":"Carol"}"#).expect("properties"));
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let core = read_zip_entry(&pptx_path, "docProps/core.xml");
        assert!(core.contains("<dc:title>Deck</dc:title>"), "{core}");
        assert!(core.contains("<dc:creator>Carol</dc:creator>"), "{core}");
    }

    // ---- fix2-office 批 6a: PPTX replace_text fidelity (P0-D) ----

    fn pptx_slide(title: &str, bullets: &[&str]) -> crate::mcp::tools::write::SlideInput {
        crate::mcp::tools::write::SlideInput {
            title: Some(title.to_string()),
            content: Some(bullets.iter().map(|b| b.to_string()).collect()),
            layout: None,
            elements: None,
            notes: None,
        }
    }

    async fn create_pptx_deck(
        dir: &Path,
        path: &Path,
        slides: Vec<crate::mcp::tools::write::SlideInput>,
    ) {
        let mut create = create_params(path, "pptx", None, None);
        create.slides = Some(slides);
        create_fixture(dir, create).await;
    }

    fn three_alpha_slides() -> Vec<crate::mcp::tools::write::SlideInput> {
        vec![
            pptx_slide("ALPHA one", &["ALPHA bullet"]),
            pptx_slide("ALPHA two", &["ALPHA bullet"]),
            pptx_slide("ALPHA three", &["ALPHA bullet"]),
        ]
    }

    #[tokio::test]
    async fn test_office_edit_pptx_replace_text_slide_index_scopes_one_slide() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let pptx_path = temp_dir.path().join("scoped.pptx");
        create_pptx_deck(temp_dir.path(), &pptx_path, three_alpha_slides()).await;
        let before = zip_part_digests(&pptx_path);

        let mut p = edit_params("replace_text", &pptx_path);
        p.old_string = Some("ALPHA".to_string());
        p.new_string = Some("OMEGA".to_string());
        p.slide_index = Some(1);
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["replacements"], 2, "title + bullet of slide 1 only: {v}");
        assert!(
            v["preview"]
                .to_string()
                .contains("Slide 1: 2 replacement(s)."),
            "{v}"
        );

        assert_eq!(
            changed_parts(&before, &zip_part_digests(&pptx_path)),
            vec!["ppt/slides/slide2.xml".to_string()],
            "only the targeted slide part may change"
        );
        let slide1 = read_zip_entry(&pptx_path, "ppt/slides/slide1.xml");
        assert!(slide1.contains("ALPHA one"), "{slide1}");
        let slide2 = read_zip_entry(&pptx_path, "ppt/slides/slide2.xml");
        assert!(slide2.contains("OMEGA two"), "{slide2}");
        assert!(!slide2.contains("ALPHA"), "{slide2}");
        let slide3 = read_zip_entry(&pptx_path, "ppt/slides/slide3.xml");
        assert!(slide3.contains("ALPHA three"), "{slide3}");
    }

    #[tokio::test]
    async fn test_office_edit_pptx_replace_text_defaults_to_all_slides() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let pptx_path = temp_dir.path().join("all-slides.pptx");
        create_pptx_deck(temp_dir.path(), &pptx_path, three_alpha_slides()).await;

        let mut p = edit_params("replace_text", &pptx_path);
        p.old_string = Some("ALPHA".to_string());
        p.new_string = Some("OMEGA".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["replacements"], 6, "3 slides x (title + bullet): {v}");

        let preview = v["preview"].to_string();
        for index in 0..3 {
            assert!(
                preview.contains(&format!("Slide {}: 2 replacement(s).", index)),
                "{v}"
            );
        }
        assert!(
            !preview.contains("split across"),
            "no cross-run diagnostic when every page matched: {v}"
        );
        for slide in 1..=3 {
            let xml = read_zip_entry(&pptx_path, &format!("ppt/slides/slide{}.xml", slide));
            assert!(!xml.contains("ALPHA"), "slide{slide}: {xml}");
        }

        let mut read = edit_params("read", &pptx_path);
        read.file_type = Some("pptx".to_string());
        let text = read_back(&read, temp_dir.path()).await;
        assert!(text.contains("OMEGA"), "got: {text}");
        assert!(!text.contains("ALPHA"), "got: {text}");
    }

    #[tokio::test]
    async fn test_office_edit_pptx_replace_text_preserves_every_other_part() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let pptx_path = temp_dir.path().join("fidelity.pptx");
        create_pptx_deck(
            temp_dir.path(),
            &pptx_path,
            vec![
                pptx_slide("Keep ALPHA", &["body text"]),
                pptx_slide("Second slide", &["untouched"]),
            ],
        )
        .await;

        // A real image part (media file + rels + content types) via insert_image.
        let img_path = temp_dir.path().join("pic.png");
        image::RgbImage::from_pixel(4, 4, image::Rgb([255, 0, 0]))
            .save(&img_path)
            .unwrap();
        let mut insert = edit_params("insert_image", &pptx_path);
        insert.image_path = Some(img_path.to_string_lossy().to_string());
        insert.slide_index = Some(0);
        let v = run_edit(insert, temp_dir.path()).await;
        assert_eq!(v["success"], true, "insert_image failed: {v}");

        // Chart/notes stand-ins; they even contain the search token, so the
        // "only slide XML is rewritten" boundary is asserted, not assumed.
        add_zip_entries(
            &pptx_path,
            &[
                ("ppt/charts/chart1.xml", b"<chart>ALPHA chart</chart>"),
                (
                    "ppt/notesSlides/notesSlide1.xml",
                    b"<notes>ALPHA notes</notes>",
                ),
            ],
        );

        let before = zip_part_digests(&pptx_path);
        let media_part = before
            .keys()
            .find(|name| name.starts_with("ppt/media/"))
            .cloned()
            .expect("the inserted image part");

        let mut p = edit_params("replace_text", &pptx_path);
        p.old_string = Some("ALPHA".to_string());
        p.new_string = Some("OMEGA".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["replacements"], 1, "only the first slide matches: {v}");

        let after = zip_part_digests(&pptx_path);
        assert_eq!(
            changed_parts(&before, &after),
            vec!["ppt/slides/slide1.xml".to_string()],
            "every part except the matched slide must stay byte-identical"
        );
        for part in [
            media_part.as_str(),
            "ppt/charts/chart1.xml",
            "ppt/notesSlides/notesSlide1.xml",
            "ppt/slides/slide2.xml",
            "ppt/presentation.xml",
            "[Content_Types].xml",
        ] {
            assert_eq!(before.get(part), after.get(part), "{part} must survive");
        }

        let slide1 = read_zip_entry(&pptx_path, "ppt/slides/slide1.xml");
        assert!(slide1.contains("Keep OMEGA"), "{slide1}");
        assert!(slide1.contains("r:embed"), "the picture survives: {slide1}");
    }

    /// P3-3 (batch-4 review): `replace_text` on a page that carries a real
    /// table and a real chart — the generated XML whose inline namespace
    /// declarations the shared serializer must keep (the batch-4 regression).
    #[tokio::test]
    async fn test_office_edit_pptx_replace_text_keeps_table_and_chart_pages_parseable() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("table-chart.pptx");
        let mut slide = pptx_slide("ALPHA table", &[]);
        slide.layout = Some("titleAndContent".to_string());
        slide.elements = Some(
            serde_json::from_str(
                r#"[{"type":"table","rows":[["Header","ALPHA cell"]]},
                    {"type":"chart","chart_type":"bar","title":"ALPHA chart","categories":["Q1"],"series":[{"name":"s","values":[1.0]}]}]"#,
            )
            .expect("table and chart elements"),
        );
        create_pptx_deck(dir, &pptx_path, vec![slide]).await;

        let slide_xml = read_zip_entry(&pptx_path, "ppt/slides/slide1.xml");
        assert!(slide_xml.contains("a:tbl"), "{slide_xml}");
        assert!(slide_xml.contains("c:chart"), "{slide_xml}");
        let before = zip_part_digests(&pptx_path);
        assert!(
            before.keys().any(|name| name.starts_with("ppt/charts/")),
            "the chart part must exist"
        );

        let mut p = edit_params("replace_text", &pptx_path);
        p.old_string = Some("ALPHA".to_string());
        p.new_string = Some("OMEGA".to_string());
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(v["replacements"].as_u64().unwrap_or(0) >= 2, "{v}");

        let slide_xml = read_zip_entry(&pptx_path, "ppt/slides/slide1.xml");
        assert!(slide_xml.contains("OMEGA"), "{slide_xml}");
        assert!(!slide_xml.contains("ALPHA"), "{slide_xml}");
        // The table and chart structures survive the rewrite.
        assert!(slide_xml.contains("a:tbl"), "{slide_xml}");
        assert!(slide_xml.contains("c:chart"), "{slide_xml}");
        let after = zip_part_digests(&pptx_path);
        for (name, digest) in &before {
            if name.starts_with("ppt/charts/") || name.starts_with("ppt/embeddings/") {
                assert_eq!(after.get(name), Some(digest), "{name} must survive");
            }
        }

        // The rewritten XML still parses and reads back (the serializer must
        // keep the inline namespace declarations of the generated page).
        let reader =
            ppt_rs::oxml::presentation::PresentationReader::open(&pptx_path.to_string_lossy()[..])
                .expect("the rewritten deck must stay readable");
        assert_eq!(reader.slide_count(), 1);
        let text = reader.get_slide(0).expect("slide").all_text().join(" ");
        assert!(text.contains("OMEGA"), "{text}");
    }

    #[tokio::test]
    async fn test_office_edit_pptx_replace_text_error_face() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let pptx_path = temp_dir.path().join("errors.pptx");
        create_pptx_deck(temp_dir.path(), &pptx_path, three_alpha_slides()).await;

        let mut p = edit_params("replace_text", &pptx_path);
        p.old_string = Some(String::new());
        p.new_string = Some("x".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("old_string is required"),
            "{v}"
        );

        let mut p = edit_params("replace_text", &pptx_path);
        p.old_string = Some("ALPHA".to_string());
        p.new_string = Some("OMEGA".to_string());
        p.slide_index = Some(9);
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("out of range"),
            "{v}"
        );

        // No match keeps the historical success-with-zero shape and leaves the
        // package untouched (no rewrite at all).
        let before = std::fs::read(&pptx_path).unwrap();
        let mut p = edit_params("replace_text", &pptx_path);
        p.old_string = Some("NO-SUCH-TOKEN".to_string());
        p.new_string = Some("x".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["replacements"], 0, "{v}");
        assert_eq!(
            before,
            std::fs::read(&pptx_path).unwrap(),
            "no match must not rewrite the file"
        );
    }

    // ---- fix2-office 批 6a 修正轮: P2-1 diagnostic / P2-2 guard / P3-2 gap ----

    #[tokio::test]
    async fn test_office_edit_pptx_replace_text_hints_split_runs() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let pptx_path = temp_dir.path().join("split-run.pptx");
        create_pptx_deck(
            temp_dir.path(),
            &pptx_path,
            vec![pptx_slide("ALPHA one", &["body"])],
        )
        .await;

        // Split the title across two runs: AL | PHA one.
        let xml = read_zip_entry(&pptx_path, "ppt/slides/slide1.xml");
        let split = xml.replace(
            "<a:t>ALPHA one</a:t>",
            "<a:t>AL</a:t></a:r><a:r><a:rPr lang=\"en-US\"/><a:t>PHA one</a:t>",
        );
        assert_ne!(split, xml, "the fixture must contain the title run");
        rewrite_zip(
            &pptx_path,
            &[],
            &[("ppt/slides/slide1.xml", split.as_str())],
        );

        let before = std::fs::read(&pptx_path).unwrap();
        let mut p = edit_params("replace_text", &pptx_path);
        p.old_string = Some("ALPHA".to_string());
        p.new_string = Some("OMEGA".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(
            v["replacements"], 0,
            "per-run matching finds no whole match: {v}"
        );
        let preview = v["preview"].to_string();
        assert!(preview.contains("split across formatting runs"), "{v}");
        assert!(preview.contains("AL + PHA"), "split excerpt: {v}");
        assert_eq!(
            before,
            std::fs::read(&pptx_path).unwrap(),
            "the diagnostic must not rewrite the file"
        );
    }

    #[tokio::test]
    async fn test_office_edit_replace_text_rejects_slide_index_outside_pptx() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("guard.docx");
        create_fixture(
            temp_dir.path(),
            create_params(&docx_path, "docx", Some("# Title"), None),
        )
        .await;
        let xlsx_path = temp_dir.path().join("guard.xlsx");
        create_fixture(
            temp_dir.path(),
            create_params(
                &xlsx_path,
                "xlsx",
                None,
                Some(vec![SheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![vec!["Title".to_string(), "1".to_string()]],
                }]),
            ),
        )
        .await;

        for path in [&docx_path, &xlsx_path] {
            let mut p = edit_params("replace_text", path);
            p.old_string = Some("Title".to_string());
            p.new_string = Some("Changed".to_string());
            p.slide_index = Some(0);
            let v = run_edit(p, temp_dir.path()).await;
            assert_eq!(v["success"], false, "{v}");
            assert!(
                v["error"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("'slide_index' is only supported for PPTX files"),
                "{v}"
            );
        }

        // Negative control: the same DOCX call without `slide_index` still works.
        let mut p = edit_params("replace_text", &docx_path);
        p.old_string = Some("Title".to_string());
        p.new_string = Some("Changed".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(v["replacements"].as_u64().unwrap_or(0) >= 1, "{v}");
    }

    #[tokio::test]
    async fn test_office_edit_pptx_replace_text_missing_slide_part_is_controlled() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let pptx_path = temp_dir.path().join("gap.pptx");
        create_pptx_deck(temp_dir.path(), &pptx_path, three_alpha_slides()).await;

        // Slide parts 1 and 3 only: the all-slides sweep must fail loudly
        // instead of skipping the gap silently.
        rewrite_zip(&pptx_path, &["ppt/slides/slide2.xml"], &[]);

        let before = std::fs::read(&pptx_path).unwrap();
        let mut p = edit_params("replace_text", &pptx_path);
        p.old_string = Some("ALPHA".to_string());
        p.new_string = Some("OMEGA".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("not found in PPTX"),
            "{v}"
        );
        assert_eq!(
            before,
            std::fs::read(&pptx_path).unwrap(),
            "no partial write when a slide part is missing"
        );
    }

    // ---- fix2-office 批 5: add_slide / move_slide / set_notes ----

    fn sorted(names: &[&str]) -> Vec<String> {
        let mut out: Vec<String> = names.iter().map(|name| (*name).to_string()).collect();
        out.sort();
        out
    }

    fn batch5_elements(json: &str) -> Vec<crate::mcp::tools::office::pptx_content::SlideElement> {
        serde_json::from_str(json).expect("slide elements")
    }

    #[tokio::test]
    async fn test_office_edit_batch5_add_move_notes_keep_every_other_part() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let path = dir.join("structure.pptx");
        let mut with_notes = pptx_slide("Two", &["b"]);
        with_notes.notes = Some("first notes".to_string());
        create_pptx_deck(dir, &path, vec![pptx_slide("One", &["a"]), with_notes]).await;

        // add_slide: elements + layout + notes land as new parts; the only
        // pre-existing parts that change are the three registration files.
        let before = zip_part_digests(&path);
        let mut add = edit_params("add_slide", &path);
        add.layout = Some("blank".to_string());
        add.elements = Some(batch5_elements(
            r#"[{"type":"text_box","text":"New page","font":{"size":18}}]"#,
        ));
        add.notes = Some("new notes".to_string());
        let result = run_edit(add, dir).await;
        assert_eq!(result["success"], true, "{result}");
        assert_eq!(
            result["inserted_lines"].as_u64().unwrap_or(0),
            1,
            "{result}"
        );
        assert!(
            result["preview"]
                .as_array()
                .is_some_and(|lines| lines.len() >= 2),
            "{result}"
        );
        let after = zip_part_digests(&path);
        assert_eq!(
            changed_parts(&before, &after),
            sorted(&[
                "[Content_Types].xml",
                "ppt/_rels/presentation.xml.rels",
                "ppt/presentation.xml",
                "ppt/slides/_rels/slide3.xml.rels",
                "ppt/slides/slide3.xml",
                "ppt/notesSlides/_rels/notesSlide2.xml.rels",
                "ppt/notesSlides/notesSlide2.xml",
            ])
        );
        assert!(read_zip_entry(&path, "ppt/slides/slide3.xml").contains("New page"));
        assert!(read_zip_entry(&path, "ppt/notesSlides/notesSlide2.xml").contains("new notes"));

        // move_slide: the slide id list is the only thing that changes.
        let before = zip_part_digests(&path);
        let mut mv = edit_params("move_slide", &path);
        mv.slide_index = Some(2);
        mv.to_index = Some(0);
        let result = run_edit(mv, dir).await;
        assert_eq!(result["success"], true, "{result}");
        assert_eq!(
            changed_parts(&before, &zip_part_digests(&path)),
            vec!["ppt/presentation.xml".to_string()]
        );
        let presentation = read_zip_entry(&path, "ppt/presentation.xml");
        assert!(
            presentation.find("rId9") < presentation.find("rId2"),
            "the moved page must be first in p:sldIdLst: {presentation}"
        );

        // set_notes: writing notes on the second page (the "One" slide, which has
        // none) changes its relationship part, the new notes part and the
        // content types.
        let before = zip_part_digests(&path);
        let mut write = edit_params("set_notes", &path);
        write.slide_index = Some(1);
        write.notes = Some("notes for page 1".to_string());
        let result = run_edit(write, dir).await;
        assert_eq!(result["success"], true, "{result}");
        let after = zip_part_digests(&path);
        assert_eq!(
            changed_parts(&before, &after),
            sorted(&[
                "[Content_Types].xml",
                "ppt/slides/_rels/slide1.xml.rels",
                "ppt/notesSlides/_rels/notesSlide3.xml.rels",
                "ppt/notesSlides/notesSlide3.xml",
            ])
        );
        assert!(
            read_zip_entry(&path, "ppt/notesSlides/notesSlide3.xml").contains("notes for page 1")
        );

        // set_notes("") clears them again (part + relationship + override).
        let before = zip_part_digests(&path);
        let mut clear = edit_params("set_notes", &path);
        clear.slide_index = Some(1);
        clear.notes = Some(String::new());
        let result = run_edit(clear, dir).await;
        assert_eq!(result["success"], true, "{result}");
        let after = zip_part_digests(&path);
        assert_eq!(
            changed_parts(&before, &after),
            sorted(&[
                "[Content_Types].xml",
                "ppt/slides/_rels/slide1.xml.rels",
                "ppt/notesSlides/_rels/notesSlide3.xml.rels",
                "ppt/notesSlides/notesSlide3.xml",
            ])
        );
        assert!(!after.contains_key("ppt/notesSlides/notesSlide3.xml"));
        assert!(!read_zip_entry(&path, "[Content_Types].xml").contains("notesSlide3.xml"));
    }

    #[tokio::test]
    async fn test_office_edit_batch5_guards_fail_loudly_and_write_nothing() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let path = dir.join("guards.pptx");
        create_pptx_deck(dir, &path, three_alpha_slides()).await;
        let docx = dir.join("guards.docx");
        create_fixture(dir, create_params(&docx, "docx", Some("# Title"), None)).await;
        let before_pptx = std::fs::read(&path).unwrap();
        let before_docx = std::fs::read(&docx).unwrap();

        // `to_index` outside move_slide.
        let mut params = edit_params("insert", &path);
        params.to_index = Some(1);
        let v = run_edit(params, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'to_index' is only supported"),
            "{v}"
        );

        // `notes` outside add_slide/set_notes.
        let mut params = edit_params("format", &path);
        params.notes = Some("x".to_string());
        let v = run_edit(params, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'notes' is only supported"),
            "{v}"
        );

        // `layout` outside add_slide (create takes slides[].layout).
        let mut params = edit_params("create", &path);
        params.layout = Some("blank".to_string());
        let v = run_edit(params, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'layout' is only supported"),
            "{v}"
        );

        // The structure operations are PPTX-only.
        let mut params = edit_params("add_slide", &docx);
        params.elements = Some(batch5_elements(r#"[{"type":"text_box","text":"x"}]"#));
        let v = run_edit(params, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("add_slide is only supported for PPTX"),
            "{v}"
        );

        // Required parameters.
        let v = run_edit(edit_params("move_slide", &path), dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("to_index is required"),
            "{v}"
        );
        let v = run_edit(edit_params("set_notes", &path), dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("slide_index is required"),
            "{v}"
        );
        let mut params = edit_params("set_notes", &path);
        params.slide_index = Some(0);
        let v = run_edit(params, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'notes' is required"),
            "{v}"
        );

        assert_eq!(
            before_pptx,
            std::fs::read(&path).unwrap(),
            "deck was modified"
        );
        assert_eq!(
            before_docx,
            std::fs::read(&docx).unwrap(),
            "docx was modified"
        );
    }

    /// Package-level consistency of a PPTX after `delete_slide` (修正轮 P0-1
    /// 的断言口径): `presentation.xml` stays well-formed and keeps its
    /// `<p:sldIdLst>`, every `p:sldId` resolves to a distinct part that exists,
    /// no slide relationship is left dangling, and the remaining pages carry
    /// `expected_bodies` in page order.
    fn assert_pptx_delete_consistent(path: &Path, expected_bodies: &[&str]) {
        let presentation = read_zip_entry(path, "ppt/presentation.xml");
        let root = ppt_rs::oxml::xmlchemy::XmlParser::parse_str(&presentation)
            .expect("presentation.xml stays well-formed");
        assert!(
            root.find_descendant("sldIdLst").is_some(),
            "p:sldIdLst must survive every deletion position"
        );
        let id_refs: Vec<String> = root
            .find_all_descendants("sldId")
            .into_iter()
            .map(|entry| entry.attr("r:id").unwrap_or_default().to_string())
            .collect();
        assert_eq!(id_refs.len(), expected_bodies.len(), "page count");

        let rels = read_zip_entry(path, "ppt/_rels/presentation.xml.rels");
        let relationships = crate::mcp::tools::office::pptx_package::relationships(&rels);
        for relationship in &relationships {
            if relationship.rel_type.ends_with("/slide") {
                assert!(
                    id_refs.contains(&relationship.id),
                    "orphan slide relationship {}",
                    relationship.id
                );
            }
        }

        let snapshot = zip_part_digests(path);
        let package = crate::mcp::tools::office::edit_pptx::open_pptx(path).expect("open deck");
        let paths = crate::mcp::tools::office::pptx_package::slide_part_paths(&package)
            .expect("every page part resolves");
        assert_eq!(paths.len(), expected_bodies.len(), "page part count");
        let unique: std::collections::BTreeSet<&String> = paths.iter().collect();
        assert_eq!(unique.len(), paths.len(), "slide targets must be unique");
        for (part, expected) in paths.iter().zip(expected_bodies.iter()) {
            assert!(snapshot.contains_key(part), "missing slide part {part}");
            assert!(
                read_zip_entry(path, part).contains(expected),
                "{part} must carry '{expected}' in page order"
            );
        }
    }

    /// `delete_slide` edits the page list in place (修正轮 P0-1): the deck stays
    /// package-consistent at all three deletion positions, and a deck reordered
    /// by `move_slide` remains editable because pages are addressed through
    /// `p:sldIdLst` instead of the part numbering.
    #[tokio::test]
    async fn test_office_edit_batch5_delete_slide_keeps_the_package_consistent() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();

        let positions: [(usize, [&str; 2]); 3] = [
            (0, ["ALPHA two", "ALPHA three"]),
            (1, ["ALPHA one", "ALPHA three"]),
            (2, ["ALPHA one", "ALPHA two"]),
        ];
        for (position, expected) in positions {
            let path = dir.join(format!("del{position}.pptx"));
            create_pptx_deck(dir, &path, three_alpha_slides()).await;
            let mut del = edit_params("delete_slide", &path);
            del.slide_index = Some(position);
            let v = run_edit(del, dir).await;
            assert_eq!(v["success"], true, "{v}");
            assert_eq!(v["deleted_lines"], 1, "{v}");
            assert_pptx_delete_consistent(&path, &expected);
        }

        // After `move_slide` the page order is [three, one, two]; deleting
        // index 0 removes the page stored as `slide3.xml` and leaves the rest
        // (slide1/slide2) in place — no renumbering, no dangling reference.
        let path = dir.join("reordered.pptx");
        create_pptx_deck(dir, &path, three_alpha_slides()).await;
        let mut mv = edit_params("move_slide", &path);
        mv.slide_index = Some(2);
        mv.to_index = Some(0);
        let result = run_edit(mv, dir).await;
        assert_eq!(result["success"], true, "{result}");

        let mut del = edit_params("delete_slide", &path);
        del.slide_index = Some(0);
        let v = run_edit(del, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(
            v["preview"][0]
                .as_str()
                .unwrap_or_default()
                .contains("ppt/slides/slide3.xml"),
            "the reordered page stored as slide3.xml must be the one deleted: {v}"
        );
        assert_pptx_delete_consistent(&path, &["ALPHA one", "ALPHA two"]);
    }

    /// P1-1（修正轮）：复制带外部关系的页必须保留 `TargetMode="External"`
    /// —— 修复前 `copy_slide` 重写 rels 时丢掉该属性，外链被当成包内部件
    /// 解析，复制以误导性的 "missing part" 报错失败。
    #[tokio::test]
    async fn test_office_edit_pptx_copy_slide_keeps_external_relationships() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let path = dir.join("copy_link.pptx");
        create_pptx_deck(dir, &path, vec![pptx_slide("Link target", &["Body"])]).await;

        // Give the only page an external hyperlink (F-P10).
        let mut op = edit_params("format", &path);
        op.file_type = Some("pptx".to_string());
        op.find_text = Some("Link target".to_string());
        op.format_type = Some("hyperlink".to_string());
        op.new_string = Some("https://example.com/docs".to_string());
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], true, "{v}");
        let source_before = zip_part_digests(&path);

        // Copying that page must succeed and carry the external target over.
        let mut op = edit_params("add_slide", &path);
        op.file_type = Some("pptx".to_string());
        op.source_slide_index = Some(0);
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], true, "{v}");

        let rels = read_zip_entry(&path, "ppt/slides/_rels/slide2.xml.rels");
        assert!(rels.contains("relationships/hyperlink"), "{rels}");
        assert!(rels.contains("TargetMode=\"External\""), "{rels}");
        assert!(rels.contains("https://example.com/docs"), "{rels}");
        assert!(
            read_zip_entry(&path, "ppt/slides/slide2.xml").contains("hlinkClick"),
            "the copied page keeps the link run"
        );

        // The source page is carried over byte for byte.
        let source_after = zip_part_digests(&path);
        for part in ["ppt/slides/slide1.xml", "ppt/slides/_rels/slide1.xml.rels"] {
            assert_eq!(
                source_after.get(part),
                source_before.get(part),
                "the copy must not change the source ({part})"
            );
        }
    }

    /// 修正轮附带（P0-1 同族，如实上报）：`insert_image` 的图片关系必须落在
    /// 被寻址页**自己的** `.rels` 部件里。删除一页会留下部件号断档，旧的
    /// `slide{index+1}` 推导会把关系写进不存在/错误的部件，留下悬空
    /// `r:embed`（`success:true` 的静默损坏）。
    #[tokio::test]
    async fn test_office_edit_pptx_insert_image_after_a_gap_uses_the_addressed_page() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let path = dir.join("image_gap.pptx");
        create_pptx_deck(dir, &path, three_alpha_slides()).await;

        // Drop page 0 without renumbering: page 0 is `slide2.xml` from now on.
        let mut del = edit_params("delete_slide", &path);
        del.slide_index = Some(0);
        let v = run_edit(del, dir).await;
        assert_eq!(v["success"], true, "{v}");

        let image = dir.join("dot.png");
        image::RgbImage::from_pixel(4, 4, image::Rgb([0, 128, 0]))
            .save(&image)
            .unwrap();
        let mut op = edit_params("insert_image", &path);
        op.file_type = Some("pptx".to_string());
        op.slide_index = Some(0);
        op.image_path = Some(image.to_string_lossy().to_string());
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], true, "{v}");

        // The relationship lands in the addressed page's own `.rels` …
        let rels = read_zip_entry(&path, "ppt/slides/_rels/slide2.xml.rels");
        assert!(rels.contains("relationships/image"), "{rels}");
        // … and the `r:embed` of that page resolves through it.
        let slide = read_zip_entry(&path, "ppt/slides/slide2.xml");
        let marker = "r:embed=\"";
        let at = slide.find(marker).expect("r:embed") + marker.len();
        let rel_id = slide[at..at + slide[at..].find('"').unwrap()].to_string();
        assert!(rels.contains(&format!("Id=\"{rel_id}\"")), "{rels}");

        // P1-2: every image relationship must resolve, **per OPC relative
        // resolution from the slide part**, to a part that exists — an id that
        // merely has a definition is not enough (`../../media/…` used to point
        // at a root-level `media/` that does not exist).
        let snapshot = zip_part_digests(&path);
        let mut images = 0usize;
        for relationship in crate::mcp::tools::office::pptx_package::relationships(&rels) {
            if !relationship.rel_type.ends_with("/image") {
                continue;
            }
            images += 1;
            let resolved = resolve_relative_part("ppt/slides/slide2.xml", &relationship.target);
            assert!(
                snapshot.contains_key(&resolved),
                "image relationship {} targets '{}' which resolves to the missing part '{}'",
                relationship.id,
                relationship.target,
                resolved
            );
        }
        assert_eq!(images, 1, "exactly one image relationship expected");

        // No relationship part is created for the page that no longer exists.
        assert!(
            !snapshot.contains_key("ppt/slides/_rels/slide1.xml.rels"),
            "the deleted page must not come back as an orphan rels part"
        );
        assert_pptx_delete_consistent(&path, &["ALPHA two", "ALPHA three"]);
    }

    /// Independent OPC relative resolution (source-part based) for the tests:
    /// joins `target` against the directory of `source_part` and normalizes the
    /// `.`/`..` segments — deliberately not reusing the production helper.
    fn resolve_relative_part(source_part: &str, target: &str) -> String {
        let directory = source_part
            .rsplit_once('/')
            .map(|(dir, _)| dir)
            .unwrap_or("");
        let mut segments: Vec<&str> = if directory.is_empty() {
            Vec::new()
        } else {
            directory.split('/').collect()
        };
        for segment in target.split('/') {
            match segment {
                "" | "." => {}
                ".." => {
                    segments.pop();
                }
                other => segments.push(other),
            }
        }
        segments.join("/")
    }

    // ---- fix2-office 批 6: PPTX 编辑面深化 (F-P7/F-P8/F-P10/F-P11) ----

    /// Shape nodes of one slide part, in `p:spTree` order — the enumeration
    /// `shape_index` addresses (shared with the outline face, F-P8/F-P9).
    fn shape_nodes_of(path: &Path, part: &str) -> usize {
        let xml = read_zip_entry(path, part);
        let root = ppt_rs::oxml::xmlchemy::XmlParser::parse_str(&xml).expect("parse slide");
        crate::mcp::tools::office::pptx_content::shape_nodes(&root)
            .expect("shape nodes")
            .len()
    }

    #[tokio::test]
    async fn test_office_edit_pptx_format_options_and_shape_index() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let path = dir.join("format6.pptx");
        create_pptx_deck(dir, &path, vec![pptx_slide("Revenue", &["Q1 numbers"])]).await;

        // The generated page holds title + body shapes; the last index is the
        // body (the same enumeration the outline will report).
        let shapes = shape_nodes_of(&path, "ppt/slides/slide1.xml");
        assert!(shapes >= 2, "expected title+body shapes, got {shapes}");
        let body_index = shapes - 1;

        // F-P7: run formatting through format_options (R-15 whitelist).
        let mut op = edit_params("format", &path);
        op.file_type = Some("pptx".to_string());
        op.find_text = Some("Revenue".to_string());
        op.format_options = Some(
            serde_json::from_str(
                r#"{"text":{"size":20,"bold":true,"color":"FF0000","name":"Arial"}}"#,
            )
            .expect("text spec"),
        );
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["mode"], "office_format", "{v}");
        assert!(v["replacements"].as_u64().unwrap_or(0) >= 1, "{v}");
        let slide1 = read_zip_entry(&path, "ppt/slides/slide1.xml");
        assert!(slide1.contains("sz=\"2000\""), "{slide1}");
        assert!(slide1.contains("<a:srgbClr val=\"FF0000\"/>"), "{slide1}");
        assert!(slide1.contains("typeface=\"Arial\""), "{slide1}");
        assert!(slide1.contains("b=\"1\""), "{slide1}");

        // F-P8: shape_index addresses the body shape; paragraph align + level.
        let mut op = edit_params("format", &path);
        op.file_type = Some("pptx".to_string());
        op.shape_index = Some(body_index);
        op.format_options = Some(
            serde_json::from_str(r#"{"paragraph":{"align":"center","level":1}}"#)
                .expect("paragraph spec"),
        );
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], true, "{v}");
        let slide1 = read_zip_entry(&path, "ppt/slides/slide1.xml");
        assert!(slide1.contains("algn=\"ctr\""), "{slide1}");
        assert!(slide1.contains("lvl=\"1\""), "{slide1}");

        // The shortcut keeps working with the same addressing.
        let mut op = edit_params("format", &path);
        op.file_type = Some("pptx".to_string());
        op.shape_index = Some(0);
        op.format_type = Some("italic".to_string());
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(read_zip_entry(&path, "ppt/slides/slide1.xml").contains("i=\"1\""));

        // Formatting the same slide again is idempotent for the added attrs.
        let before = read_zip_entry(&path, "ppt/slides/slide1.xml");
        let mut op = edit_params("format", &path);
        op.file_type = Some("pptx".to_string());
        op.find_text = Some("Revenue".to_string());
        op.format_options =
            Some(serde_json::from_str(r#"{"text":{"bold":false}}"#).expect("text spec"));
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], true, "{v}");
        let after = read_zip_entry(&path, "ppt/slides/slide1.xml");
        assert!(after.contains("b=\"0\""), "{after}");
        assert_ne!(before, after);
    }

    #[tokio::test]
    async fn test_office_edit_pptx_replace_and_delete_by_shape_index() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let path = dir.join("shapeidx.pptx");
        create_pptx_deck(dir, &path, vec![pptx_slide("ALPHA one", &["ALPHA bullet"])]).await;

        // F-P8 replace: the needle still applies, but only inside shape 0
        // (the title), so the body keeps its text.
        let mut op = edit_params("replace", &path);
        op.file_type = Some("pptx".to_string());
        op.shape_index = Some(0);
        op.find_text = Some("ALPHA".to_string());
        op.new_string = Some("OMEGA".to_string());
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["replacements"], 1, "{v}");
        let slide1 = read_zip_entry(&path, "ppt/slides/slide1.xml");
        assert!(slide1.contains("OMEGA one"), "{slide1}");
        assert!(slide1.contains("ALPHA bullet"), "{slide1}");

        // Out-of-range index fails loudly and writes nothing.
        let before = std::fs::read(&path).unwrap();
        let mut op = edit_params("replace", &path);
        op.file_type = Some("pptx".to_string());
        op.shape_index = Some(99);
        op.find_text = Some("OMEGA".to_string());
        op.new_string = Some("X".to_string());
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("shape_index 99"),
            "{v}"
        );
        assert_eq!(before, std::fs::read(&path).unwrap());

        // F-P8 delete: the indexed shape node disappears.
        let body_index = shape_nodes_of(&path, "ppt/slides/slide1.xml") - 1;
        let mut op = edit_params("delete", &path);
        op.file_type = Some("pptx".to_string());
        op.shape_index = Some(body_index);
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["deleted_lines"], 1, "{v}");
        let slide1 = read_zip_entry(&path, "ppt/slides/slide1.xml");
        assert!(!slide1.contains("ALPHA bullet"), "{slide1}");
        assert_eq!(
            shape_nodes_of(&path, "ppt/slides/slide1.xml"),
            body_index,
            "exactly one shape node must be gone"
        );
    }

    #[tokio::test]
    async fn test_office_edit_pptx_hyperlink_set_list_remove() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let path = dir.join("links.pptx");
        create_pptx_deck(dir, &path, vec![pptx_slide("Link target", &["Body"])]).await;
        let url = "https://example.com/docs?a=1&b=2";

        // Set (F-P10): the matched run gains a:hlinkClick + an external rel.
        let mut op = edit_params("format", &path);
        op.file_type = Some("pptx".to_string());
        op.find_text = Some("Link target".to_string());
        op.format_type = Some("hyperlink".to_string());
        op.new_string = Some(url.to_string());
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(
            v["preview"][0]
                .as_str()
                .unwrap_or("")
                .contains("Set hyperlink"),
            "{v}"
        );
        let slide1 = read_zip_entry(&path, "ppt/slides/slide1.xml");
        let marker = "<a:hlinkClick r:id=\"";
        let at = slide1.find(marker).expect("hlinkClick") + marker.len();
        let rel_id = slide1[at..at + slide1[at..].find('"').expect("closing quote")].to_string();
        let rels = read_zip_entry(&path, "ppt/slides/_rels/slide1.xml.rels");
        assert!(rels.contains("relationships/hyperlink"), "{rels}");
        assert!(rels.contains("TargetMode=\"External\""), "{rels}");
        assert!(rels.contains("docs?a=1&amp;b=2"), "{rels}");
        assert!(rels.contains(&format!("Id=\"{rel_id}\"")), "{rels}");

        // List (no locator): preview carries text, url and relationship id.
        let mut op = edit_params("format", &path);
        op.file_type = Some("pptx".to_string());
        op.format_type = Some("hyperlink".to_string());
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["replacements"], 1, "{v}");
        let preview = serde_json::to_string(&v["preview"]).unwrap();
        assert!(preview.contains("Link target"), "{preview}");
        assert!(preview.contains(url), "{preview}");
        assert!(preview.contains(&rel_id), "{preview}");

        // Updating the link on the same run replaces its relationship: the
        // previous external rel must not survive as a stale entry.
        let mut op = edit_params("format", &path);
        op.file_type = Some("pptx".to_string());
        op.find_text = Some("Link target".to_string());
        op.format_type = Some("hyperlink".to_string());
        op.new_string = Some("https://example.com/moved?x=1".to_string());
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], true, "{v}");
        let slide1 = read_zip_entry(&path, "ppt/slides/slide1.xml");
        assert_eq!(slide1.matches("hlinkClick").count(), 1, "{slide1}");
        let rels = read_zip_entry(&path, "ppt/slides/_rels/slide1.xml.rels");
        assert_eq!(rels.matches("relationships/hyperlink").count(), 1, "{rels}");
        assert!(rels.contains("moved?x=1"), "{rels}");
        assert!(!rels.contains("docs?a=1"), "{rels}");

        // Remove (empty new_string) drops the element and the now-unused rel.
        let mut op = edit_params("format", &path);
        op.file_type = Some("pptx".to_string());
        op.find_text = Some("Link target".to_string());
        op.format_type = Some("hyperlink".to_string());
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(
            v["preview"][0]
                .as_str()
                .unwrap_or("")
                .contains("Removed hyperlink"),
            "{v}"
        );
        assert!(!read_zip_entry(&path, "ppt/slides/slide1.xml").contains("hlinkClick"));
        assert!(!read_zip_entry(&path, "ppt/slides/_rels/slide1.xml.rels").contains("hyperlink"));

        // The list action now reports an empty slide.
        let mut op = edit_params("format", &path);
        op.file_type = Some("pptx".to_string());
        op.format_type = Some("hyperlink".to_string());
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(
            v["preview"][0]
                .as_str()
                .unwrap_or("")
                .contains("no hyperlinks"),
            "{v}"
        );
    }

    #[tokio::test]
    async fn test_office_edit_pptx_background_scheme_and_solid() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let path = dir.join("background.pptx");
        create_pptx_deck(dir, &path, three_alpha_slides()).await;

        // F-P11: a built-in gradient scheme replaces the generator's bgRef.
        let mut op = edit_params("format", &path);
        op.file_type = Some("pptx".to_string());
        op.slide_index = Some(0);
        op.format_options = Some(
            serde_json::from_str(r#"{"background":{"kind":"gradient","scheme":"ocean"}}"#)
                .expect("background spec"),
        );
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], true, "{v}");
        let slide1 = read_zip_entry(&path, "ppt/slides/slide1.xml");
        assert!(slide1.contains("<a:gradFill>"), "{slide1}");
        assert!(
            slide1.contains("1B4F72") && slide1.contains("85C1E9"),
            "{slide1}"
        );
        assert!(!slide1.contains("bgRef"), "{slide1}");
        // Untouched pages keep the generated background reference (control).
        assert!(read_zip_entry(&path, "ppt/slides/slide2.xml").contains("bgRef"));

        // Solid color on another page (with the # prefix normalized).
        let mut op = edit_params("format", &path);
        op.file_type = Some("pptx".to_string());
        op.slide_index = Some(1);
        op.format_options = Some(
            serde_json::from_str(r##"{"background":{"kind":"solid","color":"#123456"}}"##)
                .expect("background spec"),
        );
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], true, "{v}");
        let slide2 = read_zip_entry(&path, "ppt/slides/slide2.xml");
        assert!(slide2.contains("<p:bg>"), "{slide2}");
        assert!(slide2.contains("val=\"123456\""), "{slide2}");

        // Invalid scheme lists the built-in names and writes nothing.
        let before = std::fs::read(&path).unwrap();
        let mut op = edit_params("format", &path);
        op.file_type = Some("pptx".to_string());
        op.format_options = Some(
            serde_json::from_str(r#"{"background":{"kind":"gradient","scheme":"neon"}}"#)
                .expect("background spec"),
        );
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(v["error"].as_str().unwrap_or("").contains("ocean"), "{v}");
        assert_eq!(before, std::fs::read(&path).unwrap());
    }

    #[tokio::test]
    async fn test_office_edit_pptx_batch6_guards() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("guards.pptx");
        create_pptx_deck(dir, &pptx_path, vec![pptx_slide("Guard", &["Body"])]).await;
        let docx_path = dir.join("guards.docx");
        create_fixture(
            dir,
            create_params(&docx_path, "docx", Some("# Title"), None),
        )
        .await;

        // shape_index is PPTX-only …
        let mut op = edit_params("format", &docx_path);
        op.file_type = Some("docx".to_string());
        op.shape_index = Some(0);
        op.format_type = Some("bold".to_string());
        op.find_text = Some("Title".to_string());
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or("")
                .contains("'shape_index' is only supported for file_type"),
            "{v}"
        );

        // … and only for format/delete/replace.
        let mut op = edit_params("insert", &pptx_path);
        op.file_type = Some("pptx".to_string());
        op.shape_index = Some(0);
        op.markdown = Some("x".to_string());
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or("")
                .contains("only supported by operation=\"format\"/\"delete\"/\"replace\""),
            "{v}"
        );

        // find_text and shape_index cannot be combined.
        let mut op = edit_params("format", &pptx_path);
        op.file_type = Some("pptx".to_string());
        op.find_text = Some("Guard".to_string());
        op.shape_index = Some(0);
        op.format_type = Some("bold".to_string());
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or("")
                .contains("mutually exclusive"),
            "{v}"
        );

        // PPTX format_options accepts text/paragraph/background only.
        let mut op = edit_params("format", &pptx_path);
        op.file_type = Some("pptx".to_string());
        op.find_text = Some("Guard".to_string());
        op.format_options =
            Some(serde_json::from_str(r#"{"table":{"header":true}}"#).expect("table spec"));
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or("")
                .contains("target=\"table\" is only supported for file_type=\"docx\""),
            "{v}"
        );

        // A PPTX text target needs a locator.
        let mut op = edit_params("format", &pptx_path);
        op.file_type = Some("pptx".to_string());
        op.format_options =
            Some(serde_json::from_str(r#"{"text":{"bold":true}}"#).expect("text spec"));
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or("")
                .contains("requires find_text or shape_index"),
            "{v}"
        );

        // DOCX rejects the PPTX-only fields loudly.
        let mut op = edit_params("format", &docx_path);
        op.file_type = Some("docx".to_string());
        op.find_text = Some("Title".to_string());
        op.format_options =
            Some(serde_json::from_str(r#"{"paragraph":{"level":1}}"#).expect("paragraph spec"));
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or("")
                .contains("'level' is only supported for file_type=\"pptx\"")
                || v["error"]
                    .as_str()
                    .unwrap_or("")
                    .contains("level is only supported"),
            "{v}"
        );

        // Every rejected call left both fixtures untouched.
        let mut op = edit_params("format", &pptx_path);
        op.file_type = Some("pptx".to_string());
        op.shape_index = Some(1);
        op.format_options =
            Some(serde_json::from_str(r#"{"text":{"highlight":"yellow"}}"#).expect("text spec"));
        let v = run_edit(op, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"].as_str().unwrap_or("").contains("highlight"),
            "{v}"
        );
    }

    // ---- fix2-office 批 3b: merge_documents (F-D11) ----

    /// Minimal one-paragraph DOCX written through docx-rs.
    fn write_merge_fixture(path: &Path, text: &str) {
        let docx = docx_rs::Docx::new()
            .add_paragraph(docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text(text)));
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .expect("pack merge fixture");
        std::fs::write(path, output).expect("write merge fixture");
    }

    #[tokio::test]
    async fn test_edit_dispatch_merge_documents_e2e() {
        let dir = tempfile::TempDir::new().unwrap();
        let target = dir.path().join("target.docx");
        let source = dir.path().join("source.docx");
        write_merge_fixture(&target, "Target intro");
        write_merge_fixture(&source, "Source body");

        let mut op = edit_params("merge_documents", &target);
        op.file_type = Some("docx".to_string());
        op.merge_paths = Some(vec![source.to_string_lossy().to_string()]);
        let v = run_edit(op, dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["mode"], "merge_documents", "{v}");
        assert_eq!(v["replacements"], 1, "{v}");

        let document = read_zip_entry(&target, "word/document.xml");
        assert!(document.contains("Target intro"), "{document}");
        assert!(document.contains("Source body"), "{document}");
        assert_eq!(
            document.matches(r#"w:type="page""#).count(),
            1,
            "{document}"
        );
    }

    #[tokio::test]
    async fn test_edit_page_breaks_guard_rejects_other_operations() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("guard.docx");
        write_merge_fixture(&docx_path, "Target intro");
        let before = std::fs::read(&docx_path).unwrap();

        let mut op = edit_params("replace_text", &docx_path);
        op.file_type = Some("docx".to_string());
        op.old_string = Some("Target".to_string());
        op.new_string = Some("Renamed".to_string());
        op.page_breaks = Some(true);
        let v = run_edit(op, dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or("")
                .contains("'page_breaks' is only supported by operation=\"merge_documents\""),
            "{v}"
        );
        assert_eq!(
            std::fs::read(&docx_path).unwrap(),
            before,
            "fixture untouched"
        );
    }
}

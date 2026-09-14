//! Office edit face: `operation=insert|replace|replace_text|...` dispatch.
//!
//! The DOCX/PPTX/PDF implementations were migrated from the Edit tool's
//! `office_*`/`pdf_*` modes (D-16/D-17); the XLSX `replace_text`/`set_cell`
//! operations keep the rebuild-based (lossy) approach of the old
//! `edit_xlsx_string`.

use super::read::{check_office_uncompressed_size, MAX_OFFICE_UNCOMPRESSED_SIZE};
use super::{
    blocks_provided, docx_content, edit_docx, edit_pdf, edit_pptx, pptx_content,
    properties_provided, FormatTarget, OfficeParams,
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
    "pdf_rotate_page",
    "pdf_insert_page",
    "pdf_move_page",
    "pdf_extract_pages",
    "merge_documents",
    "set_properties",
    "set_chart_data",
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
    // r6-office-23 (F-O2): `paragraph_index` is the DOCX index anchor of
    // insert/replace/delete and the `format` alias of
    // target_ref.paragraph_index; everywhere else it would be silently
    // ignored.
    if params.paragraph_index.is_some()
        && !matches!(
            operation.as_str(),
            "insert" | "replace" | "delete" | "format"
        )
    {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'paragraph_index' is only supported by operation=\"insert\"/\"replace\"/\"delete\"/\"format\" (got \"{}\").",
                operation
            ),
        );
    }
    // The index anchor and the text anchor never mix: giving both would make
    // the anchor silent (the index wins only by convention).
    if params.paragraph_index.is_some()
        && matches!(operation.as_str(), "insert" | "replace" | "delete")
        && docx_content::non_empty(params.find_text.as_deref()).is_some()
    {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'paragraph_index' and 'find_text' are mutually exclusive for operation=\"{}\": the index addresses the N-th top-level paragraph directly.",
                operation
            ),
        );
    }
    if operation == "delete" && params.paragraph_index.is_some() && params.element_type.is_some() {
        return edit_error(
            &params.path,
            mode,
            "'element_type' is only used by the find_text path of operation=\"delete\"."
                .to_string(),
        );
    }
    // The block locations describe a text-anchored span; the index anchor
    // already names one paragraph.
    if params.paragraph_index.is_some()
        && matches!(operation.as_str(), "replace" | "delete")
        && matches!(
            params.location.as_deref(),
            Some("block_below" | "block_between")
        )
    {
        return edit_error(
            &params.path,
            mode,
            "location=\"block_below\"/\"block_between\" is not supported with paragraph_index: the index names the paragraph directly."
                .to_string(),
        );
    }
    // D04: the slide title/content belong to `add_slide`; every other
    // operation receiving them fails loudly instead of dropping them.
    if (params.title.is_some() || params.content.is_some())
        && operation != "add_slide"
    {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'title'/'content' are only supported by operation=\"add_slide\" (got \"{}\"); use the per-slide 'slides[].title'/'.content' of operation=\"create\".",
                operation
            ),
        );
    }
    // r6-office-23 (F-O3): `placement` is the PPTX insertion geometry — any
    // other operation receiving it fails loudly (fix2 guard convention).
    if params.placement.is_some() && !matches!(operation.as_str(), "insert_image" | "insert_table")
    {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'placement' is only supported by operation=\"insert_image\"/\"insert_table\" (got \"{}\").",
                operation
            ),
        );
    }
    // r6-office-23 (P2-1): the top-level cell selectors are consumed by
    // `set_cell` (docx/xlsx) and by `format` cell addressing (the
    // target_ref.row_index/col_index fallback); any other operation receiving
    // them fails loudly instead of ignoring them silently.
    if (params.row_index.is_some() || params.col_index.is_some())
        && !matches!(operation.as_str(), "set_cell" | "format")
    {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'row_index'/'col_index' are only supported by operation=\"set_cell\" and operation=\"format\" (got \"{}\").",
                operation
            ),
        );
    }
    // fix2-office 批 6 (F-P8): `shape_index` addresses one shape of a slide —
    // it is only meaningful for the three locator-driven operations and only
    // for PPTX (the file-type half is checked at dispatch).
    if params.shape_index.is_some()
        && !matches!(
            operation.as_str(),
            "format" | "delete" | "replace" | "set_chart_data"
        )
    {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'shape_index' is only supported by operation=\"format\"/\"delete\"/\"replace\"/\"set_chart_data\" (got \"{}\").",
                operation
            ),
        );
    }
    if operation == "format" {
        if let Err(e) = validate_format_options(params) {
            return edit_error(&params.path, mode, e);
        }
    }
    // r6-office-56 (F-O7): `chart_data` addresses one existing PPTX chart —
    // any other operation receiving it would silently ignore the new data.
    if params.chart_data.is_some() && operation != "set_chart_data" {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'chart_data' is only supported by operation=\"set_chart_data\" (got \"{}\").",
                operation
            ),
        );
    }
    // r6-office-56 (F-O11): the search matcher parameters belong to the read
    // face (`read_mode=\"search\"`).
    for (name, provided) in [
        ("match_case", params.match_case.is_some()),
        ("whole_word", params.whole_word.is_some()),
    ] {
        if provided {
            return edit_error(
                &params.path,
                mode,
                format!(
                    "'{}' is only supported by operation=\"read\" with read_mode=\"search\" (got operation \"{}\").",
                    name, operation
                ),
            );
        }
    }
    // r6-office-56 (F-O14): `location="placeholder"` addresses a `p:ph` shape
    // of a PPTX page (insert only; the DOCX face has no placeholders), and the
    // placeholder selector is the only `element_type` use of operation="insert".
    if params.location.as_deref() == Some("placeholder") {
        if operation != "insert" {
            return edit_error(
                &params.path,
                mode,
                format!(
                    "location=\"placeholder\" is only supported by operation=\"insert\" (got \"{}\").",
                    operation
                ),
            );
        }
        if detect_edit_format(params).as_deref() != Some("pptx") {
            return edit_error(
                &params.path,
                mode,
                "location=\"placeholder\" is only supported for file_type=\"pptx\".".to_string(),
            );
        }
        if docx_content::non_empty(params.element_type.as_deref()).is_none() {
            return edit_error(
                &params.path,
                mode,
                "element_type is required for location=\"placeholder\": pass a placeholder type (title | body | ctrTitle | subTitle | obj | …) or idx=<n>."
                    .to_string(),
            );
        }
    } else if params.element_type.is_some() && operation == "insert" {
        return edit_error(
            &params.path,
            mode,
            "'element_type' is only used by operation=\"delete\" (find_text path) or by operation=\"insert\" with location=\"placeholder\"."
                .to_string(),
        );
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
    if params.to_index.is_some() && !matches!(operation.as_str(), "move_slide" | "pdf_move_page") {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'to_index' is only supported by operation=\"move_slide\"/\"pdf_move_page\" (got \"{}\").",
                operation
            ),
        );
    }
    // r6-pdf-a: the PDF encryption / page-structure parameters are
    // operation-scoped too (plan §2.1); `password` additionally covers
    // `set_properties` on a PDF and `read` with file_type=pdf (the read face
    // checks its own half).
    if params.password.is_some() {
        let fmt = detect_edit_format(params);
        let pdf_scope = operation.starts_with("pdf_")
            || (operation == "set_properties" && fmt.as_deref() == Some("pdf"));
        if !pdf_scope {
            return edit_error(
                &params.path,
                mode,
                format!(
                    "'password' is only supported by PDF operations (read with file_type=\"pdf\", pdf_* operations, and set_properties on a PDF; got \"{}\").",
                    operation
                ),
            );
        }
    }
    if params.rotation.is_some() && operation != "pdf_rotate_page" {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'rotation' is only supported by operation=\"pdf_rotate_page\" (got \"{}\").",
                operation
            ),
        );
    }
    if operation == "pdf_rotate_page" && params.rotation.is_none() {
        return edit_error(
            &params.path,
            mode,
            "'rotation' is required for operation=\"pdf_rotate_page\".".to_string(),
        );
    }
    // `page_index` serves the existing single-page operations; the new page
    // operations use it for the target/insertion position, and
    // `pdf_extract_pages` takes only `page_indices`.
    if params.page_index.is_some()
        && !matches!(
            operation.as_str(),
            "pdf_rotate_page"
                | "pdf_insert_page"
                | "pdf_delete_page"
                | "pdf_insert_image"
                | "pdf_insert_text"
                | "pdf_replace_text"
                | "pdf_move_page"
        )
    {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'page_index' is only supported by the single-page PDF operations (got \"{}\"); operation=\"pdf_extract_pages\" uses 'page_indices'.",
                operation
            ),
        );
    }
    if params.page_indices.is_some()
        && !matches!(
            operation.as_str(),
            "pdf_extract_pages" | "pdf_delete_page" | "pdf_move_page"
        )
    {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'page_indices' is only supported by operation=\"pdf_extract_pages\"/\"pdf_delete_page\"/\"pdf_move_page\" (got \"{}\").",
                operation
            ),
        );
    }
    if params.output_path.is_some() && operation != "pdf_extract_pages" {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'output_path' is only supported by operation=\"pdf_extract_pages\" (got \"{}\").",
                operation
            ),
        );
    }
    if params.output_dir.is_some() && operation != "pdf_extract_pages" {
        return edit_error(
            &params.path,
            mode,
            format!(
                "'output_dir' is only supported by operation=\"pdf_extract_pages\" (got \"{}\").",
                operation
            ),
        );
    }
    // r6-pdf-cd: the `pdf_insert_text` placement/font parameters are scoped to
    // that operation (plan §2.1); the field-level value checks (colour syntax,
    // positive font size, font file) run inside the operation itself.
    for (name, provided) in [
        ("position_x", params.position_x.is_some()),
        ("position_y", params.position_y.is_some()),
        ("font_size", params.font_size.is_some()),
        ("color", params.color.is_some()),
        ("font_file", params.font_file.is_some()),
    ] {
        if provided && operation != "pdf_insert_text" {
            return edit_error(
                &params.path,
                mode,
                format!(
                    "'{}' is only supported by operation=\"pdf_insert_text\" (got \"{}\").",
                    name, operation
                ),
            );
        }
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
        // r6-office-56 (F-O7): data replacement of one existing chart.
        "set_chart_data" => match fmt.as_str() {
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
                format!("set_chart_data is only supported for PPTX, not {}", other),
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

    // fix2-office 批 6 (F-P7/F-P11) + r6-office-23 (F-O4b): the PPTX face
    // knows text/paragraph/table/background; text/paragraph are located by
    // find_text or shape_index and write the R-15 whitelist (`sz`/`b`/`i`/
    // `u`/`strike`/`solidFill`/`latin`/`algn`/`lvl`); a table is addressed by
    // table_index plus the optional row_index/col_index cell selectors. The
    // DOCX paragraph addressing model (target_ref.paragraph_index/char_range,
    // occurrence) does not apply.
    if pptx {
        if !matches!(
            target,
            FormatTarget::Text
                | FormatTarget::Paragraph
                | FormatTarget::Table
                | FormatTarget::Background
        ) {
            return Err(format!(
                "target=\"{}\" is only supported for file_type=\"docx\".",
                name
            ));
        }
        if params.paragraph_index.is_some() {
            return Err("'paragraph_index' is only supported for file_type=\"docx\".".to_string());
        }
        match (target, refs) {
            (FormatTarget::Table, Some(refs)) => {
                if refs.paragraph_index.is_some() || refs.char_range.is_some() {
                    return Err(
                        "format_options.target_ref.paragraph_index/char_range are only supported for file_type=\"docx\": PPTX tables address cells with table_index/row_index/col_index."
                            .to_string(),
                    );
                }
            }
            (FormatTarget::Table, None) => {}
            (_, Some(_)) => {
                return Err(
                    "format_options.target_ref is not supported for file_type=\"pptx\" outside target=\"table\": use find_text or shape_index."
                        .to_string(),
                );
            }
            (_, None) => {}
        }
        if params.occurrence.is_some() {
            return Err("'occurrence' is not supported for file_type=\"pptx\".".to_string());
        }
        let has_find_text = docx_content::non_empty(params.find_text.as_deref()).is_some();
        let has_shape_index = params.shape_index.is_some();
        let has_row_col = params.row_index.is_some() || params.col_index.is_some();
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
                if has_row_col {
                    return Err(
                        "'row_index'/'col_index' are only used by target=\"table\" (cell addressing): text/paragraph formatting addresses shapes."
                            .to_string(),
                    );
                }
            }
            FormatTarget::Table => {
                if has_find_text || has_shape_index {
                    return Err(
                        "find_text/shape_index are not used by target=\"table\": address the table with table_index/row_index/col_index."
                            .to_string(),
                    );
                }
            }
            FormatTarget::Background if has_find_text || has_shape_index => {
                return Err(
                    "find_text/shape_index are not used by target=\"background\": the background belongs to the whole slide (slide_index)."
                        .to_string(),
                );
            }
            FormatTarget::Background if has_row_col => {
                return Err(
                    "'row_index'/'col_index' are only used by target=\"table\" (cell addressing)."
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
    // r6-office-23 (F-O2/D-3): the paragraph anchor has two spellings — the
    // top-level alias and `target_ref.paragraph_index` — which must agree.
    let paragraph_index = super::resolve_paragraph_index(params)?;
    let refs_row_col =
        refs.is_some_and(|refs| refs.row_index.is_some() || refs.col_index.is_some());
    let has_row_col = params.row_index.is_some() || params.col_index.is_some() || refs_row_col;
    match target {
        FormatTarget::Text | FormatTarget::Paragraph => {
            // `table_index` names a table, also when row_index/col_index scope
            // the call to one of its cells.
            if refs.is_some_and(|refs| refs.table_index.is_some()) && !has_row_col {
                return Err(
                    "format_options.target_ref.table_index applies to target=\"table\" (or to cell addressing with row_index/col_index)."
                        .to_string(),
                );
            }
            if target == FormatTarget::Paragraph && has_row_col {
                return Err(
                    "target=\"paragraph\" does not use row_index/col_index: paragraph formatting addresses the document's top-level paragraphs."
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
                // r6-office-23: the cell scope addresses a whole cell (its
                // paragraphs), which a character range cannot express.
                if has_row_col {
                    return Err(
                        "format_options.target_ref.char_range is not supported together with row_index/col_index: the range applies to exactly one paragraph."
                            .to_string(),
                    );
                }
            }
            let has_paragraph_index = paragraph_index.is_some();
            let has_find_text = docx_content::non_empty(params.find_text.as_deref()).is_some();
            if has_paragraph_index && has_find_text {
                return Err(format!(
                    "target=\"{}\" accepts either find_text or format_options.target_ref.paragraph_index, not both.",
                    name
                ));
            }
            if has_paragraph_index && has_row_col {
                return Err(format!(
                    "target=\"{}\" accepts either a paragraph anchor (paragraph_index) or row_index/col_index (cell scope), not both.",
                    name
                ));
            }
            if !has_paragraph_index && !has_find_text && !has_row_col {
                return Err(format!(
                    "target=\"{}\" requires find_text or format_options.target_ref.paragraph_index (or row_index/col_index to scope the call to one cell).",
                    name
                ));
            }
        }
        FormatTarget::Table => {
            if refs.is_some_and(|refs| refs.paragraph_index.is_some() || refs.char_range.is_some())
            {
                return Err(
                    "target=\"table\" accepts only format_options.target_ref.table_index/row_index/col_index."
                        .to_string(),
                );
            }
            if paragraph_index.is_some() {
                return Err(
                    "target=\"table\" does not use paragraph_index: row_index/col_index address a cell of the table."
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
            if paragraph_index.is_some() || has_row_col {
                return Err(
                    "target=\"document\" does not use paragraph_index/row_index/col_index."
                        .to_string(),
                );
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
            // r6-office-23: the insertion geometry is the PPTX face's model;
            // a DOCX call carrying it fails loudly instead of ignoring it.
            if params.placement.is_some() {
                return edit_error(
                    display_path,
                    mode,
                    "'placement' is only supported for file_type=\"pptx\".".to_string(),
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
            // r6-office-23 (F-O3): the PPTX table face accepts the whitelist
            // subset of `table_options` (header | header_fill |
            // column_widths | align | vertical_align); the DOCX-only fields
            // keep failing loudly instead of being dropped.
            if let Some(options) = params.table_options.as_ref() {
                if let Err(e) = pptx_content::reject_docx_only_table_options(options) {
                    return edit_error(display_path, mode, e);
                }
            }
            // fix2-office 批 6 (F-P7): `format_options` serves the PPTX
            // format face too (text/paragraph/table/background).
            if params.image_options.is_some() {
                return edit_error(
                    display_path,
                    mode,
                    "'image_options' is only supported for file_type=\"docx\"; use 'placement' for PPTX."
                        .to_string(),
                );
            }
            // r6-office-23 (D-14②): PPTX geometry comes from `placement` —
            // a silently ignored `image_width` is a behaviour change (it is
            // now rejected loudly).
            if params.image_width.is_some() {
                return edit_error(
                    display_path,
                    mode,
                    "'image_width' is only supported for file_type=\"docx\"; use 'placement' for PPTX."
                        .to_string(),
                );
            }
            if params.paragraph_index.is_some() {
                return edit_error(
                    display_path,
                    mode,
                    "'paragraph_index' is only supported for file_type=\"docx\".".to_string(),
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
        // P2-1 (RUN-2B): the xlsx face has no insert/format/table/image side —
        // it is a value-level rebuild (`set_cell`, `replace_text`). The message
        // now names the operation, what xlsx *can* do and the alternative
        // instead of the generic "only DOCX and PPTX" line, which the tool
        // description used to contradict.
        "xlsx" => edit_error(
            display_path,
            mode,
            format!(
                "'{}' is not supported for XLSX. The xlsx face supports read, create (sheets|csv), set_cell (cell values) and replace_text; formatting, tables and images are DOCX/PPTX only — use operation=\"set_cell\" to change a cell value.",
                params.operation
            ),
        ),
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
    // D10: `occurrence` is 1 = first match (the default) and 0 = every match;
    // both faces used to replace every occurrence regardless of the value.
    let occurrence = params.occurrence.unwrap_or(1);

    if fmt == "pptx" {
        return match edit_pptx::edit_pptx_replace_text(
            canonical_path,
            old_str,
            new_str,
            params.slide_index,
            occurrence,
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
        "docx" => edit_docx::edit_docx_string(canonical_path, old_str, new_str, occurrence),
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
/// replaced, everything else stays byte for byte. PDF files write the Info
/// dictionary instead (r6-pdf-a, plan §2.3).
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
    if fmt == "pdf" {
        return edit_pdf::edit_pdf_properties(canonical_path, display_path, params);
    }
    if !matches!(fmt, "docx" | "pptx") {
        return edit_error(
            display_path,
            MODE,
            format!(
                "set_properties is only supported for DOCX, PPTX and PDF, not {}",
                fmt
            ),
        );
    }
    // The four PDF-only fields have no OOXML counterpart; passing them to a
    // docx/pptx fails loudly instead of dropping them (plan §2.3).
    for (name, value) in [
        ("creator", properties.creator.as_deref()),
        ("producer", properties.producer.as_deref()),
        ("creation_date", properties.creation_date.as_deref()),
        ("modification_date", properties.modification_date.as_deref()),
    ] {
        if value.is_some_and(|value| !value.trim().is_empty()) {
            return edit_error(
                display_path,
                MODE,
                format!(
                    "properties.{} is not supported for {} (PDF-only field).",
                    name, fmt
                ),
            );
        }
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
                            "XLSX file contains formulas. This edit rebuilds the workbook from its cell values, which would drop them, so it is not supported for workbooks with formulas. Use a dedicated XLSX tool or remove the formulas first."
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
        crate::mcp::tools::office::test_fixtures::office_params(operation, path)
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

    /// P1-3 (RUN-2B): `path` is the base document whose pages are kept, and
    /// `merge_paths` are appended after them. The pre-fix implementation
    /// replaced the target with the sources only (2 pages + 1 page -> 1 page).
    #[tokio::test]
    async fn test_office_edit_pdf_merge() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let first = temp_dir.path().join("first.pdf");
        let second = temp_dir.path().join("second.pdf");
        let merged = temp_dir.path().join("merged.pdf");
        write_single_page_pdf(&first);
        write_single_page_pdf(&second);
        write_multi_page_pdf(&merged, &["base one", "base two"]);

        let mut p = edit_params("pdf_merge", &merged);
        p.merge_paths = Some(vec![
            first.to_string_lossy().to_string(),
            second.to_string_lossy().to_string(),
        ]);
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");

        let doc = lopdf::Document::load(&merged).unwrap();
        assert_eq!(doc.get_pages().len(), 4, "2 base + 1 + 1 appended pages");
        let texts = page_texts(&merged);
        assert_eq!(texts[0], "base one", "{texts:?}");
        assert_eq!(texts[1], "base two", "{texts:?}");
        assert!(texts[2].is_empty() && texts[3].is_empty(), "{texts:?}");

        // A missing base is refused instead of silently creating a file.
        let absent = temp_dir.path().join("absent.pdf");
        let mut p = edit_params("pdf_merge", &absent);
        p.merge_paths = Some(vec![first.to_string_lossy().to_string()]);
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(!absent.exists());
    }

    // ---- r6-pdf-a: set_properties on a PDF + parameter scopes ----

    #[tokio::test]
    async fn test_office_edit_pdf_set_properties_dispatch() {
        use crate::mcp::tools::office::test_fixtures::write_test_pdf;

        let temp_dir = tempfile::TempDir::new().unwrap();
        let pdf_path = temp_dir.path().join("props.pdf");
        write_test_pdf(&pdf_path, &["body"]);

        let mut p = edit_params("set_properties", &pdf_path);
        p.properties = Some(
            serde_json::from_str(r#"{"title":"中文标题","creator":"c"}"#).expect("properties"),
        );
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(
            v["preview"][0]
                .as_str()
                .unwrap_or_default()
                .contains("Updated PDF properties: title, creator."),
            "{v}"
        );

        // Read back through read_mode=info (round-trip).
        let mut read = edit_params("read", &pdf_path);
        read.file_type = Some("pdf".to_string());
        read.read_mode = Some("info".to_string());
        let text = read_back(&read, temp_dir.path()).await;
        let info: serde_json::Value = serde_json::from_str(&text).expect("info JSON");
        assert_eq!(info["format"], "pdf_info", "{text}");
        assert_eq!(info["properties"]["title"], "中文标题", "{text}");
        assert_eq!(info["properties"]["creator"], "c", "{text}");

        // The PDF-only fields are rejected for DOCX before any edit.
        let docx_path = temp_dir.path().join("props.docx");
        create_fixture(
            temp_dir.path(),
            create_params(&docx_path, "docx", Some("# T"), None),
        )
        .await;
        let before = std::fs::read(&docx_path).unwrap();
        let mut p = edit_params("set_properties", &docx_path);
        p.properties = Some(serde_json::from_str(r#"{"producer":"p"}"#).expect("properties"));
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("properties.producer is not supported for docx (PDF-only field)."),
            "{v}"
        );
        assert_eq!(std::fs::read(&docx_path).unwrap(), before);
    }

    #[tokio::test]
    async fn test_office_edit_r6_pdf_parameter_guards() {
        use crate::mcp::tools::office::test_fixtures::write_test_pdf;

        let temp_dir = tempfile::TempDir::new().unwrap();
        let pdf_path = temp_dir.path().join("guard.pdf");
        let docx_path = temp_dir.path().join("guard.docx");
        write_test_pdf(&pdf_path, &["A"]);
        create_fixture(
            temp_dir.path(),
            create_params(&docx_path, "docx", Some("# T"), None),
        )
        .await;

        // `password` outside the PDF scope.
        let mut p = edit_params("replace_text", &docx_path);
        p.old_string = Some("T".to_string());
        p.new_string = Some("X".to_string());
        p.password = Some("secret".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'password' is only supported by PDF operations"),
            "{v}"
        );
        assert!(!v.to_string().contains("secret"), "{v}");

        // `rotation` outside pdf_rotate_page; missing rotation inside it.
        let mut p = edit_params("pdf_insert_text", &pdf_path);
        p.new_string = Some("x".to_string());
        p.rotation = Some(90);
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'rotation' is only supported by operation=\"pdf_rotate_page\""),
            "{v}"
        );
        let mut p = edit_params("pdf_rotate_page", &pdf_path);
        p.page_index = Some(0);
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'rotation' is required for operation=\"pdf_rotate_page\""),
            "{v}"
        );

        // `page_indices` and `page_index` scopes.
        let mut p = edit_params("pdf_rotate_page", &pdf_path);
        p.page_index = Some(0);
        p.rotation = Some(90);
        p.page_indices = Some(vec![0]);
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'page_indices' is only supported by operation=\"pdf_extract_pages\"/\"pdf_delete_page\""),
            "{v}"
        );

        let mut p = edit_params("pdf_extract_pages", &pdf_path);
        p.page_index = Some(0);
        p.output_path = Some(temp_dir.path().join("o.pdf").to_string_lossy().to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'page_index' is only supported by the single-page PDF operations"),
            "{v}"
        );

        // `output_path`/`output_dir` belong to pdf_extract_pages only.
        let mut p = edit_params("set_properties", &pdf_path);
        p.properties = Some(serde_json::from_str(r#"{"title":"t"}"#).expect("properties"));
        p.output_path = Some(temp_dir.path().join("o.pdf").to_string_lossy().to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'output_path' is only supported by operation=\"pdf_extract_pages\""),
            "{v}"
        );

        // r6-pdf-cd: the pdf_insert_text placement/font parameters are scoped
        // to that operation (plan §2.1).
        for (name, apply) in [
            (
                "position_x",
                (|p: &mut OfficeParams| p.position_x = Some(10.0)) as fn(&mut OfficeParams),
            ),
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
            let mut p = edit_params("pdf_replace_text", &pdf_path);
            p.old_string = Some("A".to_string());
            p.new_string = Some("B".to_string());
            apply(&mut p);
            let v = run_edit(p, temp_dir.path()).await;
            assert_eq!(v["success"], false, "{name}: {v}");
            assert!(
                v["error"].as_str().unwrap_or_default().contains(&format!(
                    "'{}' is only supported by operation=\"pdf_insert_text\"",
                    name
                )),
                "{name}: {v}"
            );
        }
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

        // P2-1 (RUN-2B): the message names the operation, what the xlsx face
        // supports and the alternative, instead of a generic DOCX/PPTX line.
        let mut p = edit_params("insert", &xlsx_path);
        p.markdown = Some("text".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        let error = v["error"].as_str().unwrap_or_default().to_string();
        assert!(error.contains("'insert' is not supported for XLSX"), "{v}");
        assert!(error.contains("set_cell"), "{v}");
        assert!(error.contains("DOCX/PPTX only"), "{v}");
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

    // ---- N02: layouts that cannot host title/content ----

    /// N02: a layout that does not render the requested `title`/`content` used
    /// to answer `success:true` for a page carrying neither; it now refuses and
    /// leaves the deck untouched.
    #[tokio::test]
    async fn n02_layouts_that_cannot_host_title_content_fail_loudly() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("n02.pptx");
        create_pptx_deck(dir, &pptx_path, vec![pptx_slide("One", &["a"])]).await;

        // `blank` renders neither a title nor bullets (the ppt-rs generator
        // writes no shape for them), so both values would vanish silently.
        let before = std::fs::read(&pptx_path).expect("read deck");
        let mut add = edit_params("add_slide", &pptx_path);
        add.layout = Some("blank".to_string());
        add.title = Some("BlankTitle".to_string());
        add.content = Some(vec!["BlankBullet".to_string()]);
        let v = run_edit(add, dir).await;
        assert_eq!(v["success"], false, "{v}");
        let error = v["error"].as_str().unwrap_or_default().to_string();
        assert!(error.contains("layout \"blank\" cannot host"), "{v}");
        assert!(error.contains("'title'") && error.contains("'content'"), "{v}");
        assert!(error.contains("titleAndContent"), "{v}");
        assert_eq!(
            std::fs::read(&pptx_path).expect("read deck"),
            before,
            "the refusal must not write"
        );

        // `titleOnly`/`centeredTitle`/`sectionHeader` render a title but no
        // bullets: the title still works, the bullets are refused.
        for layout in ["titleOnly", "centeredTitle", "sectionHeader"] {
            let mut add = edit_params("add_slide", &pptx_path);
            add.layout = Some(layout.to_string());
            add.title = Some("Kept Title".to_string());
            add.content = Some(vec!["VanishingBullet".to_string()]);
            let v = run_edit(add, dir).await;
            assert_eq!(v["success"], false, "{layout}: {v}");
            assert!(
                v["error"].as_str().unwrap_or_default().contains("'content'"),
                "{layout}: {v}"
            );

            let mut add = edit_params("add_slide", &pptx_path);
            add.layout = Some(layout.to_string());
            add.title = Some("Kept Title".to_string());
            let v = run_edit(add, dir).await;
            assert_eq!(v["success"], true, "{layout} with a title only: {v}");
        }

        // The layouts with a body keep taking title + bullets.
        for layout in ["titleAndContent", "twoColumn", "titleAndBigContent"] {
            let mut add = edit_params("add_slide", &pptx_path);
            add.layout = Some(layout.to_string());
            add.title = Some("Hosted Title".to_string());
            add.content = Some(vec!["HostedBullet".to_string()]);
            let v = run_edit(add, dir).await;
            assert_eq!(v["success"], true, "{layout}: {v}");
        }
    }

    /// N04: an edit whose final rename cannot go through (the target is held
    /// open by another process — the `set_notes` case of the review) reports the
    /// path and the cause instead of a bare `Access denied. (os error 5)`, and
    /// the file stays byte-identical.
    #[cfg(windows)]
    #[tokio::test]
    async fn n04_locked_target_reports_the_path_and_reason() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("locked.pptx");
        create_pptx_deck(dir, &pptx_path, vec![pptx_slide("One", &["a"])]).await;
        let before = std::fs::read(&pptx_path).expect("read deck");

        // A handle without FILE_SHARE_DELETE makes the replace fail on Windows
        // (the file is "open in another program" — Rust's own `File::open`
        // shares delete, so the share mode is set explicitly).
        use std::os::windows::fs::OpenOptionsExt;
        let handle = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&pptx_path)
            .expect("hold the file");

        let mut set_notes = edit_params("set_notes", &pptx_path);
        set_notes.slide_index = Some(0);
        set_notes.notes = Some("LockedWrite".to_string());
        let v = run_edit(set_notes, dir).await;
        assert_eq!(v["success"], false, "{v}");
        let error = v["error"].as_str().unwrap_or_default().to_string();
        assert!(
            error.contains(&pptx_path.to_string_lossy().to_string())
                || error.contains("locked.pptx"),
            "{v}"
        );
        assert!(error.contains("Failed to write"), "{v}");
        assert!(error.contains("open in another program"), "{v}");
        assert_eq!(
            std::fs::read(&pptx_path).expect("read deck"),
            before,
            "a failed save must not touch the file"
        );
        drop(handle);
    }

    /// N02 (create face): the same guard rejects the deck before it is written,
    /// so a rejected creation leaves the path free.
    #[tokio::test]
    async fn n02_create_with_an_unhostable_layout_writes_nothing() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let path = dir.join("n02_create.pptx");
        let mut create = create_params(&path, "pptx", None, None);
        let mut slide = pptx_slide("Blank Title", &["Blank bullet"]);
        slide.layout = Some("blank".to_string());
        create.slides = Some(vec![slide]);
        let result = crate::mcp::tools::office::create::handle_create(create, dir)
            .await
            .expect("create result");
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default();
        assert!(text.contains("\"success\": false"), "{text}");
        assert!(text.contains("cannot host"), "{text}");
        assert!(!path.exists(), "a rejected creation leaves no file");

        // The layouts that render both values still create the deck.
        let path = dir.join("n02_ok.pptx");
        let mut create = create_params(&path, "pptx", None, None);
        let mut slide = pptx_slide("Hosted Title", &["Hosted bullet"]);
        slide.layout = Some("twoColumn".to_string());
        create.slides = Some(vec![slide]);
        let result = crate::mcp::tools::office::create::handle_create(create, dir)
            .await
            .expect("create result");
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default();
        assert!(text.contains("\"success\": true"), "{text}");
        assert!(path.exists());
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
        p.occurrence = Some(0);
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
    async fn d10_pptx_replace_text_occurrence_first_only() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let pptx_path = temp_dir.path().join("occurrence.pptx");
        create_pptx_deck(temp_dir.path(), &pptx_path, three_alpha_slides()).await;

        // D10: `occurrence=1` (the default) stops after the first match; the
        // PPTX face used to replace every occurrence regardless.
        let mut p = edit_params("replace_text", &pptx_path);
        p.old_string = Some("ALPHA".to_string());
        p.new_string = Some("OMEGA".to_string());
        p.occurrence = Some(1);
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["replacements"], 1, "{v}");

        let slide1 = read_zip_entry(&pptx_path, "ppt/slides/slide1.xml");
        assert_eq!(slide1.matches("OMEGA").count(), 1, "{slide1}");
        assert_eq!(slide1.matches("ALPHA").count(), 1, "{slide1}");
        // The untouched pages keep every occurrence.
        for slide in 2..=3 {
            let xml = read_zip_entry(&pptx_path, &format!("ppt/slides/slide{slide}.xml"));
            assert_eq!(xml.matches("ALPHA").count(), 2, "{xml}");
            assert!(!xml.contains("OMEGA"), "{xml}");
        }

        // The same call with `occurrence=0` replaces every match.
        let mut all = edit_params("replace_text", &pptx_path);
        all.old_string = Some("ALPHA".to_string());
        all.new_string = Some("OMEGA".to_string());
        all.occurrence = Some(0);
        let v = run_edit(all, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["replacements"], 5, "1 + 2 + 2 remaining matches: {v}");
    }

    #[tokio::test]
    async fn test_office_edit_pptx_replace_text_all_occurrences_covers_all_slides() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let pptx_path = temp_dir.path().join("all-slides.pptx");
        create_pptx_deck(temp_dir.path(), &pptx_path, three_alpha_slides()).await;

        let mut p = edit_params("replace_text", &pptx_path);
        p.old_string = Some("ALPHA".to_string());
        p.new_string = Some("OMEGA".to_string());
        // D10: `occurrence=0` is "every match"; the default (1) stops at the
        // first one.
        p.occurrence = Some(0);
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
        p.occurrence = Some(0);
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
        p.occurrence = Some(0);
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

        // PPTX format_options accepts text/paragraph/table/background; the
        // table target is addressed by table_index (r6-office-23, F-O4b) and
        // does not take the shape locators.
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
                .contains("find_text/shape_index are not used by target=\"table\""),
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

    // ---- r6-office-23 (批 2): placement / table options / image_width guards ----

    /// Parses a slide part and returns the `index`-th table graphic frame —
    /// the production enumeration `table_index` addresses (M-4).
    fn test_table_frame(
        path: &Path,
        part: &str,
        index: usize,
    ) -> ppt_rs::oxml::xmlchemy::XmlElement {
        let xml = read_zip_entry(path, part);
        let root = ppt_rs::oxml::xmlchemy::XmlParser::parse_str(&xml).expect("parse slide");
        let frames = crate::mcp::tools::office::pptx_content::table_graphic_frames(&root)
            .expect("table frames");
        frames[index].clone()
    }

    /// The `a:tc` cell of one table (table/row/col indices, 0-based).
    fn test_table_cell(
        path: &Path,
        part: &str,
        table: usize,
        row: usize,
        col: usize,
    ) -> ppt_rs::oxml::xmlchemy::XmlElement {
        let frame = test_table_frame(path, part, table);
        let tbl = frame.find_descendant("tbl").expect("a:tbl");
        let cell = *tbl
            .find_all("tr")
            .get(row)
            .expect("table row")
            .find_all("tc")
            .get(col)
            .expect("table cell");
        cell.clone()
    }

    /// Last `p:pic` of a slide part (the picture an `insert_image` appended).
    fn test_last_picture(path: &Path, part: &str) -> ppt_rs::oxml::xmlchemy::XmlElement {
        let xml = read_zip_entry(path, part);
        let root = ppt_rs::oxml::xmlchemy::XmlParser::parse_str(&xml).expect("parse slide");
        let nodes =
            crate::mcp::tools::office::pptx_content::shape_nodes(&root).expect("shape nodes");
        let pic = nodes
            .into_iter()
            .rev()
            .find(|node| node.local_name == "pic")
            .expect("a picture");
        pic.clone()
    }

    /// Geometry of an `xfrm`-carrying node: `(off x, off y, ext cx, ext cy)`.
    fn test_geometry(
        node: &ppt_rs::oxml::xmlchemy::XmlElement,
    ) -> (String, String, String, String) {
        let xfrm = node.find_descendant("xfrm").expect("xfrm");
        let off = xfrm.find("off").expect("a:off");
        let ext = xfrm.find("ext").expect("a:ext");
        (
            off.attr("x").unwrap_or_default().to_string(),
            off.attr("y").unwrap_or_default().to_string(),
            ext.attr("cx").unwrap_or_default().to_string(),
            ext.attr("cy").unwrap_or_default().to_string(),
        )
    }

    fn test_cell_fill(cell: &ppt_rs::oxml::xmlchemy::XmlElement) -> Option<String> {
        let tc_pr = cell.find("tcPr")?;
        tc_pr
            .find("solidFill")?
            .find("srgbClr")?
            .attr("val")
            .map(str::to_string)
    }

    fn test_cell_paragraph(
        cell: &ppt_rs::oxml::xmlchemy::XmlElement,
    ) -> ppt_rs::oxml::xmlchemy::XmlElement {
        cell.find("txBody")
            .expect("txBody")
            .find("p")
            .expect("p")
            .clone()
    }

    #[tokio::test]
    async fn test_office_edit_r6_office23_parameter_guards() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let docx_path = dir.join("guards23.docx");
        create_fixture(
            dir,
            create_params(&docx_path, "docx", Some("# Title\n\nbody text"), None),
        )
        .await;

        // `placement` is the PPTX insertion geometry: any other operation fails.
        let mut p = edit_params("insert", &docx_path);
        p.file_type = Some("docx".to_string());
        p.markdown = Some("x".to_string());
        p.placement = Some(serde_json::from_str(r#"{"left":1.0}"#).expect("placement"));
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"].as_str().unwrap_or_default().contains(
                "'placement' is only supported by operation=\"insert_image\"/\"insert_table\""
            ),
            "{v}"
        );

        // ... and it is a PPTX face: a DOCX insert_image carrying it fails too.
        let img_path = dir.join("dot23.png");
        image::RgbImage::from_pixel(2, 2, image::Rgb([1, 2, 3]))
            .save(&img_path)
            .unwrap();
        let mut p = edit_params("insert_image", &docx_path);
        p.file_type = Some("docx".to_string());
        p.image_path = Some(img_path.to_string_lossy().to_string());
        p.placement = Some(serde_json::from_str(r#"{"left":1.0}"#).expect("placement"));
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'placement' is only supported for file_type=\"pptx\""),
            "{v}"
        );

        // `paragraph_index` is the DOCX index anchor of insert/replace/delete/format.
        let mut p = edit_params("replace_text", &docx_path);
        p.file_type = Some("docx".to_string());
        p.old_string = Some("Title".to_string());
        p.new_string = Some("T".to_string());
        p.paragraph_index = Some(0);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"].as_str().unwrap_or_default().contains(
                "'paragraph_index' is only supported by operation=\"insert\"/\"replace\"/\"delete\"/\"format\""
            ),
            "{v}"
        );

        // ... never mixes with the text anchor.
        let mut p = edit_params("insert", &docx_path);
        p.file_type = Some("docx".to_string());
        p.markdown = Some("x".to_string());
        p.paragraph_index = Some(0);
        p.find_text = Some("Title".to_string());
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'paragraph_index' and 'find_text' are mutually exclusive"),
            "{v}"
        );

        // ... keeps `element_type` on the find_text path.
        let mut p = edit_params("delete", &docx_path);
        p.file_type = Some("docx".to_string());
        p.paragraph_index = Some(0);
        p.element_type = Some("paragraph".to_string());
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'element_type' is only used by the find_text path"),
            "{v}"
        );

        // ... and the block locations do not combine with the index anchor.
        let mut p = edit_params("replace", &docx_path);
        p.file_type = Some("docx".to_string());
        p.paragraph_index = Some(0);
        p.location = Some("block_below".to_string());
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("is not supported with paragraph_index"),
            "{v}"
        );

        // Top-level row/col: set_cell and the format fallback only.
        let mut p = edit_params("insert", &docx_path);
        p.file_type = Some("docx".to_string());
        p.markdown = Some("x".to_string());
        p.row_index = Some(0);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"].as_str().unwrap_or_default().contains(
                "'row_index'/'col_index' are only supported by operation=\"set_cell\" and operation=\"format\""
            ),
            "{v}"
        );

        // With format they address a table cell: a paragraph target rejects them.
        let mut p = edit_params("format", &docx_path);
        p.file_type = Some("docx".to_string());
        p.row_index = Some(0);
        p.format_options =
            Some(serde_json::from_str(r#"{"paragraph":{"align":"center"}}"#).expect("options"));
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("target=\"paragraph\" does not use row_index/col_index"),
            "{v}"
        );

        // target=table: the paragraph alias is not part of the cell branch.
        let mut p = edit_params("format", &docx_path);
        p.file_type = Some("docx".to_string());
        p.paragraph_index = Some(0);
        p.format_options =
            Some(serde_json::from_str(r#"{"table":{"header_fill":"AABBCC"}}"#).expect("options"));
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("target=\"table\" does not use paragraph_index"),
            "{v}"
        );
    }

    #[tokio::test]
    async fn test_office_edit_pptx_image_width_rejected_points_to_placement() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("imgwidth.pptx");
        create_pptx_deck(dir, &pptx_path, vec![pptx_slide("Slide", &["bullet"])]).await;
        let img_path = dir.join("dot23.png");
        image::RgbImage::from_pixel(2, 2, image::Rgb([0, 0, 0]))
            .save(&img_path)
            .unwrap();
        let before = std::fs::read(&pptx_path).unwrap();

        // D-14②: PPTX + image_width was ignored silently; it now fails loudly
        // and points at `placement` (behaviour change).
        let mut p = edit_params("insert_image", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.image_path = Some(img_path.to_string_lossy().to_string());
        p.image_width = Some(2.0);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"].as_str().unwrap_or_default().contains(
                "'image_width' is only supported for file_type=\"docx\"; use 'placement' for PPTX."
            ),
            "{v}"
        );

        // `image_options` keeps failing explicitly and now points at `placement`.
        let mut p = edit_params("insert_image", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.image_path = Some(img_path.to_string_lossy().to_string());
        p.image_options = Some(serde_json::from_str(r#"{"height":1.0}"#).expect("image options"));
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"].as_str().unwrap_or_default().contains(
                "'image_options' is only supported for file_type=\"docx\"; use 'placement' for PPTX."
            ),
            "{v}"
        );

        assert_eq!(
            std::fs::read(&pptx_path).unwrap(),
            before,
            "both rejected calls write nothing"
        );
    }

    #[tokio::test]
    async fn test_office_edit_pptx_insert_image_geometry() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("imggeom.pptx");
        create_pptx_deck(dir, &pptx_path, vec![pptx_slide("Slide", &["bullet"])]).await;
        let img_path = dir.join("dot23.png");
        image::RgbImage::from_pixel(2, 2, image::Rgb([9, 9, 9]))
            .save(&img_path)
            .unwrap();

        // No placement: the historical fixed geometry, byte for byte.
        let mut p = edit_params("insert_image", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.image_path = Some(img_path.to_string_lossy().to_string());
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        let (x, y, cx, cy) = test_geometry(&test_last_picture(&pptx_path, "ppt/slides/slide1.xml"));
        assert_eq!(
            (x.as_str(), y.as_str(), cx.as_str(), cy.as_str()),
            ("1000000", "1000000", "5000000", "3000000")
        );

        // `placement` drives off/ext (inches → EMU; 1 in = 914400 EMU).
        let mut p = edit_params("insert_image", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.image_path = Some(img_path.to_string_lossy().to_string());
        p.placement = Some(
            serde_json::from_str(r#"{"left":1.5,"top":0.25,"width":2.0,"height":1.0}"#)
                .expect("placement"),
        );
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        let (x, y, cx, cy) = test_geometry(&test_last_picture(&pptx_path, "ppt/slides/slide1.xml"));
        assert_eq!(
            (x.as_str(), y.as_str(), cx.as_str(), cy.as_str()),
            ("1371600", "228600", "1828800", "914400")
        );

        // Invalid sides fail before the package is written.
        let mut p = edit_params("insert_image", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.image_path = Some(img_path.to_string_lossy().to_string());
        p.placement = Some(serde_json::from_str(r#"{"width":0.0}"#).expect("placement"));
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("invalid placement.width"),
            "{v}"
        );
    }

    #[tokio::test]
    async fn test_office_edit_pptx_insert_table_options_and_placement() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("tableopts.pptx");
        create_pptx_deck(dir, &pptx_path, vec![pptx_slide("Slide", &["bullet"])]).await;

        // Default: the historical geometry and a plain (unstressed) table.
        let mut p = edit_params("insert_table", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.markdown = Some("| A | B |\n| --- | --- |\n| 1 | 2 |".to_string());
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        let (x, y, cx, cy) =
            test_geometry(&test_table_frame(&pptx_path, "ppt/slides/slide1.xml", 0));
        assert_eq!(
            (x.as_str(), y.as_str(), cx.as_str(), cy.as_str()),
            ("1000000", "1000000", "5000000", "800000")
        );
        let cell = test_table_cell(&pptx_path, "ppt/slides/slide1.xml", 0, 0, 0);
        assert_eq!(
            cell.find("txBody")
                .unwrap()
                .find("p")
                .unwrap()
                .text_content(),
            "A"
        );
        assert_eq!(test_cell_fill(&cell), None, "no header emphasis by default");

        // F-O3: the table_options subset + placement land in the graphic frame.
        let mut p = edit_params("insert_table", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.markdown = Some("| H1 | H2 |\n| --- | --- |\n| a | b |".to_string());
        p.table_options = Some(
            serde_json::from_str(
                r#"{"header":true,"header_fill":"AABBCC","column_widths":[1.5,2.5],"align":"center","vertical_align":"top"}"#,
            )
            .expect("table options"),
        );
        p.placement = Some(
            serde_json::from_str(r#"{"left":0.5,"top":2.0,"width":6.0,"height":1.0}"#)
                .expect("placement"),
        );
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        // P2-1: explicit `column_widths` also drive the frame width
        // (1.5 in + 2.5 in = 3,657,600 EMU), superseding `placement.width`.
        let (x, y, cx, cy) =
            test_geometry(&test_table_frame(&pptx_path, "ppt/slides/slide1.xml", 1));
        assert_eq!(
            (x.as_str(), y.as_str(), cx.as_str(), cy.as_str()),
            ("457200", "1828800", "3657600", "914400")
        );
        let frame = test_table_frame(&pptx_path, "ppt/slides/slide1.xml", 1);
        let grid: Vec<String> = frame
            .find_descendant("tblGrid")
            .expect("grid")
            .find_all("gridCol")
            .iter()
            .map(|col| col.attr("w").unwrap_or_default().to_string())
            .collect();
        assert_eq!(grid, vec!["1371600".to_string(), "2286000".to_string()]);
        // ... and the frame width equals the grid total.
        let grid_total: u32 = grid.iter().map(|w| w.parse::<u32>().unwrap()).sum();
        assert_eq!(cx.parse::<u32>().unwrap(), grid_total, "{grid:?}");
        let header = test_table_cell(&pptx_path, "ppt/slides/slide1.xml", 1, 0, 0);
        assert_eq!(test_cell_fill(&header).as_deref(), Some("AABBCC"));
        let paragraph = test_cell_paragraph(&header);
        assert_eq!(
            paragraph.find("pPr").and_then(|p| p.attr("algn")),
            Some("ctr")
        );
        assert_eq!(
            paragraph.find("r").unwrap().find("rPr").unwrap().attr("b"),
            Some("1")
        );
        assert_eq!(
            header.find("tcPr").and_then(|tc| tc.attr("anchor")),
            Some("t")
        );
        let body = test_table_cell(&pptx_path, "ppt/slides/slide1.xml", 1, 1, 0);
        assert_eq!(test_cell_fill(&body), None, "only the header row is filled");

        // DOCX-only fields keep failing loudly with the supported list.
        let mut p = edit_params("insert_table", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.markdown = Some("| A | B |\n| --- | --- |".to_string());
        p.table_options =
            Some(serde_json::from_str(r#"{"style":"TableGrid"}"#).expect("table options"));
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"].as_str().unwrap_or_default().contains(
                "table options.style is not supported for PPTX tables; supported: header | header_fill | column_widths | align | vertical_align."
            ),
            "{v}"
        );

        // The column count still has to match.
        let mut p = edit_params("insert_table", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.markdown = Some("| A | B |\n| --- | --- |".to_string());
        p.table_options = Some(
            serde_json::from_str(r#"{"column_widths":[1.0,2.0,3.0]}"#).expect("table options"),
        );
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("column_widths has 3 value(s) but the table has 2 column(s)"),
            "{v}"
        );

        // P2-1 state 2: without explicit widths the frame keeps the historical
        // channels — `placement.width` when given, the fixed default otherwise.
        let mut p = edit_params("insert_table", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.markdown = Some("| P | Q |\n| --- | --- |".to_string());
        p.placement = Some(
            serde_json::from_str(r#"{"left":1.0,"top":1.0,"width":3.0,"height":0.8}"#)
                .expect("placement"),
        );
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        let (x, y, cx, cy) =
            test_geometry(&test_table_frame(&pptx_path, "ppt/slides/slide1.xml", 2));
        assert_eq!(
            (x.as_str(), y.as_str(), cx.as_str(), cy.as_str()),
            ("914400", "914400", "2743200", "731520")
        );
    }

    #[tokio::test]
    async fn test_office_edit_pptx_format_table_cells_and_table_order() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("format-table.pptx");
        create_pptx_deck(dir, &pptx_path, vec![pptx_slide("Slide", &["bullet"])]).await;

        // Two tables on one page: the order is the insertion order.
        let mut p = edit_params("insert_table", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.markdown = Some("| First | Row |\n| --- | --- |\n| a1 | b1 |".to_string());
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        let mut p = edit_params("insert_table", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.markdown = Some("| Second | Row |\n| --- | --- |\n| a2 | b2 |".to_string());
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");

        // M-4: `table_index` and the outline's `table[N]` share one enumeration.
        let mut read = edit_params("read", &pptx_path);
        read.file_type = Some("pptx".to_string());
        read.read_mode = Some("outline".to_string());
        let outline = read_back(&read, dir).await;
        let first = outline
            .find("table[0]")
            .unwrap_or_else(|| panic!("{outline}"));
        let second = outline
            .find("table[1]")
            .unwrap_or_else(|| panic!("{outline}"));
        assert!(first < second, "{outline}");
        assert!(outline[first..second].contains("First | Row"), "{outline}");
        assert!(outline[second..].contains("Second | Row"), "{outline}");

        // Whole-table formatting (no row/col): the addressed table only.
        let mut p = edit_params("format", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.table_index = Some(1);
        p.format_options = Some(
            serde_json::from_str(
                r#"{"target":"table","table":{"header_fill":"ABCDEF","align":"right","vertical_align":"bottom"},"text":{"bold":true,"size":14}}"#,
            )
            .expect("format options"),
        );
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["mode"], "office_format", "{v}");
        assert_eq!(v["replacements"], 4, "both rows of the second table: {v}");
        let header = test_table_cell(&pptx_path, "ppt/slides/slide1.xml", 1, 0, 0);
        assert_eq!(test_cell_fill(&header).as_deref(), Some("ABCDEF"));
        assert_eq!(
            header.find("tcPr").and_then(|tc| tc.attr("anchor")),
            Some("b")
        );
        let paragraph = test_cell_paragraph(&header);
        assert_eq!(
            paragraph.find("pPr").and_then(|p| p.attr("algn")),
            Some("r")
        );
        let run_pr = paragraph.find("r").unwrap().find("rPr").unwrap();
        assert_eq!(run_pr.attr("b"), Some("1"));
        assert_eq!(run_pr.attr("sz"), Some("1400"));
        // The first table is untouched (the fill stays with table 1).
        let first_table_cell = test_table_cell(&pptx_path, "ppt/slides/slide1.xml", 0, 0, 0);
        assert_eq!(test_cell_fill(&first_table_cell), None);

        // Cell addressing: row_index/col_index select one cell.
        let mut p = edit_params("format", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.table_index = Some(1);
        p.row_index = Some(1);
        p.col_index = Some(1);
        p.format_options = Some(
            serde_json::from_str(r#"{"target":"table","table":{"cell_fill":"112233"}}"#)
                .expect("format options"),
        );
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["replacements"], 1, "{v}");
        let cell = test_table_cell(&pptx_path, "ppt/slides/slide1.xml", 1, 1, 1);
        assert_eq!(test_cell_fill(&cell).as_deref(), Some("112233"));
        let other = test_table_cell(&pptx_path, "ppt/slides/slide1.xml", 1, 1, 0);
        assert_eq!(test_cell_fill(&other), None, "only the selected cell");

        // The nested target_ref spelling addresses the same cells (P2-1
        // dual-track fallback, PPTX side).
        let mut p = edit_params("format", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.format_options = Some(
            serde_json::from_str(
                r#"{"target":"table","table":{"vertical_align":"top"},"target_ref":{"table_index":1,"row_index":0,"col_index":1}}"#,
            )
            .expect("format options"),
        );
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["replacements"], 1, "{v}");
        let cell = test_table_cell(&pptx_path, "ppt/slides/slide1.xml", 1, 0, 1);
        assert_eq!(
            cell.find("tcPr").and_then(|tc| tc.attr("anchor")),
            Some("t")
        );

        // cell_fill needs the cell selectors.
        let mut p = edit_params("format", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.table_index = Some(1);
        p.format_options = Some(
            serde_json::from_str(r#"{"target":"table","table":{"cell_fill":"112233"}}"#)
                .expect("format options"),
        );
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("add row_index/col_index"),
            "{v}"
        );

        // Non-whitelisted fields and out-of-range addressing fail loudly.
        let mut p = edit_params("format", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.format_options = Some(
            serde_json::from_str(r#"{"target":"table","table":{"header":true}}"#)
                .expect("format options"),
        );
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"].as_str().unwrap_or_default().contains(
                "table options.header is not supported for PPTX table formatting; supported: header_fill | cell_fill | align | vertical_align."
            ),
            "{v}"
        );

        let mut p = edit_params("format", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.table_index = Some(9);
        p.format_options = Some(
            serde_json::from_str(r#"{"target":"table","table":{"align":"left"}}"#)
                .expect("format options"),
        );
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("there is no table at table_index 9"),
            "{v}"
        );

        let mut p = edit_params("format", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.table_index = Some(1);
        p.row_index = Some(5);
        p.format_options = Some(
            serde_json::from_str(r#"{"target":"table","table":{"vertical_align":"top"}}"#)
                .expect("format options"),
        );
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("row_index 5 out of range (the table has 2 row(s))"),
            "{v}"
        );

        // find_text is not the table locator either.
        let mut p = edit_params("format", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.find_text = Some("Second".to_string());
        p.format_options = Some(
            serde_json::from_str(r#"{"target":"table","table":{"align":"left"}}"#)
                .expect("format options"),
        );
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("find_text/shape_index are not used by target=\"table\""),
            "{v}"
        );
    }

    // ---- r6-office-23 (批 3): DOCX index anchor + format alias ----

    #[tokio::test]
    async fn test_office_edit_docx_paragraph_index_round_trip() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let docx_path = dir.join("index.docx");
        create_fixture(
            dir,
            create_params(&docx_path, "docx", Some("# Alpha\n\nBeta\n\nGamma"), None),
        )
        .await;

        // The outline exposes [pN] — the anchor's numbering.
        let mut read = edit_params("read", &docx_path);
        read.file_type = Some("docx".to_string());
        read.read_mode = Some("outline".to_string());
        let outline = read_back(&read, dir).await;
        assert!(outline.contains("[p1]"), "{outline}");
        assert!(outline.contains("Beta"), "{outline}");

        // insert with paragraph_index (default location = after).
        let mut p = edit_params("insert", &docx_path);
        p.file_type = Some("docx".to_string());
        p.markdown = Some("Inserted".to_string());
        p.paragraph_index = Some(1);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(
            v["preview"][0]
                .as_str()
                .unwrap_or_default()
                .contains("after paragraph 1"),
            "{v}"
        );
        let outline = read_back(&read, dir).await;
        let beta = outline.find("Beta").unwrap_or_else(|| panic!("{outline}"));
        let inserted = outline
            .find("Inserted")
            .unwrap_or_else(|| panic!("{outline}"));
        let gamma = outline.find("Gamma").unwrap_or_else(|| panic!("{outline}"));
        assert!(beta < inserted && inserted < gamma, "{outline}");

        // replace by index: paragraph 2 ("Inserted") is rewritten.
        let mut p = edit_params("replace", &docx_path);
        p.file_type = Some("docx".to_string());
        p.new_string = Some("Zeta".to_string());
        p.paragraph_index = Some(2);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        let outline = read_back(&read, dir).await;
        assert!(outline.contains("Zeta"), "{outline}");
        assert!(!outline.contains("Inserted"), "{outline}");

        // delete by index: paragraph 0 ("Alpha") disappears.
        let mut p = edit_params("delete", &docx_path);
        p.file_type = Some("docx".to_string());
        p.paragraph_index = Some(0);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["deleted_lines"], 1, "{v}");
        let outline = read_back(&read, dir).await;
        assert!(!outline.contains("Alpha"), "{outline}");

        // Out of range: the message names the actual paragraph count.
        let mut p = edit_params("insert", &docx_path);
        p.file_type = Some("docx".to_string());
        p.markdown = Some("x".to_string());
        p.paragraph_index = Some(9);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("paragraph_index 9 is out of range (the document has"),
            "{v}"
        );
    }

    #[tokio::test]
    async fn test_office_edit_docx_format_paragraph_index_alias() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let docx_path = dir.join("alias.docx");
        create_fixture(
            dir,
            create_params(&docx_path, "docx", Some("# Alpha\n\nBeta"), None),
        )
        .await;

        // One spelling (top-level alias) is enough.
        let mut p = edit_params("format", &docx_path);
        p.file_type = Some("docx".to_string());
        p.paragraph_index = Some(1);
        p.format_options =
            Some(serde_json::from_str(r#"{"paragraph":{"align":"center"}}"#).expect("options"));
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(read_zip_entry(&docx_path, "word/document.xml").contains(r#"w:val="center""#));

        // Agreeing spellings are accepted.
        let mut p = edit_params("format", &docx_path);
        p.file_type = Some("docx".to_string());
        p.paragraph_index = Some(1);
        p.format_options = Some(
            serde_json::from_str(
                r#"{"paragraph":{"align":"right"},"target_ref":{"paragraph_index":1}}"#,
            )
            .expect("options"),
        );
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(read_zip_entry(&docx_path, "word/document.xml").contains(r#"w:val="right""#));

        // Differing values fail loudly.
        let mut p = edit_params("format", &docx_path);
        p.file_type = Some("docx".to_string());
        p.paragraph_index = Some(0);
        p.format_options = Some(
            serde_json::from_str(
                r#"{"paragraph":{"align":"center"},"target_ref":{"paragraph_index":1}}"#,
            )
            .expect("options"),
        );
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"].as_str().unwrap_or_default().contains("disagree"),
            "{v}"
        );

        // The alias also drives target=text.
        let mut p = edit_params("format", &docx_path);
        p.file_type = Some("docx".to_string());
        p.paragraph_index = Some(1);
        p.format_options =
            Some(serde_json::from_str(r#"{"text":{"bold":true}}"#).expect("options"));
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(read_zip_entry(&docx_path, "word/document.xml").contains("<w:b />"));
    }

    // ---- round 6 (r6-office-56): set_chart_data (F-O7, L3) ----

    /// A slide whose content is the given `elements` JSON (chart fixtures).
    fn chart_slide(title: &str, elements_json: &str) -> crate::mcp::tools::write::SlideInput {
        crate::mcp::tools::write::SlideInput {
            title: Some(title.to_string()),
            content: None,
            layout: None,
            elements: Some(serde_json::from_str(elements_json).expect("element JSON")),
            notes: None,
        }
    }

    fn chart_root(xml: &str) -> ppt_rs::oxml::xmlchemy::XmlElement {
        ppt_rs::oxml::xmlchemy::XmlParser::parse_str(xml).expect("parse chart XML")
    }

    fn read_zip_bytes(path: &Path, entry: &str) -> Vec<u8> {
        let data = std::fs::read(path).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
        let mut file = archive.by_name(entry).unwrap();
        let mut out = Vec::new();
        std::io::Read::read_to_end(&mut file, &mut out).unwrap();
        out
    }

    /// `c:v` texts of `c:<reference>/c:numRef/c:numCache` of every `c:ser`, in
    /// document order.
    fn series_cache_values(xml: &str, reference: &str) -> Vec<Vec<String>> {
        let root = chart_root(xml);
        root.find_all_descendants("ser")
            .into_iter()
            .map(|series| {
                let cache = series
                    .find(reference)
                    .and_then(|element| element.find("numRef"))
                    .and_then(|num_ref| num_ref.find("numCache"))
                    .unwrap_or_else(|| panic!("series c:{reference} numCache"));
                cache
                    .find_all("pt")
                    .into_iter()
                    .map(|point| {
                        point
                            .find("v")
                            .map(|value| value.text.clone())
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .collect()
    }

    /// `c:v` texts of the chart's category cache: the first series' `c:cat`
    /// when present (PowerPoint spelling), else the category axis cache (the
    /// ppt-rs generator writes the category labels on the axis).
    fn category_cache_values(xml: &str) -> Vec<String> {
        fn cache_of(reference: &ppt_rs::oxml::xmlchemy::XmlElement) -> Option<Vec<String>> {
            ["strCache", "numCache"].into_iter().find_map(|name| {
                reference.find(name).map(|cache| {
                    cache
                        .find_all("pt")
                        .into_iter()
                        .map(|point| {
                            point
                                .find("v")
                                .map(|value| value.text.clone())
                                .unwrap_or_default()
                        })
                        .collect::<Vec<String>>()
                })
            })
        }

        let root = chart_root(xml);
        let mut values = None;
        for series in root.find_all_descendants("ser") {
            if let Some(category) = series.find("cat") {
                values = ["strRef", "numRef"]
                    .into_iter()
                    .find_map(|name| category.find(name))
                    .and_then(cache_of);
                break;
            }
        }
        let values = values.unwrap_or_else(|| {
            root.find_all_descendants("catAx")
                .into_iter()
                .find_map(|axis| {
                    ["strRef", "numRef"]
                        .into_iter()
                        .find_map(|name| axis.find(name))
                        .and_then(cache_of)
                })
                .expect("a category cache")
        });
        values
    }

    /// `c:ptCount@val` of every `c:numCache` (document order).
    fn num_cache_pt_counts(xml: &str) -> Vec<usize> {
        chart_root(xml)
            .find_all_descendants("numCache")
            .into_iter()
            .map(|cache| {
                cache
                    .find("ptCount")
                    .and_then(|pt_count| pt_count.attr("val"))
                    .and_then(|value| value.parse::<usize>().ok())
                    .expect("every c:numCache needs a c:ptCount")
            })
            .collect()
    }

    /// `c:pt@idx` values of every `c:numCache` (document order).
    fn num_cache_point_indices(xml: &str) -> Vec<String> {
        chart_root(xml)
            .find_all_descendants("numCache")
            .into_iter()
            .flat_map(|cache| cache.find_all("pt"))
            .map(|point| point.attr("idx").unwrap_or_default().to_string())
            .collect()
    }

    /// Sheet `Sheet1` of a chart workbook as cell strings per row.
    fn chart_workbook_rows(bytes: &[u8]) -> Vec<Vec<String>> {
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

    /// The `shape_index` of the first chart graphic frame of one slide (the
    /// same enumeration `read_mode=outline` reports).
    fn chart_shape_index(path: &Path, slide_index: usize) -> usize {
        let xml = read_zip_entry(path, &format!("ppt/slides/slide{}.xml", slide_index + 1));
        let root = chart_root(&xml);
        crate::mcp::tools::office::pptx_content::shape_nodes(&root)
            .expect("shape nodes")
            .iter()
            .position(|node| node.find_descendant("chart").is_some())
            .expect("a chart shape")
    }

    fn set_chart_data_params(path: &Path, chart_data: &str) -> OfficeParams {
        let mut params = edit_params("set_chart_data", path);
        params.file_type = Some("pptx".to_string());
        params.chart_data = Some(serde_json::from_str(chart_data).expect("chart_data JSON"));
        params
    }

    #[tokio::test]
    async fn test_office_edit_set_chart_data_rewrites_caches_and_workbook() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("chart-data.pptx");
        create_fixture(
            dir,
            {
                let mut create = create_params(&pptx_path, "pptx", None, None);
                create.slides = Some(vec![
                    chart_slide(
                        "Chart",
                        r#"[{"type":"chart","chart_type":"bar","categories":["Q1","Q2","Q3"],
                             "series":[{"name":"s1","values":[1.0,2.0,3.0]},{"name":"s2","values":[4.0,5.0,6.0]}]}]"#,
                    ),
                    pptx_slide("Second slide", &["untouched"]),
                ]);
                create
            },
        )
        .await;

        let shape_index = chart_shape_index(&pptx_path, 0);
        let before = zip_part_digests(&pptx_path);

        let mut p = set_chart_data_params(
            &pptx_path,
            r#"{"categories":["R1","R2","R3"],"series":[
                 {"name":"n1","values":[10.0,20.0,30.0]},{"name":"n2","values":[40.0,50.0,60.0]}]}"#,
        );
        p.slide_index = Some(0);
        p.shape_index = Some(shape_index);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(
            v["preview"]
                .to_string()
                .contains("Updated 2 series x 3 point(s)"),
            "{v}"
        );

        let chart = read_zip_entry(&pptx_path, "ppt/charts/chart1.xml");
        // The family caches carry the new data ...
        assert_eq!(
            series_cache_values(&chart, "val"),
            vec![
                vec!["10".to_string(), "20".to_string(), "30".to_string()],
                vec!["40".to_string(), "50".to_string(), "60".to_string()],
            ],
            "{chart}"
        );
        assert_eq!(
            category_cache_values(&chart),
            vec!["R1".to_string(), "R2".to_string(), "R3".to_string()],
            "{chart}"
        );
        // ... with renumbered points and a ptCount per cache.
        assert_eq!(num_cache_pt_counts(&chart), vec![3, 3], "{chart}");
        assert_eq!(
            num_cache_point_indices(&chart),
            vec!["0", "1", "2", "0", "1", "2"],
            "{chart}"
        );
        // The family reference rule still points every series at its own column.
        assert!(chart.contains("Sheet1!$B$2:$B$4"), "{chart}");
        assert!(chart.contains("Sheet1!$C$2:$C$4"), "{chart}");
        assert!(chart.contains("Sheet1!$A$2:$A$4"), "{chart}");
        // The series titles carry the new names (legend and workbook agree).
        assert!(chart.contains("<a:t>n1</a:t>"), "{chart}");
        assert!(chart.contains("<a:t>n2</a:t>"), "{chart}");
        assert!(!chart.contains("<a:t>s1</a:t>"), "{chart}");

        // The embedded workbook holds the same data (both directions).
        let workbook = read_zip_bytes(&pptx_path, "ppt/embeddings/Microsoft_Excel_Sheet1.xlsx");
        assert_eq!(
            chart_workbook_rows(&workbook),
            vec![
                vec![String::new(), "n1".into(), "n2".into()],
                vec!["R1".into(), "10".into(), "40".into()],
                vec!["R2".into(), "20".into(), "50".into()],
                vec!["R3".into(), "30".into(), "60".into()],
            ],
            "workbook must carry the new data"
        );

        // Only the addressed chart part and its workbook change.
        let after = zip_part_digests(&pptx_path);
        assert_eq!(
            changed_parts(&before, &after),
            vec![
                "ppt/charts/chart1.xml".to_string(),
                "ppt/embeddings/Microsoft_Excel_Sheet1.xlsx".to_string(),
            ],
            "every other part must stay byte-identical"
        );
    }

    #[tokio::test]
    async fn test_office_edit_set_chart_data_rejects_structure_mismatch_without_writing() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("chart-mismatch.pptx");
        create_fixture(
            dir,
            {
                let mut create = create_params(&pptx_path, "pptx", None, None);
                create.slides = Some(vec![chart_slide(
                    "Chart",
                    r#"[{"type":"chart","chart_type":"bar","categories":["Q1","Q2"],
                         "series":[{"name":"s1","values":[1.0,2.0]},{"name":"s2","values":[3.0,4.0]}]}]"#,
                )]);
                create
            },
        )
        .await;
        let shape_index = chart_shape_index(&pptx_path, 0);
        let before = std::fs::read(&pptx_path).unwrap();

        // Same series count, different category count.
        let mut p = set_chart_data_params(
            &pptx_path,
            r#"{"categories":["R1","R2","R3"],"series":[
                 {"name":"n1","values":[1.0,2.0,3.0]},{"name":"n2","values":[4.0,5.0,6.0]}]}"#,
        );
        p.slide_index = Some(0);
        p.shape_index = Some(shape_index);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("2 data point(s) but chart_data provides 3"),
            "{v}"
        );
        assert_eq!(
            std::fs::read(&pptx_path).unwrap(),
            before,
            "a rejected update must not write anything"
        );

        // Different series count.
        let mut p = set_chart_data_params(
            &pptx_path,
            r#"{"categories":["R1","R2"],"series":[{"name":"n1","values":[1.0,2.0]}]}"#,
        );
        p.slide_index = Some(0);
        p.shape_index = Some(shape_index);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("holds 2 series but chart_data provides 1"),
            "{v}"
        );
        assert_eq!(
            std::fs::read(&pptx_path).unwrap(),
            before,
            "a rejected update must not write anything"
        );

        // A value list that does not line up with the categories.
        let mut p = set_chart_data_params(
            &pptx_path,
            r#"{"categories":["R1","R2"],"series":[
                 {"name":"n1","values":[1.0]},{"name":"n2","values":[3.0,4.0]}]}"#,
        );
        p.slide_index = Some(0);
        p.shape_index = Some(shape_index);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("1 value(s) but the chart has 2"),
            "{v}"
        );
        assert_eq!(std::fs::read(&pptx_path).unwrap(), before, "{v}");

        // A stale category cache (its point count disagrees with the values) is
        // a structural mismatch too: the chart part is patched to model it.
        let chart = read_zip_entry(&pptx_path, "ppt/charts/chart1.xml");
        let stale = chart.replacen(r#"<c:pt idx="1"><c:v>Q2</c:v></c:pt>"#, "", 1);
        assert_ne!(
            stale, chart,
            "the category point must be patchable: {chart}"
        );
        rewrite_zip(
            &pptx_path,
            &[],
            &[("ppt/charts/chart1.xml", stale.as_str())],
        );
        let before_stale = std::fs::read(&pptx_path).unwrap();
        let mut p = set_chart_data_params(
            &pptx_path,
            r#"{"categories":["R1","R2"],"series":[
                 {"name":"n1","values":[1.0,2.0]},{"name":"n2","values":[3.0,4.0]}]}"#,
        );
        p.slide_index = Some(0);
        p.shape_index = Some(shape_index);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("category cache holds 1 point(s) but its values hold 2"),
            "{v}"
        );
        assert_eq!(std::fs::read(&pptx_path).unwrap(), before_stale, "{v}");
    }

    #[tokio::test]
    async fn test_office_edit_set_chart_data_applies_family_rules() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("chart-families.pptx");
        create_fixture(dir, {
            let mut create = create_params(&pptx_path, "pptx", None, None);
            create.slides = Some(vec![
                chart_slide(
                    "Pie",
                    r#"[{"type":"chart","chart_type":"pie","categories":["Q1","Q2"],
                             "series":[{"name":"pie-s","values":[1.0,2.0]}]}]"#,
                ),
                chart_slide(
                    "Scatter",
                    r#"[{"type":"chart","chart_type":"scatter","categories":["Q1","Q2"],
                             "series":[{"name":"sc-s","values":[5.0,6.0]}]}]"#,
                ),
                chart_slide(
                    "Bubble",
                    r#"[{"type":"chart","chart_type":"bubble","categories":["Q1","Q2"],
                             "series":[{"name":"bub-s","values":[2.0,-3.0]}]}]"#,
                ),
            ]);
            create
        })
        .await;

        // Pie: the generated references are already self-consistent and stay
        // verbatim; only the caches (and the workbook) change.
        let mut p = set_chart_data_params(
            &pptx_path,
            r#"{"categories":["P1","P2"],"series":[{"name":"pie-n","values":[7.0,8.0]}]}"#,
        );
        p.slide_index = Some(0);
        p.shape_index = Some(chart_shape_index(&pptx_path, 0));
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        let pie = read_zip_entry(&pptx_path, "ppt/charts/chart1.xml");
        assert_eq!(
            series_cache_values(&pie, "val"),
            vec![vec!["7".to_string(), "8".to_string()]],
            "{pie}"
        );
        assert_eq!(
            category_cache_values(&pie),
            vec!["P1".to_string(), "P2".to_string()],
            "{pie}"
        );
        assert!(pie.contains("Sheet1!$B$2:$B$3"), "{pie}");
        assert!(pie.contains("Sheet1!$A$2:$A$3"), "{pie}");
        assert_eq!(num_cache_pt_counts(&pie), vec![2], "{pie}");

        // Scatter: x stays the numeric index series (R-O13), y carries the new
        // values and the name cache the new series name.
        let mut p = set_chart_data_params(
            &pptx_path,
            r#"{"categories":["S1","S2"],"series":[{"name":"sc-n","values":[9.0,10.0]}]}"#,
        );
        p.slide_index = Some(1);
        p.shape_index = Some(chart_shape_index(&pptx_path, 1));
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        let scatter = read_zip_entry(&pptx_path, "ppt/charts/chart2.xml");
        assert_eq!(
            series_cache_values(&scatter, "xVal"),
            vec![vec!["1".to_string(), "2".to_string()]],
            "{scatter}"
        );
        assert_eq!(
            series_cache_values(&scatter, "yVal"),
            vec![vec!["9".to_string(), "10".to_string()]],
            "{scatter}"
        );
        assert!(
            scatter.contains("<c:v>sc-n</c:v>"),
            "the scatter name cache carries the new name: {scatter}"
        );
        assert_eq!(num_cache_pt_counts(&scatter), vec![2, 2], "{scatter}");

        // Bubble: sizes are the absolute values of the new series.
        let mut p = set_chart_data_params(
            &pptx_path,
            r#"{"categories":["B1","B2"],"series":[{"name":"bub-n","values":[4.0,-5.0]}]}"#,
        );
        p.slide_index = Some(2);
        p.shape_index = Some(chart_shape_index(&pptx_path, 2));
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        let bubble = read_zip_entry(&pptx_path, "ppt/charts/chart3.xml");
        assert_eq!(
            series_cache_values(&bubble, "bubbleSize"),
            vec![vec!["4".to_string(), "5".to_string()]],
            "{bubble}"
        );
        assert_eq!(
            series_cache_values(&bubble, "yVal"),
            vec![vec!["4".to_string(), "-5".to_string()]],
            "{bubble}"
        );
        assert_eq!(
            series_cache_values(&bubble, "xVal"),
            vec![vec!["1".to_string(), "2".to_string()]],
            "{bubble}"
        );
    }

    #[tokio::test]
    async fn test_office_edit_set_chart_data_addressing_guards() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("chart-guards.pptx");
        create_fixture(
            dir,
            {
                let mut create = create_params(&pptx_path, "pptx", None, None);
                create.slides = Some(vec![chart_slide(
                    "Chart",
                    r#"[{"type":"chart","chart_type":"bar","categories":["Q1"],"series":[{"name":"s","values":[1.0]}]}]"#,
                )]);
                create
            },
        )
        .await;
        let shape_index = chart_shape_index(&pptx_path, 0);
        let data = r#"{"categories":["R1"],"series":[{"name":"n","values":[2.0]}]}"#;

        // Without chart_data.
        let mut p = edit_params("set_chart_data", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.shape_index = Some(shape_index);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("chart_data{categories, series} is required"),
            "{v}"
        );

        // Without slide_index / shape_index.
        let mut p = set_chart_data_params(&pptx_path, data);
        p.file_type = Some("pptx".to_string());
        p.shape_index = Some(shape_index);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("slide_index is required"),
            "{v}"
        );
        let mut p = set_chart_data_params(&pptx_path, data);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("shape_index is required"),
            "{v}"
        );

        // An out-of-range shape index and a shape that is not a chart.
        let mut p = set_chart_data_params(&pptx_path, data);
        p.slide_index = Some(0);
        p.shape_index = Some(99);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("there is no shape at shape_index 99"),
            "{v}"
        );
        let non_chart = (0..4).find(|index| *index != shape_index).expect("a shape");
        let mut p = set_chart_data_params(&pptx_path, data);
        p.slide_index = Some(0);
        p.shape_index = Some(non_chart);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("not a chart"),
            "{v}"
        );

        // chart_data on any other operation fails loudly.
        let mut p = edit_params("insert", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.markdown = Some("x".to_string());
        p.chart_data = Some(serde_json::from_str(data).expect("chart_data"));
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'chart_data' is only supported by operation=\"set_chart_data\""),
            "{v}"
        );
    }

    // ---- round 6 (r6-office-56) 修正轮: P1-1 / P2-1 / P2-3 / P2-4 ----

    /// A deck whose single slide holds a pie chart with two categories.
    async fn pie_deck(dir: &Path, path: &Path) {
        create_fixture(dir, {
            let mut create = create_params(path, "pptx", None, None);
            create.slides = Some(vec![chart_slide(
                "Pie",
                r#"[{"type":"chart","chart_type":"pie","categories":["Q1","Q2"],
                         "series":[{"name":"s1","values":[1.0,2.0]}]}]"#,
            )]);
            create
        })
        .await;
    }

    /// P1-1: a second series on a single-series family (pie/doughnut/bubble) is
    /// rejected before anything is written (the generator and the workbook only
    /// handle `series.first()`, so caches and workbook would disagree).
    #[tokio::test]
    async fn test_office_edit_set_chart_data_rejects_multi_series_single_series_family() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("pie-multi.pptx");
        pie_deck(dir, &pptx_path).await;
        let shape_index = chart_shape_index(&pptx_path, 0);

        // The chart part is patched into a two-series pie (an external deck may
        // hold one; our generator refuses to produce it).
        let chart = read_zip_entry(&pptx_path, "ppt/charts/chart1.xml");
        let series = chart
            .split("<c:ser>")
            .nth(1)
            .map(|rest| format!("<c:ser>{rest}"))
            .and_then(|rest| {
                rest.find("</c:ser>")
                    .map(|end| rest[..end + "</c:ser>".len()].to_string())
            })
            .expect("a series element");
        let second = series.replace("<c:idx val=\"0\"/>", "<c:idx val=\"1\"/>");
        let patched = chart.replacen(&series, &format!("{series}{second}"), 1);
        assert_ne!(patched, chart, "{chart}");
        rewrite_zip(
            &pptx_path,
            &[],
            &[("ppt/charts/chart1.xml", patched.as_str())],
        );
        let before = std::fs::read(&pptx_path).unwrap();

        let mut p = set_chart_data_params(
            &pptx_path,
            r#"{"categories":["R1","R2"],"series":[
                 {"name":"n1","values":[1.0,2.0]},{"name":"n2","values":[3.0,4.0]}]}"#,
        );
        p.slide_index = Some(0);
        p.shape_index = Some(shape_index);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("a pie chart supports a single data series"),
            "{v}"
        );
        assert_eq!(
            std::fs::read(&pptx_path).unwrap(),
            before,
            "a rejected update must not write anything"
        );
    }

    /// P2-3: an OOXML cache omits `c:pt` for empty cells (`ptCount` still
    /// declares the data points) — the point count must come from `c:ptCount`,
    /// not from the written elements.
    #[tokio::test]
    async fn test_office_edit_set_chart_data_accepts_sparse_point_cache() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("sparse.pptx");
        create_fixture(dir, {
            let mut create = create_params(&pptx_path, "pptx", None, None);
            create.slides = Some(vec![chart_slide(
                "Chart",
                r#"[{"type":"chart","chart_type":"bar","categories":["Q1","Q2","Q3"],
                         "series":[{"name":"s1","values":[1.0,2.0,3.0]}]}]"#,
            )]);
            create
        })
        .await;
        let shape_index = chart_shape_index(&pptx_path, 0);

        // Drop the middle point of the value cache but keep `ptCount val="3"`.
        let chart = read_zip_entry(&pptx_path, "ppt/charts/chart1.xml");
        let sparse = chart.replacen(r#"<c:pt idx="1"><c:v>2</c:v></c:pt>"#, "", 1);
        assert_ne!(sparse, chart, "{chart}");
        rewrite_zip(
            &pptx_path,
            &[],
            &[("ppt/charts/chart1.xml", sparse.as_str())],
        );

        let mut p = set_chart_data_params(
            &pptx_path,
            r#"{"categories":["R1","R2","R3"],"series":[{"name":"n1","values":[7.0,8.0,9.0]}]}"#,
        );
        p.slide_index = Some(0);
        p.shape_index = Some(shape_index);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        let updated = read_zip_entry(&pptx_path, "ppt/charts/chart1.xml");
        assert_eq!(num_cache_pt_counts(&updated), vec![3], "{updated}");
        assert_eq!(
            series_cache_values(&updated, "val"),
            vec![vec!["7".to_string(), "8".to_string(), "9".to_string()]],
            "the sparse cache is refilled: {updated}"
        );
    }

    /// P2-4: a kept reference (`c:val` of a pie) that points outside the
    /// workbook layout `set_chart_data` rebuilds is rejected (zero writes)
    /// instead of leaving the chart aligned with empty cells.
    #[tokio::test]
    async fn test_office_edit_set_chart_data_rejects_foreign_reference_layout() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("foreign-ref.pptx");
        pie_deck(dir, &pptx_path).await;
        let shape_index = chart_shape_index(&pptx_path, 0);

        let chart = read_zip_entry(&pptx_path, "ppt/charts/chart1.xml");
        let moved = chart.replacen("Sheet1!$B$2:$B$3", "Sheet1!$C$2:$C$3", 1);
        assert_ne!(moved, chart, "{chart}");
        rewrite_zip(
            &pptx_path,
            &[],
            &[("ppt/charts/chart1.xml", moved.as_str())],
        );
        let before = std::fs::read(&pptx_path).unwrap();

        let mut p = set_chart_data_params(
            &pptx_path,
            r#"{"categories":["R1","R2"],"series":[{"name":"n1","values":[1.0,2.0]}]}"#,
        );
        p.slide_index = Some(0);
        p.shape_index = Some(shape_index);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        let error = v["error"].as_str().unwrap_or_default().to_string();
        assert!(error.contains("c:val reference 'Sheet1!$C$2:$C$3'"), "{v}");
        assert!(error.contains("Sheet1!$B$2:$B$3"), "{v}");
        assert_eq!(
            std::fs::read(&pptx_path).unwrap(),
            before,
            "a rejected update must not write anything"
        );

        // The same chart with the canonical reference is accepted (the check
        // rejects only real misalignments).
        let canonical = moved.replacen("Sheet1!$C$2:$C$3", "Sheet1!$B$2:$B$3", 1);
        rewrite_zip(
            &pptx_path,
            &[],
            &[("ppt/charts/chart1.xml", canonical.as_str())],
        );
        let mut p = set_chart_data_params(
            &pptx_path,
            r#"{"categories":["R1","R2"],"series":[{"name":"n1","values":[1.0,2.0]}]}"#,
        );
        p.slide_index = Some(0);
        p.shape_index = Some(shape_index);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
    }

    /// P3-1 (修正轮): a series name spelled literally (`<c:tx><c:v>…</c:v></c:tx>`,
    /// a simple form external decks use) is replaced as well.
    #[tokio::test]
    async fn test_office_edit_set_chart_data_updates_literal_series_name() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("literal-name.pptx");
        pie_deck(dir, &pptx_path).await;
        let shape_index = chart_shape_index(&pptx_path, 0);

        // The series title is rewritten into the literal `c:v` spelling.
        let chart = read_zip_entry(&pptx_path, "ppt/charts/chart1.xml");
        let mut root = chart_root(&chart);
        let title_tx = {
            let chart_node = root
                .children
                .iter_mut()
                .find(|child| child.local_name == "chart")
                .expect("c:chart");
            let plot_area = chart_node
                .children
                .iter_mut()
                .find(|child| child.local_name == "plotArea")
                .expect("c:plotArea");
            let chart_type = plot_area
                .children
                .iter_mut()
                .find(|child| child.local_name.ends_with("Chart"))
                .expect("chart type node");
            let series = chart_type
                .children
                .iter_mut()
                .find(|child| child.local_name == "ser")
                .expect("c:ser");
            let title = series
                .children
                .iter_mut()
                .find(|child| child.local_name == "title")
                .expect("c:title");
            title
                .children
                .iter_mut()
                .find(|child| child.local_name == "tx")
                .expect("c:tx")
        };
        title_tx.children.clear();
        let mut literal = ppt_rs::oxml::xmlchemy::XmlElement::new("c:v");
        literal.text = "Literal".to_string();
        title_tx.add_child(literal);
        let patched = crate::mcp::tools::office::edit_pptx::serialize_slide_xml(&root, &chart);
        assert!(patched.contains("<c:v>Literal</c:v>"), "{patched}");
        rewrite_zip(
            &pptx_path,
            &[],
            &[("ppt/charts/chart1.xml", patched.as_str())],
        );

        let mut p = set_chart_data_params(
            &pptx_path,
            r#"{"categories":["R1","R2"],"series":[{"name":"renamed","values":[1.0,2.0]}]}"#,
        );
        p.slide_index = Some(0);
        p.shape_index = Some(shape_index);
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");

        let updated = read_zip_entry(&pptx_path, "ppt/charts/chart1.xml");
        assert!(updated.contains("<c:v>renamed</c:v>"), "{updated}");
        assert!(!updated.contains("Literal"), "{updated}");
    }

    // ---- round 6 (r6-office-56): insert_image transforms (F-O12) ----
    /// 4x2 PNG whose columns carry distinct red levels (crop/rotate fixtures).
    fn write_pixel_png(dir: &Path) -> std::path::PathBuf {
        let mut image = image::RgbImage::from_pixel(4, 2, image::Rgb([0, 0, 0]));
        for x in 0..4u32 {
            for y in 0..2u32 {
                image.put_pixel(x, y, image::Rgb([(x as u8) * 60 + 10, 20, 200]));
            }
        }
        let path = dir.join("pixels.png");
        image.save(&path).unwrap();
        path
    }

    /// The single media part of a DOCX (the inserted image bytes).
    fn docx_media_bytes(path: &Path) -> Vec<u8> {
        let name = {
            let data = std::fs::read(path).unwrap();
            let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
            (0..archive.len())
                .map(|index| archive.by_index(index).unwrap().name().to_string())
                .find(|name| name.starts_with("word/media/") && !name.ends_with('/'))
                .expect("a media part")
        };
        read_zip_bytes(path, &name)
    }

    #[tokio::test]
    async fn test_office_edit_insert_image_applies_transforms_at_insert_time() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let docx_path = dir.join("transform.docx");
        create_fixture(
            dir,
            create_params(&docx_path, "docx", Some("# Doc\n\nbody"), None),
        )
        .await;
        let png = write_pixel_png(dir);
        let original = std::fs::read(&png).unwrap();

        let mut p = edit_params("insert_image", &docx_path);
        p.file_type = Some("docx".to_string());
        p.image_path = Some(png.to_string_lossy().to_string());
        p.image_options = Some(
            serde_json::from_str(
                r#"{"width":1.0,"crop":{"x":0,"y":0,"width":2,"height":1},"rotation":90,"grayscale":true}"#,
            )
            .expect("image options"),
        );
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");

        // The transform happens in memory: the source file is untouched.
        assert_eq!(
            std::fs::read(&png).unwrap(),
            original,
            "source must survive"
        );

        // The inserted image is the 2x1 crop rotated by 90 degrees (1x2) and
        // converted to grayscale.
        let media = docx_media_bytes(&docx_path);
        let inserted = image::load_from_memory(&media).expect("decode the inserted image");
        assert_eq!((inserted.width(), inserted.height()), (1, 2));
        let pixel = inserted.to_rgb8();
        let pixel = pixel.get_pixel(0, 0);
        assert_eq!(
            (pixel[0], pixel[1]),
            (pixel[1], pixel[2]),
            "grayscale must set r=g=b: {pixel:?}"
        );

        // The extent keeps the transformed aspect ratio (1 in wide, 2 in tall).
        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains(r#"cx="914400""#), "{document}");
        assert!(document.contains(r#"cy="1828800""#), "{document}");
    }

    #[tokio::test]
    async fn test_office_edit_insert_image_transform_rejections_are_loud() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let docx_path = dir.join("transform-reject.docx");
        create_fixture(dir, create_params(&docx_path, "docx", Some("# Doc"), None)).await;
        let png = write_pixel_png(dir);
        let before = std::fs::read(&docx_path).unwrap();

        for (options, expected) in [
            (
                r#"{"crop":{"x":3,"y":1,"width":2,"height":2}}"#,
                "out of bounds",
            ),
            (r#"{"crop":{"x":0,"y":0,"width":0,"height":1}}"#, "positive"),
            (r#"{"rotation":45}"#, "multiple of 90"),
        ] {
            let mut p = edit_params("insert_image", &docx_path);
            p.file_type = Some("docx".to_string());
            p.image_path = Some(png.to_string_lossy().to_string());
            p.image_options = Some(serde_json::from_str(options).expect("image options"));
            let v = run_edit(p, dir).await;
            assert_eq!(v["success"], false, "{options}: {v}");
            let error = v["error"].as_str().unwrap_or_default().to_string();
            assert!(error.contains(expected), "{options}: {v}");
            assert_eq!(
                std::fs::read(&docx_path).unwrap(),
                before,
                "a rejected transform must not write anything ({options})"
            );
        }

        // The out-of-bounds message names the actual image size.
        let mut p = edit_params("insert_image", &docx_path);
        p.file_type = Some("docx".to_string());
        p.image_path = Some(png.to_string_lossy().to_string());
        p.image_options = Some(
            serde_json::from_str(r#"{"crop":{"x":3,"y":1,"width":2,"height":2}}"#)
                .expect("image options"),
        );
        let v = run_edit(p, dir).await;
        assert!(
            v["error"].as_str().unwrap_or_default().contains("4x2"),
            "{v}"
        );
    }

    // ---- round 6 (r6-office-56): insert location="placeholder" (F-O14) ----

    /// Injects an external-style `p:ph` placeholder into `slide1.xml` of a
    /// generated deck (our own pages carry plain text boxes instead).
    fn inject_title_placeholder(path: &Path) {
        let xml = read_zip_entry(path, "ppt/slides/slide1.xml");
        let placeholder = r#"<p:sp><p:nvSpPr><p:cNvPr id="900" name="Title Placeholder 1"/><p:cNvSpPr><p:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="457200" y="274638"/><a:ext cx="8229600" cy="1143000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang="en-US" sz="2800"/><a:t>Old placeholder text</a:t></a:r></a:p></p:txBody></p:sp>"#;
        let updated = xml.replace("</p:spTree>", &format!("{placeholder}</p:spTree>"));
        assert!(updated.contains(r#"<p:ph type="title"/>"#), "{updated}");
        rewrite_zip(path, &[], &[("ppt/slides/slide1.xml", updated.as_str())]);
    }

    /// Injects a `p:ph` placeholder whose body paragraph is the empty
    /// `a:pPr` + `a:endParaRPr` spelling external decks use (P2-2 fixture).
    fn inject_empty_title_placeholder(path: &Path) {
        let xml = read_zip_entry(path, "ppt/slides/slide1.xml");
        let placeholder = r#"<p:sp><p:nvSpPr><p:cNvPr id="901" name="Title Placeholder 1"/><p:cNvSpPr><p:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="457200" y="274638"/><a:ext cx="8229600" cy="1143000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:pPr lvl="0"/><a:endParaRPr lang="en-US" sz="1200"/></a:p></p:txBody></p:sp>"#;
        let updated = xml.replace("</p:spTree>", &format!("{placeholder}</p:spTree>"));
        assert!(updated.contains(r#"<a:pPr lvl="0"/>"#), "{updated}");
        rewrite_zip(path, &[], &[("ppt/slides/slide1.xml", updated.as_str())]);
    }

    #[tokio::test]
    async fn test_office_edit_insert_fills_placeholder_body() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("placeholder.pptx");
        create_pptx_deck(dir, &pptx_path, vec![pptx_slide("", &["bullet"])]).await;
        inject_title_placeholder(&pptx_path);
        let before = read_zip_entry(&pptx_path, "ppt/slides/slide1.xml");
        let shapes_before = before.matches("<p:sp>").count();

        let mut p = edit_params("insert", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.location = Some("placeholder".to_string());
        p.element_type = Some("title".to_string());
        p.new_string = Some("Filled title\ntwo lines".to_string());
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(
            v["preview"]
                .to_string()
                .contains("Filled the type=title idx=(none) placeholder"),
            "{v}"
        );

        let after = read_zip_entry(&pptx_path, "ppt/slides/slide1.xml");
        // The placeholder body carries the new text; the template run's
        // properties survive and no shape was added.
        assert!(after.contains("<a:t>Filled title</a:t>"), "{after}");
        assert!(after.contains("<a:t>two lines</a:t>"), "{after}");
        assert!(!after.contains("Old placeholder text"), "{after}");
        assert!(after.contains(r#"sz="2800""#), "{after}");
        assert!(after.contains(r#"<p:ph type="title"/>"#), "{after}");
        assert_eq!(after.matches("<p:sp>").count(), shapes_before, "{after}");

        // A selector that matches nothing fails with the available list.
        let mut p = edit_params("insert", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.location = Some("placeholder".to_string());
        p.element_type = Some("subTitle".to_string());
        p.new_string = Some("x".to_string());
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        let error = v["error"].as_str().unwrap_or_default().to_string();
        assert!(
            error.contains("no placeholder matches 'type=subtitle'"),
            "{v}"
        );
        // D12: the generator's own shapes now carry their placeholder too, so
        // the available list is a set — only its content is asserted here.
        assert!(error.contains("available:"), "{v}");
        assert!(error.contains("type=title"), "{v}");
    }

    /// 修正轮 P2-2: filling a placeholder whose paragraph has no run must keep
    /// the CT_TextParagraph order (`a:pPr` → `a:r` → `a:endParaRPr`).
    #[tokio::test]
    async fn test_office_edit_insert_placeholder_keeps_paragraph_child_order() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("placeholder-order.pptx");
        create_pptx_deck(dir, &pptx_path, vec![pptx_slide("", &["bullet"])]).await;
        inject_empty_title_placeholder(&pptx_path);

        let mut p = edit_params("insert", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.location = Some("placeholder".to_string());
        p.element_type = Some("title".to_string());
        p.new_string = Some("Ordered".to_string());
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], true, "{v}");

        let slide = read_zip_entry(&pptx_path, "ppt/slides/slide1.xml");
        let paragraph = slide
            .split("<a:p>")
            .find(|chunk| chunk.contains("<a:t>Ordered</a:t>"))
            .expect("the filled paragraph");
        let p_pr = paragraph.find("<a:pPr").expect("a:pPr");
        let run = paragraph.find("<a:r>").expect("a:r");
        let end = paragraph.find("<a:endParaRPr").expect("a:endParaRPr");
        assert!(
            p_pr < run && run < end,
            "a:pPr must come first and a:endParaRPr last: {paragraph}"
        );
    }

    #[tokio::test]
    async fn test_office_edit_insert_placeholder_guards() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("placeholder-guards.pptx");
        create_pptx_deck(dir, &pptx_path, vec![pptx_slide("One", &["a"])]).await;

        // element_type is required.
        let mut p = edit_params("insert", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.location = Some("placeholder".to_string());
        p.new_string = Some("x".to_string());
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("element_type is required for location=\"placeholder\""),
            "{v}"
        );

        // find_text does not address a placeholder.
        let mut p = edit_params("insert", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.slide_index = Some(0);
        p.location = Some("placeholder".to_string());
        p.element_type = Some("title".to_string());
        p.find_text = Some("One".to_string());
        p.new_string = Some("x".to_string());
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("not used with location=\"placeholder\""),
            "{v}"
        );

        // The location is PPTX-only and insert-only.
        let docx_path = dir.join("placeholder.docx");
        create_fixture(dir, create_params(&docx_path, "docx", Some("# D"), None)).await;
        let mut p = edit_params("insert", &docx_path);
        p.file_type = Some("docx".to_string());
        p.location = Some("placeholder".to_string());
        p.element_type = Some("title".to_string());
        p.new_string = Some("x".to_string());
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("only supported for file_type=\"pptx\""),
            "{v}"
        );

        let mut p = edit_params("replace", &pptx_path);
        p.file_type = Some("pptx".to_string());
        p.location = Some("placeholder".to_string());
        p.new_string = Some("x".to_string());
        let v = run_edit(p, dir).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("only supported by operation=\"insert\""),
            "{v}"
        );
    }

    // ========================================================================
    // fullfix RUN-2B regression tests (P1-2 / P2-1 / P3-3)
    // ========================================================================

    fn write_multi_page_pdf(path: &Path, texts: &[&str]) {
        crate::mcp::tools::office::test_fixtures::write_test_pdf(path, texts);
    }

    fn page_texts(path: &Path) -> Vec<String> {
        let doc = lopdf::Document::load(path).expect("load PDF");
        let mut pages: Vec<u32> = doc.get_pages().keys().copied().collect();
        pages.sort();
        pages
            .iter()
            .map(|page| {
                doc.extract_text(&[*page])
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            })
            .collect()
    }

    /// P1-2: every parameter combination of `pdf_move_page` used to be rejected
    /// by the operation-scope guards, which made the operation unreachable. The
    /// single form (`page_index` + `to_index`) and the block form
    /// (`page_indices` + `to_index`) both work now, and the illegal
    /// combinations fail with a readable message.
    #[tokio::test]
    async fn p1_2_move_page_single_and_block_forms() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("move.pdf");
        write_multi_page_pdf(&path, &["A", "B", "C", "D"]);

        // Single page: front to back.
        let mut p = edit_params("pdf_move_page", &path);
        p.page_index = Some(0);
        p.to_index = Some(3);
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(page_texts(&path), vec!["B", "C", "D", "A"]);

        // Block of two pages, moved to the front in the given order.
        let mut p = edit_params("pdf_move_page", &path);
        p.page_indices = Some(vec![3, 1]);
        p.to_index = Some(0);
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(page_texts(&path), vec!["A", "C", "B", "D"]);

        // Block to the end.
        let mut p = edit_params("pdf_move_page", &path);
        p.page_indices = Some(vec![0, 1]);
        p.to_index = Some(2);
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(page_texts(&path), vec!["B", "D", "A", "C"]);

        // Same position: a no-op success that explains itself.
        let mut p = edit_params("pdf_move_page", &path);
        p.page_index = Some(1);
        p.to_index = Some(1);
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
        assert!(
            v["preview"][0]
                .as_str()
                .unwrap_or_default()
                .contains("nothing to move"),
            "{v}"
        );
        assert_eq!(page_texts(&path), vec!["B", "D", "A", "C"]);

        // Illegal combinations: no selection, both selections, out-of-range.
        let before = std::fs::read(&path).unwrap();
        let mut p = edit_params("pdf_move_page", &path);
        p.to_index = Some(0);
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("requires 'to_index' plus exactly one of"),
            "{v}"
        );

        let mut p = edit_params("pdf_move_page", &path);
        p.page_index = Some(0);
        p.page_indices = Some(vec![1]);
        p.to_index = Some(0);
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("mutually exclusive"),
            "{v}"
        );

        let mut p = edit_params("pdf_move_page", &path);
        p.page_indices = Some(vec![0, 1, 2]);
        p.to_index = Some(2);
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("to_index 2 out of range (0-1) for a block of 3 page(s)"),
            "{v}"
        );

        let mut p = edit_params("pdf_move_page", &path);
        p.page_index = Some(0);
        p.to_index = Some(9);
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("to_index 9 out of range"),
            "{v}"
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "a rejected move must not write"
        );
    }

    /// P2-1: the xlsx `format` face is out of scope (the Office plan keeps the
    /// rebuild-lossy xlsx surface as-is), so the error must be accurate instead
    /// of promising a DOCX/PPTX feature on xlsx.
    #[tokio::test]
    async fn p2_1_xlsx_format_reports_an_actionable_error() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let xlsx_path = temp_dir.path().join("format.xlsx");
        create_fixture(
            temp_dir.path(),
            create_params(
                &xlsx_path,
                "xlsx",
                None,
                Some(vec![SheetInput {
                    name: "Data".to_string(),
                    rows: vec![vec!["a".to_string(), "b".to_string()]],
                }]),
            ),
        )
        .await;

        let table_options =
            r#"{"target":"table","table":{"header_fill":"FFD700","align":"center"}}"#;
        for (options, format_type) in [(Some(table_options), None), (None, Some("bold"))] {
            let before = std::fs::read(&xlsx_path).unwrap();
            let mut p = edit_params("format", &xlsx_path);
            p.format_options = options.map(|json| serde_json::from_str(json).expect("options"));
            p.format_type = format_type.map(str::to_string);
            let v = run_edit(p, temp_dir.path()).await;
            assert_eq!(v["success"], false, "{v}");
            let error = v["error"].as_str().unwrap_or_default().to_string();
            assert!(error.contains("is not supported for XLSX"), "{v}");
            assert!(error.contains("operation=\"set_cell\""), "{v}");
            assert!(
                !error.contains("only supported for DOCX and PPTX"),
                "the message must not promise xlsx support: {v}"
            );
            assert_eq!(std::fs::read(&xlsx_path).unwrap(), before);
        }

        // The DOCX face is unaffected.
        let docx_path = temp_dir.path().join("format.docx");
        create_fixture(
            temp_dir.path(),
            create_params(&docx_path, "docx", Some("Hello world"), None),
        )
        .await;
        let mut p = edit_params("format", &docx_path);
        p.find_text = Some("Hello".to_string());
        p.format_type = Some("bold".to_string());
        let v = run_edit(p, temp_dir.path()).await;
        assert_eq!(v["success"], true, "{v}");
    }

    /// P3-3: `new_string` is documented as the text of `pdf_insert_text` too,
    /// so the schema no longer leaves the required parameter undiscoverable.
    #[test]
    fn p3_3_new_string_description_covers_insert_text() {
        let schema =
            serde_json::to_value(rmcp::schemars::schema_for!(OfficeParams)).expect("schema");
        let description = schema["properties"]["new_string"]["description"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        assert!(description.contains("pdf_insert_text"), "{description}");
        assert!(description.contains("replace_text"), "{description}");
    }
}

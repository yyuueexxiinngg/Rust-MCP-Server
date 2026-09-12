//! Office tool: create, read, and edit Office documents (DOCX/PPTX/XLSX/PDF/IPYNB).
//!
//! This module replaces the Office faces that used to live inside the Read,
//! Edit, and Write tools (D-16/D-17). All operations of the ⑤-6 plan are
//! enabled; each family owns its dispatch table.

pub mod create;
pub mod docx_content;
pub mod edit;
pub mod edit_docx;
pub mod edit_pdf;
pub mod edit_pptx;
pub mod pptx_content;
pub mod pptx_package;
pub mod read;

use crate::mcp::tools::write::{CellInput, SheetInput, SlideInput};
use docx_content::{ContentBlock, TableOptions};
use pptx_content::SlideElement;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::JsonSchema;
use serde::Deserialize;
use std::path::Path;

/// Full operation set defined by the ⑤-6 plan (§5.2). Kept in sync with the
/// per-family dispatch tables (read + [`create::CREATE_OPERATIONS`] +
/// [`edit::EDIT_OPERATIONS`]) by `test_all_operations_cover_every_family`.
const ALL_OPERATIONS: &[&str] = &[
    "read",
    "create",
    "create_from_template",
    "replace_text",
    "insert",
    "replace",
    "delete",
    "format",
    "insert_table",
    "insert_image",
    "delete_slide",
    "set_cell",
    "pdf_delete_page",
    "pdf_insert_image",
    "pdf_insert_text",
    "pdf_replace_text",
    "pdf_merge",
    "merge_documents",
    "set_properties",
    "add_slide",
    "move_slide",
    "set_notes",
];

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OfficeParams {
    #[schemars(
        description = "Operation: read | create | create_from_template | replace_text | insert | replace | delete | format | insert_table | insert_image | add_slide | move_slide | set_notes | delete_slide | set_cell | set_properties | merge_documents | pdf_delete_page | pdf_insert_image | pdf_insert_text | pdf_replace_text | pdf_merge."
    )]
    pub operation: String,

    #[schemars(
        description = "File type: docx | pptx | xlsx | pdf | ipynb. Required for operation=read and operation=create/create_from_template (docx covers .doc, pptx covers .ppt, xlsx covers .xls)."
    )]
    pub file_type: Option<String>,

    #[schemars(
        description = "Target file path. read paths are not restricted to the working directory; create/edit paths are restricted."
    )]
    pub path: String,

    // ---- read family ----
    #[schemars(
        description = "Read mode: text (default, extract text) | outline (docx/pptx only: structure listing with paragraph/table/shape indices, layout and notes) | images (docx/pptx/pdf only) | with_images (docx only)."
    )]
    pub read_mode: Option<String>,
    #[schemars(description = "XLS/XLSX: specific sheet name to read.")]
    pub sheet_name: Option<String>,
    #[schemars(description = "DPI for PDF/PPTX page image rendering, default 150.")]
    pub image_dpi: Option<u32>,
    #[schemars(description = "Image output format for PDF/PPTX rendering: png (default) or jpg.")]
    pub image_format: Option<String>,

    // ---- create family (implemented) ----
    #[schemars(
        description = "Markdown content for creating DOCX/PDF (also the content source for insert/replace/insert_table). Mutually exclusive with blocks."
    )]
    pub markdown: Option<String>,
    #[schemars(
        description = "DOCX structured content blocks for create/insert/replace. Block types: paragraph | heading | list | table | image | page_break | toc | hyperlink | quote | code. Mutually exclusive with markdown (and with new_string for replace)."
    )]
    pub blocks: Option<Vec<ContentBlock>>,
    #[schemars(description = "DOCX: array of paragraph texts.")]
    pub paragraphs: Option<Vec<String>>,
    #[schemars(description = "XLSX: array of sheet data.")]
    pub sheets: Option<Vec<SheetInput>>,
    #[schemars(description = "XLSX: CSV content to build sheets.")]
    pub csv: Option<String>,
    #[schemars(
        description = "PPTX: array of slide data. Per slide: title | content | layout | elements (text_box | table | chart | image | shape | connector | background) | notes. Elements are appended on top of title/content (D-4)."
    )]
    pub slides: Option<Vec<SlideInput>>,
    #[schemars(description = "IPYNB: array of cells.")]
    pub cells: Option<Vec<CellInput>>,
    #[schemars(
        description = "Template DOCX path for create_from_template (restricted to working directory)."
    )]
    pub template_path: Option<String>,

    // ---- edit family (implemented) ----
    #[schemars(
        description = "replace_text: text to replace (document-level for docx/pptx, whole-sheet rebuild for xlsx)."
    )]
    pub old_string: Option<String>,
    #[schemars(description = "replace_text: replacement text.")]
    pub new_string: Option<String>,
    #[schemars(description = "replace_text: 1=first (default), 0=all occurrences.")]
    pub occurrence: Option<usize>,
    #[schemars(description = "Anchor text used to locate the insertion/replacement point.")]
    pub find_text: Option<String>,
    #[schemars(description = "Placement relative to find_text: before | after | replace.")]
    pub location: Option<String>,
    #[schemars(
        description = "Element type for delete: paragraph | table | image | heading | any."
    )]
    pub element_type: Option<String>,
    #[schemars(
        description = "Format to apply: bold | italic | heading1..6 | strikethrough (DOCX); bold | italic | underline | strikethrough | hyperlink (PPTX)."
    )]
    pub format_type: Option<String>,
    #[schemars(
        description = "Structured formatting for operation=\"format\". DOCX targets auto | text | paragraph | table | document (nested target_ref selects the paragraph/table/char range). PPTX targets text | paragraph | background (located by find_text or shape_index; F-P7/F-P11). Mutually exclusive with format_type."
    )]
    pub format_options: Option<FormatOptions>,
    #[schemars(
        description = "Table presentation options for operation=\"insert_table\" (DOCX): style | header | header_fill | border | column_widths | align | cell_padding | merge | vertical_align."
    )]
    pub table_options: Option<TableOptions>,
    #[schemars(
        description = "Image file path for insert_image (restricted to working directory)."
    )]
    pub image_path: Option<String>,
    #[schemars(
        description = "Image width in inches for insert_image (DOCX only; ignored for PPTX)."
    )]
    pub image_width: Option<f64>,
    #[schemars(description = "PPTX: slide index (0-based).")]
    pub slide_index: Option<usize>,
    #[schemars(
        description = "PPTX: address a shape by its index in p:spTree (0-based; the same order read_mode=outline reports). Supported by operation=format/delete/replace as a deterministic alternative to find_text."
    )]
    pub shape_index: Option<usize>,
    #[schemars(description = "PDF: page index (0-based).")]
    pub page_index: Option<usize>,
    #[schemars(description = "Table index (0-based) for set_cell/delete.")]
    pub table_index: Option<usize>,
    #[schemars(description = "set_cell: row index (0-based).")]
    pub row_index: Option<usize>,
    #[schemars(description = "set_cell: column index (0-based).")]
    pub col_index: Option<usize>,
    #[schemars(description = "set_cell: new cell text.")]
    pub cell_text: Option<String>,
    #[schemars(
        description = "merge paths: source file paths to merge (PDF files for pdf_merge; DOCX files for merge_documents), each restricted to working directory."
    )]
    pub merge_paths: Option<Vec<String>>,
    #[schemars(
        description = "merge_documents: insert a page break before each appended source document (default true)."
    )]
    pub page_breaks: Option<bool>,
    #[schemars(
        description = "replace/delete with location=\"block_between\": text of the terminating anchor (the block ends before the first element containing it)."
    )]
    pub end_text: Option<String>,

    // ---- fix2-office batch 3: document properties / image placement ----
    #[schemars(
        description = "set_properties: document properties to write (docx/pptx). operation=\"create\" also reads properties.author for the generated file's creator."
    )]
    pub properties: Option<DocProperties>,
    #[schemars(
        description = "insert_image (DOCX): image size/alignment override, e.g. {\"height\":2,\"align\":\"center\"}."
    )]
    pub image_options: Option<ImageOptions>,

    // ---- fix2-office batch 5: PPTX slide structure (add_slide/move_slide/set_notes) ----
    #[schemars(
        description = "add_slide (PPTX): slide elements of the new slide (text_box | table | chart | image | shape | connector | background). Images and charts are carried over with their media parts (batch 5b)."
    )]
    pub elements: Option<Vec<SlideElement>>,
    #[schemars(
        description = "add_slide (PPTX): layout of the new slide: centeredTitle | titleAndContent (default) | twoColumn | sectionHeader | blank | titleOnly | titleAndBigContent."
    )]
    pub layout: Option<String>,
    #[schemars(
        description = "add_slide (PPTX): copy this existing slide (0-based) instead of building a new one. Mutually exclusive with elements/layout."
    )]
    pub source_slide_index: Option<usize>,
    #[schemars(
        description = "move_slide (PPTX): target position (0-based) the moved slide lands on."
    )]
    pub to_index: Option<usize>,
    #[schemars(
        description = "add_slide/set_notes (PPTX): speaker notes of the slide; an empty string clears them (set_notes)."
    )]
    pub notes: Option<String>,
}

// ============================================================================
// Structured formatting parameters (fix2-office batch 2: F-D5/F-D6/F-D7)
// ============================================================================

/// Formatting target of `operation="format"` with `format_options`.
///
/// `auto` (the default) infers the target from the single spec that is
/// present; an explicit target must match the spec that accompanies it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FormatTarget {
    /// Infer the target from the formatting spec that is present.
    Auto,
    /// Character formatting applied to matching text runs.
    Text,
    /// Paragraph formatting (align/indent/spacing/style; PPTX: align/level).
    Paragraph,
    /// Table formatting (style/border/header/widths/merge/...; DOCX only).
    Table,
    /// Document-level page settings (size/orientation/margins; DOCX only).
    Document,
    /// Slide background (solid/gradient/scheme; PPTX only, F-P11).
    Background,
}

/// Nested target addressing for `format_options`. Fields that are absent fall
/// back to the top-level selectors (`table_index`) or to `find_text`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TargetRef {
    #[schemars(description = "0-based index of the target paragraph (text/paragraph targets).")]
    pub paragraph_index: Option<usize>,
    #[schemars(
        description = "0-based index of the target table (table target; overrides the top-level table_index)."
    )]
    pub table_index: Option<usize>,
    #[schemars(
        description = "Character range (0-based, end exclusive) inside the target paragraph; requires target=\"text\"."
    )]
    pub char_range: Option<CharRange>,
}

/// Half-open character range (in characters, not bytes) for run splitting.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CharRange {
    #[schemars(description = "First character offset (0-based).")]
    pub start: u32,
    #[schemars(description = "End character offset (exclusive, must be greater than start).")]
    pub end: u32,
}

/// Character (run-level) formatting attributes.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextFormatSpec {
    #[schemars(description = "Font family name (explicit, never a theme font).")]
    pub name: Option<String>,
    #[schemars(description = "Font size in points.")]
    pub size: Option<f64>,
    #[schemars(description = "Bold (false removes an existing bold).")]
    pub bold: Option<bool>,
    #[schemars(description = "Italic (false removes an existing italic).")]
    pub italic: Option<bool>,
    #[schemars(description = "Single underline (false removes an existing underline).")]
    pub underline: Option<bool>,
    #[schemars(description = "Strikethrough (false removes an existing strikethrough).")]
    pub strike: Option<bool>,
    #[schemars(description = "Text color, \"RRGGBB\" or \"#RRGGBB\".")]
    pub color: Option<String>,
    #[schemars(
        description = "Highlight color: yellow | green | cyan | magenta | blue | red | darkBlue | darkCyan | darkGreen | darkMagenta | darkRed | darkYellow | darkGray | lightGray | black | white | none."
    )]
    pub highlight: Option<String>,
    #[schemars(description = "Superscript (mutually exclusive with subscript).")]
    pub superscript: Option<bool>,
    #[schemars(description = "Subscript (mutually exclusive with superscript).")]
    pub subscript: Option<bool>,
}

/// Paragraph-level formatting attributes. Setting any indent/spacing field
/// rebuilds that block from the spec (unset parts of the same block fall back
/// to the defaults).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ParagraphFormatSpec {
    #[schemars(description = "Paragraph alignment: left | center | right | justify.")]
    pub align: Option<String>,
    #[schemars(description = "Paragraph style id (registered when missing).")]
    pub style: Option<String>,
    #[schemars(description = "Left indent in inches.")]
    pub indent_left: Option<f64>,
    #[schemars(description = "First-line indent in inches (mutually exclusive with hanging).")]
    pub indent_first_line: Option<f64>,
    #[schemars(
        description = "Hanging indent in inches (mutually exclusive with indent_first_line)."
    )]
    pub hanging: Option<f64>,
    #[schemars(description = "Line spacing as a multiple of single spacing, e.g. 1.5.")]
    pub line_spacing: Option<f64>,
    #[schemars(description = "Space before the paragraph in points.")]
    pub space_before: Option<f64>,
    #[schemars(description = "Space after the paragraph in points.")]
    pub space_after: Option<f64>,
    #[schemars(description = "PPTX only: bullet/outline level 0-8 (written as pPr@lvl; F-P7).")]
    pub level: Option<u8>,
}

/// Document-level page settings plus the F-D8 document furniture (header,
/// footer with page-number fields, page numbering start).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentFormatSpec {
    #[schemars(description = "Page size preset: a4 | letter | legal.")]
    pub page_size: Option<String>,
    #[schemars(description = "Page orientation: portrait | landscape.")]
    pub orientation: Option<String>,
    #[schemars(description = "Page margins in inches.")]
    pub margins: Option<PageMarginsSpec>,
    #[schemars(
        description = "Header text (default header part). An empty string leaves the header unchanged."
    )]
    pub header: Option<String>,
    #[schemars(
        description = "Footer text; {page} expands to a PAGE field and {numpages} to a NUMPAGES field. An empty string leaves the footer unchanged."
    )]
    pub footer: Option<String>,
    #[schemars(
        description = "Page numbering start value (w:pgNumType/@w:start in the section properties)."
    )]
    pub page_number_start: Option<u32>,
}

/// Page margins in inches (each side optional; unset sides are left unchanged).
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PageMarginsSpec {
    #[schemars(description = "Top margin in inches.")]
    pub top: Option<f64>,
    #[schemars(description = "Bottom margin in inches.")]
    pub bottom: Option<f64>,
    #[schemars(description = "Left margin in inches.")]
    pub left: Option<f64>,
    #[schemars(description = "Right margin in inches.")]
    pub right: Option<f64>,
}

/// Core document properties (§5.10): the DOCX/PPTX `docProps/core.xml` fields
/// plus `category`, which lives in `docProps/app.xml`.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocProperties {
    #[schemars(description = "Document title (dc:title).")]
    pub title: Option<String>,
    #[schemars(description = "Author (dc:creator, mirrored to cp:lastModifiedBy).")]
    pub author: Option<String>,
    #[schemars(description = "Subject (dc:subject).")]
    pub subject: Option<String>,
    #[schemars(description = "Keywords, comma separated (cp:keywords).")]
    pub keywords: Option<String>,
    #[schemars(description = "Comments (dc:description).")]
    pub comments: Option<String>,
    #[schemars(description = "Category (docProps/app.xml extended properties).")]
    pub category: Option<String>,
}

/// Image placement for `operation="insert_image"` (F-D13). Sizes are inches;
/// when only one side is given the aspect ratio is kept.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImageOptions {
    #[schemars(
        description = "Width in inches; when the legacy image_width is also given the two must match (a mismatch is an error)."
    )]
    pub width: Option<f64>,
    #[schemars(description = "Height in inches.")]
    pub height: Option<f64>,
    #[schemars(description = "Paragraph alignment of the image: left | center | right | justify.")]
    pub align: Option<String>,
}

/// Slide background for `format_options` (PPTX, F-P11). Mirrors the
/// `elements` background entry: a solid color, an explicit gradient or one of
/// the built-in gradient schemes.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BackgroundSpec {
    #[schemars(description = "Fill kind: solid | gradient.")]
    pub kind: String,
    #[schemars(description = "Solid color \"RRGGBB\" (required for kind=solid).")]
    pub color: Option<String>,
    #[schemars(
        description = "Gradient stops, at least 2 colors spread evenly (kind=gradient; mutually exclusive with scheme)."
    )]
    pub colors: Option<Vec<String>>,
    #[schemars(
        description = "Gradient direction: to_right | to_bottom_right | to_bottom | to_bottom_left | to_left | to_top_left | to_top | to_top_right (default to_bottom)."
    )]
    pub direction: Option<String>,
    #[schemars(
        description = "Built-in gradient scheme (kind=gradient): ocean | sunset | forest | violet | graphite | sand. Mutually exclusive with colors."
    )]
    pub scheme: Option<String>,
}

/// Full formatting dictionary of `operation="format"` (DOCX + PPTX).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FormatOptions {
    #[schemars(
        description = "Formatting target: auto | text | paragraph | table | document | background."
    )]
    pub target: Option<FormatTarget>,
    #[schemars(description = "Nested target addressing (paragraph/table/char range; DOCX).")]
    pub target_ref: Option<TargetRef>,
    #[schemars(description = "Character formatting spec (target=\"text\").")]
    pub text: Option<TextFormatSpec>,
    #[schemars(description = "Paragraph formatting spec (target=\"paragraph\").")]
    pub paragraph: Option<ParagraphFormatSpec>,
    #[schemars(description = "Table formatting spec (target=\"table\").")]
    pub table: Option<TableOptions>,
    #[schemars(description = "Document page settings spec (target=\"document\").")]
    pub document: Option<DocumentFormatSpec>,
    #[schemars(description = "Slide background spec (target=\"background\"; PPTX).")]
    pub background: Option<BackgroundSpec>,
}

/// P3-A: a `blocks` array counts as "provided" only when it is non-empty
/// (empty arrays are treated as "not provided", aligned with P2-1).
pub(crate) fn blocks_provided(blocks: Option<&[ContentBlock]>) -> bool {
    blocks.is_some_and(|blocks| !blocks.is_empty())
}

/// A `properties` object counts as "provided" only when at least one field is
/// a non-empty string (empty objects and empty strings are "not provided").
pub(crate) fn properties_provided(properties: Option<&DocProperties>) -> bool {
    properties.is_some_and(|properties| {
        [
            properties.title.as_deref(),
            properties.author.as_deref(),
            properties.subject.as_deref(),
            properties.keywords.as_deref(),
            properties.comments.as_deref(),
            properties.category.as_deref(),
        ]
        .iter()
        .any(|value| value.is_some_and(|value| !value.trim().is_empty()))
    })
}

/// Resolves which formatting target `format_options` addresses.
///
/// `auto` (or an absent target) requires exactly one spec to be present; an
/// explicit target must be backed by its spec.
pub(crate) fn resolve_format_target(options: &FormatOptions) -> Result<FormatTarget, String> {
    let present: Vec<FormatTarget> = [
        (FormatTarget::Text, options.text.is_some()),
        (FormatTarget::Paragraph, options.paragraph.is_some()),
        (FormatTarget::Table, options.table.is_some()),
        (FormatTarget::Document, options.document.is_some()),
        (FormatTarget::Background, options.background.is_some()),
    ]
    .into_iter()
    .filter_map(|(target, present)| present.then_some(target))
    .collect();

    let explicit = options.target.unwrap_or(FormatTarget::Auto);
    if explicit == FormatTarget::Auto {
        return match present.as_slice() {
            [] => Err(
                "'format_options' needs a formatting spec: text | paragraph | table | document | background."
                    .to_string(),
            ),
            [only] => Ok(*only),
            _ => Err(format!(
                "'format_options' includes multiple specs ({}): set 'target' explicitly.",
                present
                    .iter()
                    .map(|target| target_name(*target))
                    .collect::<Vec<_>>()
                    .join(" | ")
            )),
        };
    }
    if present.contains(&explicit) {
        return Ok(explicit);
    }
    Err(format!(
        "target=\"{}\" requires the matching format_options.{} spec.",
        target_name(explicit),
        target_name(explicit)
    ))
}

/// Lower-case name of a concrete formatting target (schema/error text).
pub(crate) fn target_name(target: FormatTarget) -> &'static str {
    match target {
        FormatTarget::Auto => "auto",
        FormatTarget::Text => "text",
        FormatTarget::Paragraph => "paragraph",
        FormatTarget::Table => "table",
        FormatTarget::Document => "document",
        FormatTarget::Background => "background",
    }
}

/// Entry point for the Office tool.
///
/// `operation=read` dispatches to the read face, the create family to
/// [`create::handle_create`] and the edit family to [`edit::handle_edit`].
pub async fn office(
    params: Parameters<OfficeParams>,
    working_dir: &Path,
) -> Result<CallToolResult, String> {
    let params = params.0;
    let operation = params.operation.trim().to_ascii_lowercase();

    if operation == "read" {
        let contents = read::handle_read(&params, working_dir).await?;
        return Ok(CallToolResult::success(contents));
    }

    if create::CREATE_OPERATIONS.contains(&operation.as_str()) {
        return create::handle_create(params, working_dir).await;
    }

    if edit::EDIT_OPERATIONS.contains(&operation.as_str()) {
        return edit::handle_edit(params, working_dir).await;
    }

    Ok(CallToolResult::error(vec![
        rmcp::model::ContentBlock::text(format!(
            "Invalid operation '{}'. Valid operations: {}.",
            operation,
            ALL_OPERATIONS.join("|")
        )),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(operation: &str, file_type: Option<&str>, path: &str) -> OfficeParams {
        OfficeParams {
            operation: operation.to_string(),
            file_type: file_type.map(str::to_string),
            path: path.to_string(),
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

    fn result_text(result: &CallToolResult) -> String {
        result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default()
    }

    #[test]
    fn test_all_operations_cover_every_family() {
        let mut expected = vec!["read"];
        expected.extend_from_slice(create::CREATE_OPERATIONS);
        expected.extend_from_slice(edit::EDIT_OPERATIONS);
        expected.sort_unstable();
        let mut actual = ALL_OPERATIONS.to_vec();
        actual.sort_unstable();
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_office_invalid_operation() {
        let tmp = tempfile::TempDir::new().unwrap();
        let result = office(
            Parameters(params("bogus", Some("docx"), "a.docx")),
            tmp.path(),
        )
        .await
        .unwrap();
        assert_eq!(result.is_error, Some(true));
        let text = result_text(&result);
        assert!(text.contains("Invalid operation 'bogus'"), "got: {text}");
        assert!(text.contains("read|create"), "got: {text}");
    }

    #[tokio::test]
    async fn test_office_create_operation_enabled() {
        let tmp = tempfile::TempDir::new().unwrap();
        let result = office(
            Parameters(params("create", Some("docx"), "a.docx")),
            tmp.path(),
        )
        .await
        .unwrap();
        // create is dispatched to the create face (no longer "not enabled yet").
        assert!(!result.is_error.unwrap_or(false));
        let text = result_text(&result);
        assert!(!text.contains("not enabled yet"), "got: {text}");
        assert!(
            text.contains("paragraphs, blocks or markdown is required"),
            "got: {text}"
        );
    }

    #[tokio::test]
    async fn test_office_read_requires_file_type() {
        let tmp = tempfile::TempDir::new().unwrap();
        let result = office(Parameters(params("read", None, "a.docx")), tmp.path())
            .await
            .unwrap();
        assert!(!result.is_error.unwrap_or(false));
        let text = result_text(&result);
        assert!(text.contains("file_type is required"), "got: {text}");
    }

    #[tokio::test]
    async fn test_office_read_invalid_file_type() {
        let tmp = tempfile::TempDir::new().unwrap();
        let result = office(Parameters(params("read", Some("txt"), "a.txt")), tmp.path())
            .await
            .unwrap();
        assert!(!result.is_error.unwrap_or(false));
        let text = result_text(&result);
        assert!(text.contains("Invalid file_type 'txt'"), "got: {text}");
    }

    #[tokio::test]
    async fn test_office_read_invalid_read_mode() {
        let tmp = tempfile::TempDir::new().unwrap();
        let file_path = tmp.path().join("a.xlsx");
        std::fs::write(&file_path, b"not really xlsx").unwrap();
        let mut p = params("read", Some("xlsx"), &file_path.to_string_lossy());
        p.read_mode = Some("images".to_string());
        let result = office(Parameters(p), tmp.path()).await.unwrap();
        let text = result_text(&result);
        assert!(text.contains("Invalid read_mode 'images'"), "got: {text}");
        assert!(text.contains("xlsx"), "got: {text}");
    }

    // ---- fix2-office 批 2: format options resolution ----

    fn format_options(json: &str) -> FormatOptions {
        serde_json::from_str(json).expect("format options JSON")
    }

    #[test]
    fn test_resolve_format_target_auto_infers_single_spec() {
        let options = format_options(r#"{"text":{"bold":true}}"#);
        assert_eq!(
            resolve_format_target(&options).expect("auto text"),
            FormatTarget::Text
        );
        let options = format_options(r#"{"paragraph":{"align":"center"}}"#);
        assert_eq!(
            resolve_format_target(&options).expect("auto paragraph"),
            FormatTarget::Paragraph
        );
        let options = format_options(r#"{"table":{"header":true}}"#);
        assert_eq!(
            resolve_format_target(&options).expect("auto table"),
            FormatTarget::Table
        );
        let options = format_options(r#"{"document":{"orientation":"landscape"}}"#);
        assert_eq!(
            resolve_format_target(&options).expect("auto document"),
            FormatTarget::Document
        );
    }

    #[test]
    fn test_resolve_format_target_requires_a_spec() {
        let err = resolve_format_target(&format_options(r#"{}"#)).expect_err("no spec must fail");
        assert!(err.contains("needs a formatting spec"), "{err}");
    }

    #[test]
    fn test_resolve_format_target_multiple_specs_need_explicit_target() {
        let options = format_options(r#"{"text":{"bold":true},"paragraph":{"align":"center"}}"#);
        let err = resolve_format_target(&options).expect_err("ambiguous must fail");
        assert!(err.contains("multiple specs"), "{err}");
        assert!(err.contains("text") && err.contains("paragraph"), "{err}");

        let options = format_options(
            r#"{"target":"paragraph","text":{"bold":true},"paragraph":{"align":"center"}}"#,
        );
        assert_eq!(
            resolve_format_target(&options).expect("explicit paragraph"),
            FormatTarget::Paragraph
        );
    }

    #[test]
    fn test_resolve_format_target_mismatch_is_rejected() {
        let options = format_options(r#"{"target":"table","text":{"bold":true}}"#);
        let err = resolve_format_target(&options).expect_err("mismatch must fail");
        assert!(
            err.contains("target=\"table\" requires the matching format_options.table spec"),
            "{err}"
        );
    }

    // ---- fix2-office 批 3: properties / image options / end_text ----

    #[test]
    fn test_properties_provided_requires_a_non_empty_field() {
        assert!(!properties_provided(None));
        let empty: DocProperties = serde_json::from_str("{}").expect("empty properties");
        assert!(!properties_provided(Some(&empty)));
        let blank: DocProperties = serde_json::from_str(r#"{"title":"   "}"#).expect("blank");
        assert!(!properties_provided(Some(&blank)));
        let filled: DocProperties = serde_json::from_str(r#"{"author":"A"}"#).expect("author");
        assert!(properties_provided(Some(&filled)));
    }

    #[test]
    fn test_batch3_parameters_deserialize() {
        let parsed: OfficeParams = serde_json::from_str(
            r#"{"operation":"replace","path":"a.docx","end_text":"Chapter 2","image_options":{"height":2.0,"align":"center"},"properties":{"title":"t"},"format_options":{"document":{"header":"H","footer":"Page {page} of {numpages}","page_number_start":2}}}"#,
        )
        .expect("batch 3 parameters");
        assert_eq!(parsed.end_text.as_deref(), Some("Chapter 2"));
        assert_eq!(
            parsed
                .image_options
                .as_ref()
                .and_then(|options| options.height),
            Some(2.0)
        );
        assert_eq!(
            parsed
                .properties
                .as_ref()
                .and_then(|properties| properties.title.as_deref()),
            Some("t")
        );
        let document = parsed
            .format_options
            .as_ref()
            .and_then(|options| options.document.as_ref())
            .expect("document spec");
        assert_eq!(document.header.as_deref(), Some("H"));
        assert_eq!(document.page_number_start, Some(2));
        assert!(document.footer.as_deref().unwrap_or("").contains("{page}"));
    }

    // ---- fix2-office 批 4: slide elements (`slides[].elements`) ----

    #[test]
    fn test_batch4_slide_elements_deserialize_through_params() {
        let parsed: OfficeParams = serde_json::from_str(
            r#"{"operation":"create","file_type":"pptx","path":"a.pptx","slides":[{"title":"t","layout":"blank","notes":"speaker","elements":[{"type":"text_box","text":"x","font":{"size":12}},{"type":"background","kind":"solid","color":"FFFFFF"}]}]}"#,
        )
        .expect("batch 4 parameters");
        let slides = parsed.slides.expect("slides");
        assert_eq!(slides.len(), 1);
        assert_eq!(slides[0].layout.as_deref(), Some("blank"));
        assert_eq!(slides[0].notes.as_deref(), Some("speaker"));
        let elements = slides[0].elements.as_ref().expect("elements");
        assert_eq!(elements.len(), 2);
        assert!(matches!(
            elements[0],
            pptx_content::SlideElement::TextBox { .. }
        ));
        assert!(matches!(
            elements[1],
            pptx_content::SlideElement::Background { .. }
        ));
    }

    // ---- fix2-office 批 5: PPTX slide structure (add_slide/move_slide/set_notes) ----

    #[test]
    fn test_batch5_slide_structure_parameters_deserialize() {
        let parsed: OfficeParams = serde_json::from_str(
            r#"{"operation":"add_slide","path":"a.pptx","layout":"blank","source_slide_index":1,"to_index":2,"notes":"speaker","elements":[{"type":"text_box","text":"x"}]}"#,
        )
        .expect("batch 5 parameters");
        assert_eq!(parsed.layout.as_deref(), Some("blank"));
        assert_eq!(parsed.source_slide_index, Some(1));
        assert_eq!(parsed.to_index, Some(2));
        assert_eq!(parsed.notes.as_deref(), Some("speaker"));
        let elements = parsed.elements.as_deref().expect("elements");
        assert_eq!(elements.len(), 1);
        assert!(matches!(
            elements[0],
            pptx_content::SlideElement::TextBox { .. }
        ));
    }

    // ---- fix2-office 批 3b: merge_documents (F-D11) ----

    #[test]
    fn test_batch3b_merge_documents_parameters_deserialize() {
        let parsed: OfficeParams = serde_json::from_str(
            r#"{"operation":"merge_documents","path":"a.docx","merge_paths":["b.docx","c.docx"],"page_breaks":false}"#,
        )
        .expect("batch 3b parameters");
        assert_eq!(parsed.merge_paths.as_deref().map(<[String]>::len), Some(2));
        assert_eq!(parsed.page_breaks, Some(false));
    }

    // ---- fix2-office 批 6: shape index / paragraph level / background ----

    #[test]
    fn test_batch6_format_parameters_deserialize() {
        let parsed: OfficeParams = serde_json::from_str(
            r#"{"operation":"format","path":"a.pptx","shape_index":2,"format_options":{"paragraph":{"align":"center","level":3}}}"#,
        )
        .expect("batch 6 parameters");
        assert_eq!(parsed.shape_index, Some(2));
        let paragraph = parsed
            .format_options
            .as_ref()
            .and_then(|options| options.paragraph.as_ref())
            .expect("paragraph spec");
        assert_eq!(paragraph.level, Some(3));
        assert_eq!(paragraph.align.as_deref(), Some("center"));

        // The background target resolves from its spec (auto inference).
        let options: FormatOptions =
            serde_json::from_str(r#"{"background":{"kind":"gradient","scheme":"ocean"}}"#)
                .expect("background spec");
        assert_eq!(
            resolve_format_target(&options).expect("background target"),
            FormatTarget::Background
        );
        let background = options.background.as_ref().expect("background");
        assert_eq!(background.scheme.as_deref(), Some("ocean"));

        // A gradient scheme and explicit stops are both carried; the PPTX
        // layer rejects the combination at run time.
        let options: FormatOptions = serde_json::from_str(
            r#"{"background":{"kind":"gradient","scheme":"ocean","colors":["111111","222222"]}}"#,
        )
        .expect("background spec");
        let background = options.background.as_ref().expect("background");
        assert!(background.scheme.is_some() && background.colors.is_some());
    }
}

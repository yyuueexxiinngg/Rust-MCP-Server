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
pub mod pdf_pages;
pub mod pptx_content;
pub mod pptx_package;
pub mod read;

use crate::mcp::tools::write::{CellInput, SheetInput, SlideInput};
use crate::utils::file_utils::strip_unc_prefix;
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
    "pdf_rotate_page",
    "pdf_insert_page",
    "pdf_move_page",
    "pdf_extract_pages",
    "merge_documents",
    "set_properties",
    "add_slide",
    "move_slide",
    "set_notes",
    "set_chart_data",
];

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OfficeParams {
    #[schemars(
        description = "Operation: read | create | create_from_template | replace_text | insert | replace | delete | format | insert_table | insert_image | add_slide | move_slide | set_notes | set_chart_data | delete_slide | set_cell | set_properties | merge_documents | pdf_delete_page | pdf_insert_image | pdf_insert_text | pdf_replace_text | pdf_merge | pdf_rotate_page | pdf_insert_page | pdf_move_page | pdf_extract_pages."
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
        description = "Read mode: text (default, extract text) | outline (docx/pptx only: structure listing with paragraph/table/shape indices, layout and notes) | images (docx/pptx/pdf only; a PDF renders **every** page — there is no single-page image mode, `page_index` is rejected here) | with_images (docx only) | comments (docx only: comment entries with author/date/anchor paragraph) | info (docx/pptx/xlsx/ipynb: document properties + stats; pdf: PDF document metadata) | layouts (pptx only: master/layout/placeholder inventory) | paragraph (docx only: the paragraph at paragraph_index, with style/heading facts; find_text is not used by this mode and fails loudly) | search (docx/pptx: find_text + occurrence with match_case/whole_word, reporting position and context)."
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
    #[schemars(description = "XLSX: array of sheet data (mutually exclusive with csv; sheet names must be unique, case-insensitively).")]
    pub sheets: Option<Vec<SheetInput>>,
    #[schemars(description = "XLSX: CSV content to build sheets (mutually exclusive with sheets).")]
    pub csv: Option<String>,
    #[schemars(
        description = "PPTX: array of slide data. Per slide: title | content | layout | elements (text_box | table | chart | image | shape | connector | background) | notes. Elements are appended on top of title/content (D-4). A chart element accepts legend (right|left|top|bottom|none), data_labels, axis_titles {x,y} and a per-series color."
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
    #[schemars(
        description = "Text to write: replace_text replacement text (docx/pptx/xlsx) and pdf_replace_text; pdf_insert_text also takes the text to insert here."
    )]
    pub new_string: Option<String>,
    #[schemars(description = "replace_text: 1=first (default), 0=all occurrences.")]
    pub occurrence: Option<usize>,
    #[schemars(
        description = "Anchor text used to locate the insertion/replacement point (insert/replace/delete), or the search term of read_mode=\"search\". read_mode=\"paragraph\" does not accept it: it addresses one paragraph by paragraph_index only, and a call passing find_text there fails loudly."
    )]
    pub find_text: Option<String>,
    #[schemars(
        description = "Placement relative to find_text: before | after | replace | placeholder (PPTX insert only: write the p:ph placeholder named by element_type instead of adding a text box)."
    )]
    pub location: Option<String>,
    #[schemars(
        description = "Element type for delete (paragraph | table | image | heading | any) or, with location=\"placeholder\", the p:ph to fill: a placeholder type such as title | body | ctrTitle | subTitle | obj, or idx=<n>."
    )]
    pub element_type: Option<String>,
    #[schemars(
        description = "Format to apply: bold | italic | heading1..6 | strikethrough (DOCX); bold | italic | underline | strikethrough | hyperlink (PPTX)."
    )]
    pub format_type: Option<String>,
    #[schemars(
        description = "Structured formatting for operation=\"format\". DOCX targets auto | text | paragraph | table | document (nested target_ref selects the paragraph/table/cell). PPTX targets text | paragraph | table | background (text/paragraph located by find_text or shape_index; table addressed by table_index + optional row_index/col_index; F-P7/F-P11). Mutually exclusive with format_type."
    )]
    pub format_options: Option<FormatOptions>,
    #[schemars(
        description = "Table presentation options for operation=\"insert_table\" and target=\"table\" formatting. DOCX accepts style | header | header_fill | border | column_widths | align | cell_padding | merge | vertical_align | alternating_rows | alternating_fill | layout | width | cell_margins | cell_fill; PPTX insert_table accepts header | header_fill | column_widths | align | vertical_align, PPTX cell formatting accepts header_fill | cell_fill | align | vertical_align."
    )]
    pub table_options: Option<TableOptions>,
    #[schemars(
        description = "Image file path for insert_image (restricted to working directory)."
    )]
    pub image_path: Option<String>,
    #[schemars(
        description = "Image width in inches for insert_image (DOCX only). PPTX takes its geometry from 'placement'; passing image_width with a PPTX file fails."
    )]
    pub image_width: Option<f64>,
    #[schemars(description = "PPTX: slide index (0-based).")]
    pub slide_index: Option<usize>,
    #[schemars(
        description = "PPTX: address a shape by its index in p:spTree (0-based; the same order read_mode=outline reports). operation=format/delete address that shape directly; operation=replace still requires find_text to select the text inside it and uses shape_index only to narrow the search to that shape (use operation=replace_text to rewrite a shape's whole text)."
    )]
    pub shape_index: Option<usize>,
    #[schemars(
        description = "PDF: page index (0-based). read_mode=text reads just that page (an out-of-range value fails loudly); read_mode=images does not accept it — that mode renders every page; pdf_rotate_page targets it, pdf_insert_page inserts at it (0..=page count) and pdf_delete_page deletes it."
    )]    pub page_index: Option<usize>,
    #[schemars(description = "Table index (0-based) for set_cell/delete/format cell addressing.")]
    pub table_index: Option<usize>,
    #[schemars(
        description = "set_cell: row index (0-based); also the fallback row of a format target_ref.row_index. Any other operation receiving row_index/col_index fails."
    )]
    pub row_index: Option<usize>,
    #[schemars(
        description = "set_cell: column index (0-based); also the fallback column of a format target_ref.col_index."
    )]
    pub col_index: Option<usize>,
    #[schemars(description = "set_cell: new cell text.")]
    pub cell_text: Option<String>,
    #[schemars(
        description = "merge paths: source file paths to merge (PDF files for pdf_merge; DOCX files for merge_documents), each restricted to working directory. pdf_merge keeps the pages of 'path' and appends these after them."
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

    // ---- round 6 (r6-office-23): DOCX paragraph anchoring + PPTX placement ----
    #[schemars(
        description = "0-based top-level paragraph anchor: the paragraph read_mode=\"paragraph\" returns, and the anchor of insert/replace/delete (the same enumeration read_mode=outline reports as [pN]; paragraphs inside tables are not counted). Mutually exclusive with find_text, and the only anchor read_mode=\"paragraph\" accepts. For operation=\"format\" it is an alias for format_options.target_ref.paragraph_index (a differing value given in both places is an error)."
    )]
    pub paragraph_index: Option<usize>,
    #[schemars(
        description = "PPTX insert_image/insert_table geometry in inches; each side is optional and an unset side keeps the current default. Operation-scoped: any other operation receiving it fails."
    )]
    pub placement: Option<Placement>,

    // ---- round 6 (r6-office-56): chart data update (F-O7) ----
    #[schemars(
        description = "set_chart_data (PPTX): replacement data for the chart addressed by slide_index + shape_index. The chart type, the series count and the category count must match the existing chart (same-structure replacement only). Each series name replaces that series' title/legend text; an optional series color writes the series fill."
    )]
    pub chart_data: Option<ChartDataSpec>,
    #[schemars(
        description = "read_mode=\"search\": case-sensitive matching (default false = case-insensitive)."
    )]
    pub match_case: Option<bool>,
    #[schemars(
        description = "read_mode=\"search\": only match at word boundaries (default false)."
    )]
    pub whole_word: Option<bool>,

    // ---- fix2-office batch 3: document properties / image placement ----
    #[schemars(
        description = "set_properties: document properties to write (docx/pptx). operation=\"create\" also reads properties.author for the generated file's creator."
    )]
    pub properties: Option<DocProperties>,
    #[schemars(
        description = "insert_image (DOCX): image size/alignment override plus the insertion-time transforms rotation/crop/grayscale, e.g. {\"height\":2,\"align\":\"center\",\"grayscale\":true}."
    )]
    pub image_options: Option<ImageOptions>,

    // ---- fix2-office batch 5: PPTX slide structure (add_slide/move_slide/set_notes) ----
    #[schemars(
        description = "add_slide (PPTX): slide elements of the new slide (text_box | table | chart | image | shape | connector | background). Images and charts are carried over with their media parts (batch 5b). A chart element accepts legend (right|left|top|bottom|none), data_labels, axis_titles {x,y} and a per-series color."
    )]
    pub elements: Option<Vec<SlideElement>>,
    #[schemars(
        description = "add_slide (PPTX): title of the new slide. The title is written into the layout's title placeholder (D12), so a later insert with location=\"placeholder\" can address it."
    )]
    pub title: Option<String>,
    #[schemars(
        description = "add_slide (PPTX): bullet points of the new slide, written into the layout's body placeholder."
    )]
    pub content: Option<Vec<String>>,
    #[schemars(
        description = "add_slide (PPTX): layout of the new slide: centeredTitle | titleAndContent (default) | twoColumn | sectionHeader | blank | titleOnly | titleAndBigContent."
    )]
    pub layout: Option<String>,
    #[schemars(
        description = "add_slide (PPTX): copy this existing slide (0-based) instead of building a new one. Mutually exclusive with elements/layout."
    )]
    pub source_slide_index: Option<usize>,
    #[schemars(
        description = "move_slide (PPTX) / pdf_move_page: target position (0-based) the moved slide or page block lands on. pdf_move_page takes it together with page_index (a single page) or page_indices (a block moved in the given order)."
    )]
    pub to_index: Option<usize>,
    #[schemars(
        description = "add_slide/set_notes (PPTX): speaker notes of the slide; an empty string clears them (set_notes). set_notes replaces the whole notes text of the slide there is no append form."
    )]
    pub notes: Option<String>,

    // ---- round 6 (r6-pdf-a): PDF encryption + page structure ----
    #[schemars(
        description = "PDF: password for an encrypted PDF (read, set_properties and pdf_* operations). Supports RC4/AES-128/AES-256 password security; never echoed back."
    )]
    pub password: Option<String>,
    #[schemars(
        description = "pdf_rotate_page: absolute page rotation in degrees clockwise (multiple of 90, normalized to 0|90|180|270)."
    )]
    pub rotation: Option<i64>,
    #[schemars(
        description = "Page indices (0-based): pdf_extract_pages places the selected pages in this order; pdf_delete_page deletes them; pdf_move_page moves them as one block that starts at to_index (mutually exclusive with page_index). Split-mode file names use the source page number + 1."
    )]
    pub page_indices: Option<Vec<usize>>,
    #[schemars(
        description = "pdf_extract_pages: output PDF path for the single-file mode (restricted; must not exist). Mutually exclusive with output_dir."
    )]
    pub output_path: Option<String>,
    #[schemars(
        description = "pdf_extract_pages: output directory for the split mode (one PDF per selected page, restricted, created if missing). Mutually exclusive with output_path."
    )]
    pub output_dir: Option<String>,

    // ---- round 6 (r6-pdf-cd): pdf_insert_text placement / font parameters ----
    #[schemars(
        description = "pdf_insert_text: X position in PDF points from the page's left edge (default 72)."
    )]
    pub position_x: Option<f64>,
    #[schemars(
        description = "pdf_insert_text: Y position in PDF points from the page's bottom edge (default 700)."
    )]
    pub position_y: Option<f64>,
    #[schemars(
        description = "pdf_insert_text: font size in points (default 12); also sets the line advance for multi-line text (1.2 x)."
    )]
    pub font_size: Option<f64>,
    #[schemars(
        description = "pdf_insert_text: text color as \"RRGGBB\" or \"#RRGGBB\" (default black); any other value is rejected."
    )]
    pub color: Option<String>,
    #[schemars(
        description = "pdf_insert_text: optional TrueType/OpenType font file used to embed the text (restricted to the working directory). Defaults to an auto-detected system CJK font; a missing font only matters for non-Latin text."
    )]
    pub font_file: Option<String>,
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
    /// Table formatting (style/border/header/widths/merge/...; cell
    /// formatting when row_index/col_index address one cell; DOCX and PPTX).
    Table,
    /// Document-level page settings (size/orientation/margins; DOCX only).
    Document,
    /// Slide background (solid/gradient/scheme; PPTX only, F-P11).
    Background,
}

/// Nested target addressing for `format_options`. Fields that are absent fall
/// back to the top-level selectors (`table_index`, `row_index`, `col_index`)
/// or to `find_text`.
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
    #[schemars(
        description = "0-based row of the addressed cell (requires table_index; overrides the top-level row_index). Giving row_index or col_index switches target=\"table\" to cell formatting; the other side defaults to 0."
    )]
    pub row_index: Option<usize>,
    #[schemars(
        description = "0-based column of the addressed cell (requires table_index; overrides the top-level col_index)."
    )]
    pub col_index: Option<usize>,
}

/// PPTX insertion geometry in inches (each side optional). Unset sides keep
/// the operation's current default geometry.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    #[schemars(
        description = "Distance from the slide's left edge in inches (default keeps the current value)."
    )]
    pub left: Option<f64>,
    #[schemars(
        description = "Distance from the slide's top edge in inches (default keeps the current value)."
    )]
    pub top: Option<f64>,
    #[schemars(description = "Width in inches (default keeps the current value).")]
    pub width: Option<f64>,
    #[schemars(description = "Height in inches (default keeps the current value).")]
    pub height: Option<f64>,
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
/// plus `category`, which lives in `docProps/app.xml`. The last four fields
/// are PDF-only (`set_properties` on a PDF writes them into the Info
/// dictionary; docx/pptx reject them).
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
    #[schemars(
        description = "Comments (dc:description). docx/pptx only: the PDF Info dictionary has no comments field (a PDF call passing it is rejected)."
    )]
    pub comments: Option<String>,
    #[schemars(
        description = "Category (docProps/app.xml extended properties). docx/pptx only: the PDF Info dictionary has no category field (a PDF call passing it is rejected)."
    )]
    pub category: Option<String>,
    #[schemars(description = "PDF only: Info dictionary /Creator (docx/pptx reject this field).")]
    pub creator: Option<String>,
    #[schemars(description = "PDF only: Info dictionary /Producer (docx/pptx reject this field).")]
    pub producer: Option<String>,
    #[schemars(
        description = "PDF only: Info dictionary /CreationDate. Accepts YYYY-MM-DD[ HH:MM[:SS]] or a PDF date string (D:...); normalized to D:YYYYMMDDHHmmSS+HH'mm'."
    )]
    pub creation_date: Option<String>,
    #[schemars(
        description = "PDF only: Info dictionary /ModDate. Accepts YYYY-MM-DD[ HH:MM[:SS]] or a PDF date string (D:...); normalized to D:YYYYMMDDHHmmSS+HH'mm'."
    )]
    pub modification_date: Option<String>,
}

/// `chart_data` of operation=`set_chart_data` (F-O7): the replacement data of
/// one existing PPTX chart. Only a same-structure replacement is supported —
/// the chart type, the series count and the data point count must match the
/// addressed chart (a chart type change and added/removed series are rejected).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChartDataSpec {
    #[schemars(
        description = "Category labels, one per data point (must match the chart's current point count)."
    )]
    pub categories: Vec<String>,
    #[schemars(
        description = "Data series: one per existing series, in order. `name` replaces the series title/legend text (the workbook header too); `values` needs one value per category; an optional `color` is written as the series fill."
    )]
    pub series: Vec<pptx_content::SeriesSpec>,
}

/// `crop` of `image_options` (F-O12): the region of the source image that is
/// kept, in source pixels (0-based origin).
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImageCrop {
    #[schemars(description = "Left edge of the kept region in pixels.")]
    pub x: u32,
    #[schemars(description = "Top edge of the kept region in pixels.")]
    pub y: u32,
    #[schemars(description = "Width of the kept region in pixels (must fit the image).")]
    pub width: u32,
    #[schemars(description = "Height of the kept region in pixels (must fit the image).")]
    pub height: u32,
}

/// Image placement for `operation="insert_image"` (F-D13). Sizes are inches;
/// when only one side is given the aspect ratio is kept.
///
/// `rotation`, `crop` and `grayscale` are the F-O12 transforms: the image is
/// transformed in memory **at insertion time** (the source file is never
/// modified).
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
    #[schemars(
        description = "Clockwise rotation in degrees; must be a multiple of 90 (90 | 180 | 270; 0 and 360 are no-ops)."
    )]
    pub rotation: Option<i64>,
    #[schemars(
        description = "Region of the source image to insert, in source pixels (x/y/width/height must fit inside the image)."
    )]
    pub crop: Option<ImageCrop>,
    #[schemars(description = "Convert the inserted image to grayscale.")]
    pub grayscale: Option<bool>,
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
            properties.creator.as_deref(),
            properties.producer.as_deref(),
            properties.creation_date.as_deref(),
            properties.modification_date.as_deref(),
        ]
        .iter()
        .any(|value| value.is_some_and(|value| !value.trim().is_empty()))
    })
}

/// Failure text of an atomic save whose rename did not go through (N04).
///
/// The raw OS error names neither the target nor the cause — a locked file and
/// a read-only file both surface as `Access denied. (os error 5)`, which a
/// caller cannot act on. The path and the plausible cause are named instead.
/// The original file is untouched: a failed rename leaves it in place and the
/// temporary sibling is removed with it.
pub(crate) fn save_failure(path: &Path, error: &std::io::Error) -> String {
    let cause = match error.kind() {
        std::io::ErrorKind::PermissionDenied => {
            "the file may be open in another program (Word/PowerPoint) or read-only"
        }
        std::io::ErrorKind::NotFound => "the target folder no longer exists",
        _ => "the target could not be replaced",
    };
    format!(
        "Failed to write '{}': {} ({}); the file was left unchanged",
        strip_unc_prefix(&path.to_string_lossy()),
        error,
        cause
    )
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

/// Resolves the paragraph anchor of `operation="format"` from its two
/// spellings: the top-level `paragraph_index` (D-2/D-3 alias) and
/// `format_options.target_ref.paragraph_index`. One value is taken as-is, two
/// differing values fail loudly (single source of truth), no value is `None`.
pub(crate) fn resolve_paragraph_index(params: &OfficeParams) -> Result<Option<usize>, String> {
    let nested = params
        .format_options
        .as_ref()
        .and_then(|options| options.target_ref.as_ref())
        .and_then(|refs| refs.paragraph_index);
    match (params.paragraph_index, nested) {
        (Some(top), Some(nested)) if top != nested => Err(format!(
            "paragraph_index {top} and format_options.target_ref.paragraph_index {nested} disagree: pass one value (they are aliases)."
        )),
        (Some(value), _) | (_, Some(value)) => Ok(Some(value)),
        (None, None) => Ok(None),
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
pub(crate) mod test_fixtures {
    use super::OfficeParams;
    use std::path::Path;

    /// `OfficeParams` with every optional field unset, for `operation`/`path`.
    pub(crate) fn office_params(operation: &str, path: &Path) -> OfficeParams {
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
            paragraph_index: None,
            placement: None,
            properties: None,
            image_options: None,
            elements: None,
            title: None,
            content: None,
            layout: None,
            source_slide_index: None,
            to_index: None,
            notes: None,
            password: None,
            rotation: None,
            page_indices: None,
            output_path: None,
            output_dir: None,
            position_x: None,
            position_y: None,
            font_size: None,
            color: None,
            font_file: None,
            chart_data: None,
            match_case: None,
            whole_word: None,
        }
    }

    /// Build a PDF whose page `i` carries `texts[i]` (0-based; simple
    /// WinAnsi/Helvetica content so `extract_text` reads it back).
    pub(crate) fn build_test_pdf(texts: &[&str]) -> lopdf::Document {
        let mut doc = lopdf::Document::with_version("1.5");
        let pages_id = doc.new_object_id();

        let mut font = lopdf::Dictionary::new();
        font.set("Type", "Font");
        font.set("Subtype", "Type1");
        font.set("BaseFont", "Helvetica");
        font.set("Encoding", "WinAnsiEncoding");
        let font_id = doc.add_object(lopdf::Object::Dictionary(font));

        let mut page_ids = Vec::new();
        for text in texts {
            let content = format!("BT /F1 12 Tf 72 700 Td ({}) Tj ET", escape_pdf_text(text));
            let content_id = doc.add_object(lopdf::Stream::new(
                lopdf::Dictionary::new(),
                content.into_bytes(),
            ));

            let mut resources = lopdf::Dictionary::new();
            let mut fonts = lopdf::Dictionary::new();
            fonts.set("F1", font_id);
            resources.set("Font", lopdf::Object::Dictionary(fonts));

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
            page.set("Resources", lopdf::Object::Dictionary(resources));
            page.set("Contents", content_id);
            page_ids.push(doc.add_object(lopdf::Object::Dictionary(page)));
        }

        let mut pages = lopdf::Dictionary::new();
        pages.set("Type", "Pages");
        pages.set(
            "Kids",
            page_ids
                .iter()
                .map(|id| lopdf::Object::Reference(*id))
                .collect::<Vec<_>>(),
        );
        pages.set("Count", page_ids.len() as i64);
        doc.objects
            .insert(pages_id, lopdf::Object::Dictionary(pages));

        let mut catalog = lopdf::Dictionary::new();
        catalog.set("Type", "Catalog");
        catalog.set("Pages", pages_id);
        let catalog_id = doc.add_object(lopdf::Object::Dictionary(catalog));
        doc.trailer.set("Root", catalog_id);
        // The standard security handler derives its key from the file /ID;
        // both entries are the same deterministic value in this fixture.
        doc.trailer.set(
            "ID",
            lopdf::Object::Array(vec![
                lopdf::Object::string_literal(b"0123456789abcdef".to_vec()),
                lopdf::Object::string_literal(b"0123456789abcdef".to_vec()),
            ]),
        );
        doc
    }

    /// Write a plain multi-page fixture to `path`.
    pub(crate) fn write_test_pdf(path: &Path, texts: &[&str]) {
        build_test_pdf(texts).save(path).unwrap();
    }

    /// Write a fixture encrypted with the standard security handler
    /// (`EncryptionVersion::V2`, RC4-128); `user_password` may be empty.
    pub(crate) fn write_encrypted_test_pdf(
        path: &Path,
        texts: &[&str],
        user_password: &str,
        owner_password: &str,
    ) {
        let mut doc = build_test_pdf(texts);
        let state = lopdf::EncryptionState::try_from(lopdf::EncryptionVersion::V2 {
            document: &doc,
            owner_password,
            user_password,
            key_length: 128,
            permissions: lopdf::Permissions::default(),
        })
        .expect("encryption state");
        doc.encrypt(&state).expect("encrypt PDF");
        doc.save(path).unwrap();
    }

    /// Write a fixture whose indirect `/Encrypt` dictionary is hand-made:
    /// `filter` becomes `/Filter` (a name) and `version` the `/V` value.
    pub(crate) fn write_fake_encrypt_pdf(path: &Path, filter: &str, version: i64) {
        let mut doc = build_test_pdf(&["fake"]);
        let mut encrypt = lopdf::Dictionary::new();
        encrypt.set("Filter", filter);
        encrypt.set("V", version);
        encrypt.set("R", 2i64);
        encrypt.set("Length", 40i64);
        let encrypt_id = doc.add_object(lopdf::Object::Dictionary(encrypt));
        doc.trailer
            .set("Encrypt", lopdf::Object::Reference(encrypt_id));
        doc.save(path).unwrap();
    }

    /// Replace the trailer `/Info` dictionary of a saved fixture with the
    /// given entries (direct dictionary form).
    pub(crate) fn set_test_pdf_info(path: &Path, entries: &[(&str, lopdf::Object)]) {
        let mut doc = lopdf::Document::load(path).unwrap();
        let mut info = lopdf::Dictionary::new();
        for (key, value) in entries {
            info.set(*key, value.clone());
        }
        doc.trailer.set("Info", lopdf::Object::Dictionary(info));
        doc.save(path).unwrap();
    }

    fn escape_pdf_text(text: &str) -> String {
        text.replace('\\', "\\\\")
            .replace('(', "\\(")
            .replace(')', "\\)")
    }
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
            paragraph_index: None,
            placement: None,
            properties: None,
            image_options: None,
            elements: None,
            title: None,
            content: None,
            layout: None,
            source_slide_index: None,
            to_index: None,
            notes: None,
            password: None,
            rotation: None,
            page_indices: None,
            output_path: None,
            output_dir: None,
            position_x: None,
            position_y: None,
            font_size: None,
            color: None,
            font_file: None,
            chart_data: None,
            match_case: None,
            whole_word: None,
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

    // ---- round 6 batch 1 (F-O1): chart parameter surface (X-3) ----

    #[test]
    fn test_round6_chart_parameters_deserialize_through_params() {
        let parsed: OfficeParams = serde_json::from_str(
            r##"{"operation":"create","file_type":"pptx","path":"a.pptx","slides":[{"elements":[
                {"type":"chart","chart_type":"bar","title":"t","legend":"bottom","data_labels":true,
                 "axis_titles":{"x":"Quarter","y":"Revenue"},
                 "categories":["Q1"],"series":[{"name":"s","values":[1.0],"color":"#1F3864"}]}]}]}"##,
        )
        .expect("round 6 chart parameters");
        let slides = parsed.slides.expect("slides");
        let elements = slides[0].elements.as_ref().expect("elements");
        let pptx_content::SlideElement::Chart {
            legend,
            data_labels,
            axis_titles,
            series,
            ..
        } = &elements[0]
        else {
            panic!("expected a chart element: {:?}", elements[0]);
        };
        assert_eq!(legend.as_deref(), Some("bottom"));
        assert_eq!(*data_labels, Some(true));
        let titles = axis_titles.as_ref().expect("axis titles");
        assert_eq!(titles.x.as_deref(), Some("Quarter"));
        assert_eq!(titles.y.as_deref(), Some("Revenue"));
        assert_eq!(series[0].color.as_deref(), Some("#1F3864"));

        // Every legend value of §3.4 parses; unknown values are rejected by the
        // runtime validation, not by serde.
        for legend in ["right", "left", "top", "bottom", "none"] {
            let json = format!(
                r#"{{"operation":"create","file_type":"pptx","path":"a.pptx","slides":[{{"elements":[
                    {{"type":"chart","chart_type":"pie","legend":"{legend}","categories":["a"],
                      "series":[{{"name":"s","values":[1.0]}}]}}]}}]}}"#
            );
            assert!(
                serde_json::from_str::<OfficeParams>(&json).is_ok(),
                "legend '{legend}' must deserialize"
            );
        }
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

    // ---- round 6 (r6-office-23): paragraph_index / placement / row-col ----

    #[test]
    fn test_round6_office23_parameters_deserialize() {
        let parsed: OfficeParams = serde_json::from_str(
            r##"{"operation":"format","path":"a.docx","paragraph_index":3,
                "row_index":1,"col_index":2,
                "placement":{"left":1.0,"top":2.0,"width":3.0,"height":4.0},
                "format_options":{"target":"table",
                    "table":{"cell_fill":"AABBCC","alternating_rows":true,"alternating_fill":"F2F2F2",
                             "layout":"autofit","width":6.0,
                             "cell_margins":{"top":0.1,"bottom":0.2,"left":0.3,"right":0.4}},
                    "target_ref":{"table_index":0,"row_index":1,"col_index":2}}}"##,
        )
        .expect("r6-office-23 parameters");
        assert_eq!(parsed.paragraph_index, Some(3));
        assert_eq!(parsed.row_index, Some(1));
        assert_eq!(parsed.col_index, Some(2));
        let placement = parsed.placement.as_ref().expect("placement");
        assert_eq!(placement.left, Some(1.0));
        assert_eq!(placement.top, Some(2.0));
        assert_eq!(placement.width, Some(3.0));
        assert_eq!(placement.height, Some(4.0));
        let options = parsed.format_options.as_ref().expect("format options");
        let table = options.table.as_ref().expect("table spec");
        assert_eq!(table.cell_fill.as_deref(), Some("AABBCC"));
        assert_eq!(table.alternating_rows, Some(true));
        assert_eq!(table.alternating_fill.as_deref(), Some("F2F2F2"));
        assert_eq!(table.layout.as_deref(), Some("autofit"));
        assert_eq!(table.width, Some(6.0));
        let margins = table.cell_margins.as_ref().expect("cell margins");
        assert_eq!(margins.top, Some(0.1));
        assert_eq!(margins.bottom, Some(0.2));
        assert_eq!(margins.left, Some(0.3));
        assert_eq!(margins.right, Some(0.4));
        let refs = options.target_ref.as_ref().expect("target ref");
        assert_eq!(refs.table_index, Some(0));
        assert_eq!(refs.row_index, Some(1));
        assert_eq!(refs.col_index, Some(2));
    }

    // ---- round 6 (r6-office-56): chart_data / search matcher / image transforms ----

    #[test]
    fn test_round6_office56_parameters_deserialize() {
        let parsed: OfficeParams = serde_json::from_str(
            r##"{"operation":"set_chart_data","file_type":"pptx","path":"a.pptx","slide_index":0,"shape_index":1,
                 "chart_data":{"categories":["Q1","Q2"],"series":[{"name":"s","values":[1.0,2.0],"color":"#1F3864"}]}}"##,
        )
        .expect("set_chart_data parameters");
        let chart = parsed.chart_data.as_ref().expect("chart_data");
        assert_eq!(chart.categories, ["Q1", "Q2"]);
        assert_eq!(chart.series[0].name, "s");
        assert_eq!(chart.series[0].values, [1.0, 2.0]);
        assert_eq!(chart.series[0].color.as_deref(), Some("#1F3864"));

        // The chart type stays with the existing chart: a chart_type inside
        // chart_data is not part of the schema (a type change is rejected).
        let rejected = serde_json::from_str::<OfficeParams>(
            r#"{"operation":"set_chart_data","file_type":"pptx","path":"a.pptx",
                 "chart_data":{"chart_type":"pie","categories":["Q1"],"series":[{"name":"s","values":[1.0]}]}}"#,
        );
        assert!(rejected.is_err(), "chart_type must not be accepted");

        let parsed: OfficeParams = serde_json::from_str(
            r#"{"operation":"read","file_type":"docx","path":"a.docx","read_mode":"search","find_text":"x","match_case":true,"whole_word":true,"occurrence":0}"#,
        )
        .expect("search parameters");
        assert_eq!(parsed.match_case, Some(true));
        assert_eq!(parsed.whole_word, Some(true));
        assert_eq!(parsed.occurrence, Some(0));

        let parsed: OfficeParams = serde_json::from_str(
            r#"{"operation":"insert_image","file_type":"docx","path":"a.docx","image_path":"i.png",
                "image_options":{"rotation":90,"crop":{"x":1,"y":2,"width":3,"height":4},"grayscale":true}}"#,
        )
        .expect("image transform parameters");
        let options = parsed.image_options.as_ref().expect("image_options");
        assert_eq!(options.rotation, Some(90));
        assert_eq!(options.grayscale, Some(true));
        let crop = options.crop.expect("crop");
        assert_eq!((crop.x, crop.y, crop.width, crop.height), (1, 2, 3, 4));

        // A partial crop is not a valid request.
        assert!(serde_json::from_str::<OfficeParams>(
            r#"{"operation":"insert_image","file_type":"docx","path":"a.docx","image_path":"i.png",
                "image_options":{"crop":{"x":1,"y":2,"width":3}}}"#,
        )
        .is_err());
    }

    #[test]
    fn test_resolve_paragraph_index_alias_rules() {
        let mut params = test_fixtures::office_params("format", Path::new("a.docx"));
        assert_eq!(resolve_paragraph_index(&params).expect("none"), None);

        params.paragraph_index = Some(2);
        assert_eq!(resolve_paragraph_index(&params).expect("top"), Some(2));

        params.paragraph_index = None;
        params.format_options = Some(
            serde_json::from_str(r#"{"text":{"bold":true},"target_ref":{"paragraph_index":3}}"#)
                .expect("options"),
        );
        assert_eq!(resolve_paragraph_index(&params).expect("nested"), Some(3));

        params.paragraph_index = Some(3);
        assert_eq!(resolve_paragraph_index(&params).expect("agree"), Some(3));

        params.paragraph_index = Some(4);
        let err = resolve_paragraph_index(&params).expect_err("disagreement must fail");
        assert!(err.contains("disagree"), "{err}");
    }

    /// N04: a failed atomic save names the target and the plausible cause; the
    /// bare OS error (`Access denied. (os error 5)`) named neither.
    #[test]
    fn test_save_failure_names_the_path_and_the_cause() {
        let path = Path::new("C:/work/deck.pptx");
        let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let message = save_failure(path, &denied);
        assert!(message.contains("C:/work/deck.pptx"), "{message}");
        assert!(message.contains("open in another program"), "{message}");
        assert!(message.contains("read-only"), "{message}");

        let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
        let message = save_failure(path, &missing);
        assert!(message.contains("C:/work/deck.pptx"), "{message}");
        assert!(message.contains("folder no longer exists"), "{message}");
    }
}

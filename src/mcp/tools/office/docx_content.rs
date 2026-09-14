//! DOCX structured content model (`blocks`), style baseline registration, real
//! list numbering (fix2-office batch 1: F-D1/F-D2/F-D3), the document-level
//! furniture applied by `format` `target=document` (header/footer/page
//! numbering, batch 3: F-D8) and the image sizing shared with `insert_image`
//! (F-D13).
//!
//! `blocks` is mapped here to [`docx_rs::DocumentChild`] values; the DOCX
//! `create`/`insert`/`replace` operations share this single assembly point
//! (§5.5). Style registration follows §5.4 of the plan: every style and every
//! generated run carries an explicit font name and color, never a theme
//! reference — docx-rs does not write `word/theme/*` back (R-22), so theme
//! references would silently break.
//!
//! List blocks use real numbering (`w:numPr` + `w:abstractNum`/`w:num`); the
//! markdown converter shares those definitions through
//! [`markdown_list_numbering`] (F3-02 — it used to write literal `• ` text).

use crate::tool_err;
use crate::utils::file_utils::ensure_path_within_working_dir;
use crate::utils::markdown_to_docx::MarkdownListKind;
use docx_rs::*;
use rmcp::schemars::JsonSchema;
use serde::Deserialize;
use std::path::Path;

use super::{DocumentFormatSpec, ParagraphFormatSpec, TextFormatSpec};

// ============================================================================
// Data model (schemars-generating)
// ============================================================================

/// One structured DOCX content block (the `blocks` parameter).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ContentBlock {
    /// Plain paragraph; `style` names a paragraph style (registered when
    /// missing), `font` overrides character formatting.
    Paragraph {
        #[schemars(description = "Paragraph text")]
        text: String,
        #[schemars(description = "Paragraph style id, e.g. Normal or a custom style")]
        style: Option<String>,
        #[schemars(description = "Alignment: left | center | right | justify")]
        align: Option<String>,
        #[schemars(description = "Character formatting for the paragraph text")]
        font: Option<FontSpec>,
    },
    /// Heading (level 1..9) written with the registered `Heading{n}` style.
    Heading {
        #[schemars(description = "Heading level 1..9")]
        level: u8,
        #[schemars(description = "Heading text")]
        text: String,
        #[schemars(description = "Alignment: left | center | right | justify")]
        align: Option<String>,
    },
    /// Bullet or ordered list backed by real numbering definitions.
    List {
        #[schemars(description = "true = decimal numbering, false = bullet")]
        ordered: bool,
        #[schemars(description = "List items")]
        items: Vec<ListItem>,
    },
    /// Table with an optional header row.
    Table {
        #[schemars(description = "Header row cells (emphasized first row)")]
        headers: Option<Vec<String>>,
        #[schemars(description = "Data rows (arrays of cell texts)")]
        rows: Vec<Vec<String>>,
        // Boxed so the enum stays small (clippy::large_enum_variant); the JSON
        // shape and the schemars schema are unchanged.
        #[schemars(description = "Table presentation options")]
        options: Option<Box<TableOptions>>,
    },
    /// Inline image; sizes are inches (aspect ratio kept when only one is set).
    Image {
        #[schemars(description = "Image file path (restricted to the working directory)")]
        path: String,
        #[schemars(description = "Width in inches")]
        width: Option<f64>,
        #[schemars(description = "Height in inches")]
        height: Option<f64>,
        #[schemars(description = "Alignment: left | center | right | justify")]
        align: Option<String>,
    },
    /// A page break paragraph.
    PageBreak,
    /// Table-of-contents field (updated by Word on open) with an optional title.
    Toc {
        #[schemars(description = "Optional heading above the TOC")]
        title: Option<String>,
        #[schemars(description = "Deepest heading level included (default 3, max 9)")]
        max_level: Option<u8>,
    },
    /// External hyperlink paragraph (registered Hyperlink character style).
    Hyperlink {
        #[schemars(description = "Link text")]
        text: String,
        #[schemars(description = "Target URL")]
        url: String,
    },
    /// Indented, italic block quote.
    Quote {
        #[schemars(description = "Quote text")]
        text: String,
    },
    /// Monospace, shaded code block (one paragraph per line).
    Code {
        #[schemars(description = "Language hint (kept for reference only)")]
        language: Option<String>,
        #[schemars(description = "Code text (newlines split into paragraphs)")]
        text: String,
    },
}

/// One list item; `level` is the 0-based indent level (0..8).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListItem {
    #[schemars(description = "Item text")]
    pub text: String,
    #[schemars(description = "Indent level 0..8 (default 0)")]
    pub level: Option<u8>,
}

/// Explicit character formatting for a `paragraph` block.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FontSpec {
    #[schemars(description = "Font family name (explicit, never a theme font)")]
    pub name: Option<String>,
    #[schemars(description = "Font size in points")]
    pub size: Option<f64>,
    #[schemars(description = "Bold")]
    pub bold: Option<bool>,
    #[schemars(description = "Italic")]
    pub italic: Option<bool>,
    #[schemars(description = "Single underline")]
    pub underline: Option<bool>,
    #[schemars(description = "Text color, \"RRGGBB\" or \"#RRGGBB\"")]
    pub color: Option<String>,
    #[schemars(description = "Highlight color name, e.g. yellow | green | cyan")]
    pub highlight: Option<String>,
}

/// Table presentation options.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TableOptions {
    #[schemars(description = "Table style id (registered automatically when missing)")]
    pub style: Option<String>,
    #[schemars(description = "Emphasize the header row (default true when headers are given)")]
    pub header: Option<bool>,
    #[schemars(description = "Header row fill, \"RRGGBB\" (default D9E2F3)")]
    pub header_fill: Option<String>,
    #[schemars(description = "Border style for all edges: single (default) | double | none")]
    pub border: Option<BorderSpec>,
    #[schemars(description = "Column widths in inches")]
    pub column_widths: Option<Vec<f64>>,
    #[schemars(description = "Cell text alignment: left | center | right | justify")]
    pub align: Option<String>,
    #[schemars(description = "Cell padding in inches")]
    pub cell_padding: Option<f64>,
    #[schemars(description = "Cell vertical alignment: top | center | bottom")]
    pub vertical_align: Option<String>,
    #[schemars(
        description = "Merge a rectangular cell region (0-based, inclusive); the region's text moves into the top-left cell"
    )]
    pub merge: Option<MergeSpec>,
    // ---- round 6 (r6-office-23): F-O4a table depth ----
    #[schemars(
        description = "Shade alternate rows (rows 2, 4, ... counted from 1; the fill comes from alternating_fill, default F2F2F2)"
    )]
    pub alternating_rows: Option<bool>,
    #[schemars(
        description = "Alternate-row fill, \"RRGGBB\" (default F2F2F2); providing it enables the alternate-row shading"
    )]
    pub alternating_fill: Option<String>,
    #[schemars(description = "Table layout: fixed (default) | autofit")]
    pub layout: Option<String>,
    #[schemars(
        description = "Overall table width in inches (written to w:tblW as dxa; the unset default keeps the existing width/pct). With the cell branch (row_index/col_index) it is written to that cell's w:tcW instead."
    )]
    pub width: Option<f64>,
    #[schemars(
        description = "Cell padding per side in inches (sides that are not given become 0; mutually exclusive with cell_padding)"
    )]
    pub cell_margins: Option<CellMarginsSpec>,
    #[schemars(
        description = "Fill of the cell addressed with row_index/col_index (cell formatting of target=\"table\" only)"
    )]
    pub cell_fill: Option<String>,
}

/// Four-sided cell padding in inches (each side optional; sides that are not
/// given become 0 when the margins are applied).
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CellMarginsSpec {
    #[schemars(description = "Top padding in inches")]
    pub top: Option<f64>,
    #[schemars(description = "Bottom padding in inches")]
    pub bottom: Option<f64>,
    #[schemars(description = "Left padding in inches")]
    pub left: Option<f64>,
    #[schemars(description = "Right padding in inches")]
    pub right: Option<f64>,
}

/// Rectangular cell merge region (0-based, inclusive coordinates).
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MergeSpec {
    #[schemars(description = "First row of the merged region (0-based)")]
    pub start_row: usize,
    #[schemars(description = "First column of the merged region (0-based)")]
    pub start_col: usize,
    #[schemars(description = "Last row of the merged region (0-based, inclusive)")]
    pub end_row: usize,
    #[schemars(description = "Last column of the merged region (0-based, inclusive)")]
    pub end_col: usize,
}

/// Border style/color/size for a table edge.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BorderSpec {
    #[schemars(description = "Border style: single | double | none")]
    pub style: Option<String>,
    #[schemars(description = "Border color, \"RRGGBB\" (default 808080)")]
    pub color: Option<String>,
    #[schemars(description = "Border size in eighths of a point (default 4)")]
    pub size: Option<usize>,
}

// ============================================================================
// Constants
// ============================================================================

/// Explicit western font used by the registered styles.
const BODY_FONT: &str = "Calibri";
/// Explicit monospace font used by code styles and runs.
const MONO_FONT: &str = "Consolas";
/// Explicit East-Asian font used by the registered styles.
const CJK_FONT: &str = "Microsoft YaHei";
/// Explicit heading text color.
const HEADING_COLOR: &str = "1F1F1F";
/// `w:sz` values (half-points) for Heading1..Heading9.
const HEADING_SIZES: [usize; 9] = [32, 28, 26, 24, 22, 20, 18, 16, 14];
/// Code block shading fill (same value as the markdown converter).
const CODE_FILL: &str = "F0F0F0";
/// Default header row fill for tables.
/// docx-rs default page size (A4 portrait, twips) — used when the caller did
/// not pass the document's current size and no `page_size` was requested.
const DEFAULT_PAGE_SIZE_TWIPS: (u32, u32) = (11906, 16838);

const DEFAULT_HEADER_FILL: &str = "D9E2F3";
/// Default alternate-row fill (F-O4a; the fill of rows 2, 4, ... counted from 1).
const DEFAULT_ALTERNATING_FILL: &str = "F2F2F2";
/// Default table border color.
const DEFAULT_BORDER_COLOR: &str = "808080";
/// Bullet glyphs cycled across list levels.
const BULLET_CHARS: [&str; 3] = ["\u{2022}", "\u{25E6}", "\u{25AA}"];
/// `ST_HighlightColor` values accepted by `font.highlight` (canonical casing).
const HIGHLIGHT_COLORS: [&str; 17] = [
    "yellow",
    "green",
    "cyan",
    "magenta",
    "blue",
    "red",
    "darkBlue",
    "darkCyan",
    "darkGreen",
    "darkMagenta",
    "darkRed",
    "darkYellow",
    "darkGray",
    "lightGray",
    "black",
    "white",
    "none",
];
/// First numbering id the tool tries to allocate (below this, ids belong to
/// foreign definitions and the docx-rs built-in default definition).
const FIRST_CUSTOM_NUMBERING_ID: usize = 100;

/// Style ids registered by [`ensure_docx_styles`] (test/reporting aid).
#[cfg(test)]
pub(crate) const BASE_STYLE_IDS: &[&str] = &[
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
];

/// The `numId`s of the list definitions: one shared bullet id and one
/// independent ordered-list instance per ordered list **with items** (P2-3 — a
/// shared ordered id would make consecutive ordered lists continue their
/// counters instead of restarting at 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListNumberingIds {
    /// `numId` of the shared bullet definition.
    pub bullet: usize,
    /// `numId` per ordered list block with items, in block order.
    pub ordered: Vec<usize>,
}

/// The list-definition sink of the markdown face (F3-02): the definitions are
/// registered on `docx` as the converter asks for them — one reusable bullet
/// definition and one fresh `w:num` instance per ordered list — so a markdown
/// list is a real Word list whose counters restart per list.
///
/// The returned closure borrows the document; drop it before adding children.
pub(crate) fn markdown_list_numbering(
    docx: &mut Docx,
) -> impl FnMut(MarkdownListKind) -> usize + '_ {
    move |kind| match kind {
        MarkdownListKind::Bullet => ensure_numbering(docx, "bullet"),
        MarkdownListKind::Ordered => ensure_ordered_instance(docx),
    }
}

// ============================================================================
// Parameter cross-checks
// ============================================================================

/// Validates the `blocks`/`markdown` combination (D-2: explicit errors instead
/// of silent priority rules).
///
/// - `blocks: []` is rejected — an explicitly empty content source is an error
///   in every operation (create/insert/replace/template);
/// - non-empty `blocks` plus non-empty `markdown` is rejected as a conflict;
/// - an empty `markdown` string counts as "not provided" (clients commonly send
///   `""` for optional strings).
pub(crate) fn reject_markdown_and_blocks(
    markdown: Option<&str>,
    blocks: Option<&[ContentBlock]>,
) -> Result<(), String> {
    let Some(blocks) = blocks else {
        return Ok(());
    };
    if blocks.is_empty() {
        return Err(
            "'blocks' must not be empty: provide at least one block or omit 'blocks'.".to_string(),
        );
    }
    if non_empty(markdown).is_some() {
        return Err(
            "'blocks' and 'markdown' are mutually exclusive: pass exactly one content source."
                .to_string(),
        );
    }
    Ok(())
}

// ============================================================================
// Style baseline (§5.4)
// ============================================================================

/// Registers the style baseline plus every style referenced by `blocks`,
/// skipping definitions the document already carries (edit path must not
/// overwrite existing style definitions).
pub(crate) fn ensure_docx_styles(docx: &mut Docx, blocks: &[ContentBlock]) {
    let mut wanted = base_styles();
    for (id, style_type) in requested_styles(blocks) {
        if !wanted.iter().any(|style| style.style_id == id) {
            wanted.push(minimal_style(&id, style_type));
        }
    }

    let mut styles = std::mem::take(&mut docx.styles);
    for style in wanted {
        if is_style_defined(&styles, &style.style_id) {
            continue;
        }
        styles = styles.add_style(style);
    }
    docx.styles = styles;
}

/// `Normal` is always emitted by `docx_rs` while building `styles.xml`, so it
/// counts as defined even when it is absent from the in-memory style list.
fn is_style_defined(styles: &Styles, id: &str) -> bool {
    id == "Normal" || styles.find_style_by_id(id).is_some()
}

/// Style ids explicitly requested by the caller (paragraph styles + table
/// styles), with the `StyleType` each one needs.
fn requested_styles(blocks: &[ContentBlock]) -> Vec<(String, StyleType)> {
    let mut out: Vec<(String, StyleType)> = Vec::new();
    for block in blocks {
        match block {
            ContentBlock::Paragraph { style, .. } => {
                if let Some(id) = non_empty(style.as_deref()) {
                    out.push((id.to_string(), StyleType::Paragraph));
                }
            }
            ContentBlock::Table { options, .. } => {
                if let Some(id) = options
                    .as_ref()
                    .and_then(|options| non_empty(options.style.as_deref()))
                {
                    out.push((id.to_string(), StyleType::Table));
                }
            }
            _ => {}
        }
    }
    out
}

fn minimal_style(id: &str, style_type: StyleType) -> Style {
    if style_type == StyleType::Table {
        return Style::new(id, StyleType::Table)
            .name(id)
            .table_property(TableProperty::new());
    }
    if style_type == StyleType::Character {
        return Style::new(id, StyleType::Character)
            .name(id)
            .fonts(body_fonts());
    }
    Style::new(id, StyleType::Paragraph)
        .name(id)
        .based_on("Normal")
}

fn base_styles() -> Vec<Style> {
    let mut styles: Vec<Style> = (1..=9).map(heading_style).collect();
    styles.push(
        Style::new("Title", StyleType::Paragraph)
            .name("Title")
            .based_on("Normal")
            .next("Normal")
            .size(56)
            .bold()
            .color(HEADING_COLOR)
            .fonts(body_fonts()),
    );
    styles.push(
        Style::new("Subtitle", StyleType::Paragraph)
            .name("Subtitle")
            .based_on("Normal")
            .size(28)
            .italic()
            .color("595959")
            .fonts(body_fonts()),
    );
    styles.push(
        Style::new("Quote", StyleType::Paragraph)
            .name("Quote")
            .based_on("Normal")
            .size(22)
            .italic()
            .color("404040")
            .indent(Some(720), None, None, None)
            .fonts(body_fonts()),
    );
    styles.push(
        Style::new("CodeBlock", StyleType::Paragraph)
            .name("Code Block")
            .based_on("Normal")
            .size(20)
            .fonts(mono_fonts()),
    );
    styles.push(
        Style::new("Hyperlink", StyleType::Character)
            .name("Hyperlink")
            .color("0563C1")
            .underline("single")
            .fonts(body_fonts()),
    );
    styles
}

fn heading_style(level: usize) -> Style {
    let size = HEADING_SIZES[level.saturating_sub(1).min(HEADING_SIZES.len() - 1)];
    Style::new(format!("Heading{level}"), StyleType::Paragraph)
        .name(format!("Heading {level}"))
        .based_on("Normal")
        .next("Normal")
        .size(size)
        .bold()
        .color(HEADING_COLOR)
        .fonts(body_fonts())
        .outline_lvl(level - 1)
}

fn body_fonts() -> RunFonts {
    RunFonts::new()
        .ascii(BODY_FONT)
        .hi_ansi(BODY_FONT)
        .east_asia(CJK_FONT)
}

fn mono_fonts() -> RunFonts {
    RunFonts::new()
        .ascii(MONO_FONT)
        .hi_ansi(MONO_FONT)
        .east_asia(CJK_FONT)
}

// ============================================================================
// Real list numbering (F-D3)
// ============================================================================

/// `true` when any block needs the shared list numbering definitions.
pub(crate) fn blocks_need_numbering(blocks: &[ContentBlock]) -> bool {
    blocks.iter().any(|block| match block {
        ContentBlock::List { items, .. } => !items.is_empty(),
        _ => false,
    })
}

/// Ensures the bullet definition and one independent ordered-list numbering
/// instance per ordered list block (P2-3), returning the ids in block order.
/// Existing definitions in an edited document are reused where possible; the
/// ordered instances themselves are always fresh so each list restarts at 1.
pub(crate) fn ensure_list_numbering(docx: &mut Docx, blocks: &[ContentBlock]) -> ListNumberingIds {
    let ordered_lists = blocks
        .iter()
        .filter(|block| {
            matches!(block, ContentBlock::List { ordered: true, items } if !items.is_empty())
        })
        .count();
    ListNumberingIds {
        bullet: ensure_numbering(docx, "bullet"),
        ordered: (0..ordered_lists)
            .map(|_| ensure_ordered_instance(docx))
            .collect(),
    }
}

/// Adds a fresh `w:num` instance (new counter) over the shared decimal
/// abstract definition, creating that definition when the document has none.
fn ensure_ordered_instance(docx: &mut Docx) -> usize {
    let abstract_id = match decimal_abstract_id(&docx.numberings) {
        Some(id) => id,
        None => {
            let id = next_free_numbering_id(&docx.numberings, FIRST_CUSTOM_NUMBERING_ID);
            let numberings = std::mem::take(&mut docx.numberings);
            docx.numberings = numberings.add_abstract_numbering(ordered_abstract_numbering(id));
            id
        }
    };
    let numberings = std::mem::take(&mut docx.numberings);
    let num_id = next_free_numbering_id(&numberings, FIRST_CUSTOM_NUMBERING_ID);
    docx.numberings = numberings.add_numbering(Numbering::new(num_id, abstract_id));
    num_id
}

/// Abstract definition whose first level uses decimal numbering, if any.
fn decimal_abstract_id(numberings: &Numberings) -> Option<usize> {
    numberings
        .abstract_nums
        .iter()
        .find(|abstract_num| {
            abstract_num
                .levels
                .first()
                .is_some_and(|level| level.format.val == "decimal")
        })
        .map(|abstract_num| abstract_num.id)
}

fn ensure_numbering(docx: &mut Docx, format: &str) -> usize {
    if let Some(id) = reusable_numbering_id(&docx.numberings, format) {
        return id;
    }
    let id = next_free_numbering_id(&docx.numberings, FIRST_CUSTOM_NUMBERING_ID);
    let abstract_num = if format == "bullet" {
        bullet_abstract_numbering(id)
    } else {
        ordered_abstract_numbering(id)
    };
    let numberings = std::mem::take(&mut docx.numberings);
    docx.numberings = numberings
        .add_abstract_numbering(abstract_num)
        .add_numbering(Numbering::new(id, id));
    id
}

/// A definition is reusable when its abstract numbering starts with the
/// requested `w:numFmt` (bullet vs decimal).
fn reusable_numbering_id(numberings: &Numberings, format: &str) -> Option<usize> {
    numberings.numberings.iter().find_map(|numbering| {
        numberings
            .abstract_nums
            .iter()
            .find(|abstract_num| abstract_num.id == numbering.abstract_num_id)
            .filter(|abstract_num| {
                abstract_num
                    .levels
                    .first()
                    .is_some_and(|level| level.format.val == format)
            })
            .map(|_| numbering.id)
    })
}

/// Lowest free id across both numbering tables (abstract definitions and
/// `w:num` instances share one id space in the writer's numbering part).
///
/// `pub(crate)`: the F-D11 merge path re-bases source numbering definitions
/// with the same allocator instead of carrying a parallel copy.
pub(crate) fn next_free_numbering_id(numberings: &Numberings, start: usize) -> usize {
    let taken = |id: usize| {
        numberings.abstract_nums.iter().any(|num| num.id == id)
            || numberings.numberings.iter().any(|num| num.id == id)
    };
    let mut id = start;
    while taken(id) {
        id += 1;
    }
    id
}

fn bullet_abstract_numbering(id: usize) -> AbstractNumbering {
    let mut abstract_num = AbstractNumbering::new(id);
    for level in 0..9 {
        abstract_num = abstract_num.add_level(
            Level::new(
                level,
                Start::new(1),
                NumberFormat::new("bullet"),
                LevelText::new(BULLET_CHARS[level % BULLET_CHARS.len()]),
                LevelJc::new("left"),
            )
            .indent(
                Some(level_indent(level)),
                Some(SpecialIndentType::Hanging(360)),
                None,
                None,
            ),
        );
    }
    abstract_num
}

fn ordered_abstract_numbering(id: usize) -> AbstractNumbering {
    let mut abstract_num = AbstractNumbering::new(id);
    for level in 0..9 {
        abstract_num = abstract_num.add_level(
            Level::new(
                level,
                Start::new(1),
                NumberFormat::new("decimal"),
                LevelText::new(format!("%{}.", level + 1)),
                LevelJc::new("left"),
            )
            .indent(
                Some(level_indent(level)),
                Some(SpecialIndentType::Hanging(360)),
                None,
                None,
            ),
        );
    }
    abstract_num
}

fn level_indent(level: usize) -> i32 {
    720 * (level as i32 + 1)
}

// ============================================================================
// Blocks -> DOCX children
// ============================================================================

/// Converts `blocks` into DOCX document children (the shared assembly point of
/// `create`/`insert`/`replace`). `numbering` must come from
/// [`ensure_list_numbering`] on the same document; list blocks fail loudly
/// when it is missing instead of writing a dangling `w:numId`.
pub(crate) fn blocks_to_children(
    blocks: &[ContentBlock],
    working_dir: &Path,
    numbering: Option<&ListNumberingIds>,
) -> Result<Vec<DocumentChild>, String> {
    let mut children: Vec<DocumentChild> = Vec::new();
    let mut ordered_cursor = 0usize;
    for (index, block) in blocks.iter().enumerate() {
        let mapped = block_to_children(block, working_dir, numbering, &mut ordered_cursor)
            .map_err(|e| format!("blocks[{}]: {}", index, e))?;
        children.extend(mapped);
    }
    Ok(children)
}

fn block_to_children(
    block: &ContentBlock,
    working_dir: &Path,
    numbering: Option<&ListNumberingIds>,
    ordered_cursor: &mut usize,
) -> Result<Vec<DocumentChild>, String> {
    match block {
        ContentBlock::Paragraph {
            text,
            style,
            align,
            font,
        } => {
            let mut para = Paragraph::new();
            if let Some(style) = non_empty(style.as_deref()) {
                para = para.style(style);
            }
            if let Some(align) = non_empty(align.as_deref()) {
                para = para.align(parse_alignment(align)?);
            }
            let run = run_with_font(text, font.as_ref())?;
            Ok(vec![DocumentChild::Paragraph(Box::new(para.add_run(run)))])
        }
        ContentBlock::Heading { level, text, align } => {
            let level = (*level).clamp(1, 9) as usize;
            let mut para = Paragraph::new()
                .style(&format!("Heading{level}"))
                .outline_lvl(level - 1);
            if let Some(align) = non_empty(align.as_deref()) {
                para = para.align(parse_alignment(align)?);
            }
            Ok(vec![DocumentChild::Paragraph(Box::new(
                para.add_run(Run::new().add_text(text)),
            ))])
        }
        ContentBlock::List { ordered, items } => {
            if items.is_empty() {
                return Ok(Vec::new());
            }
            let numbering = numbering.ok_or_else(|| {
                "list blocks require list numbering definitions to be registered".to_string()
            })?;
            let num_id = if *ordered {
                let id = numbering
                    .ordered
                    .get(*ordered_cursor)
                    .copied()
                    .ok_or_else(|| {
                        "ordered list numbering definitions are missing for this list".to_string()
                    })?;
                *ordered_cursor += 1;
                id
            } else {
                numbering.bullet
            };
            Ok(items
                .iter()
                .map(|item| {
                    let level = item.level.unwrap_or(0).min(8) as usize;
                    let para = Paragraph::new()
                        .numbering(NumberingId::new(num_id), IndentLevel::new(level))
                        .add_run(Run::new().add_text(&item.text));
                    DocumentChild::Paragraph(Box::new(para))
                })
                .collect())
        }
        ContentBlock::Table {
            headers,
            rows,
            options,
        } => Ok(vec![DocumentChild::Table(Box::new(build_table(
            headers.as_deref(),
            rows,
            options.as_deref(),
        )?))]),
        ContentBlock::Image {
            path,
            width,
            height,
            align,
        } => {
            let pic = load_image_pic(path, *width, *height, working_dir)?;
            let mut para = Paragraph::new();
            if let Some(align) = non_empty(align.as_deref()) {
                para = para.align(parse_alignment(align)?);
            }
            Ok(vec![DocumentChild::Paragraph(Box::new(
                para.add_run(Run::new().add_image(pic)),
            ))])
        }
        ContentBlock::PageBreak => Ok(vec![DocumentChild::Paragraph(Box::new(
            Paragraph::new().add_run(Run::new().add_break(BreakType::Page)),
        ))]),
        ContentBlock::Toc { title, max_level } => {
            let max_level = max_level.unwrap_or(3).clamp(1, 9) as usize;
            let mut children: Vec<DocumentChild> = Vec::new();
            if let Some(title) = non_empty(title.as_deref()) {
                children.push(DocumentChild::Paragraph(Box::new(
                    Paragraph::new()
                        .style("Title")
                        .add_run(Run::new().add_text(title)),
                )));
            }
            children.push(DocumentChild::TableOfContents(Box::new(
                TableOfContents::new()
                    .heading_styles_range(1, max_level)
                    .dirty(),
            )));
            Ok(children)
        }
        ContentBlock::Hyperlink { text, url } => {
            let url = url.trim();
            if url.is_empty() {
                return Err("hyperlink url must not be empty".to_string());
            }
            let link = Hyperlink::new(url.to_string(), HyperlinkType::External)
                .add_run(Run::new().add_text(text).style("Hyperlink"));
            Ok(vec![DocumentChild::Paragraph(Box::new(
                Paragraph::new().add_hyperlink(link),
            ))])
        }
        ContentBlock::Quote { text } => Ok(vec![DocumentChild::Paragraph(Box::new(
            Paragraph::new()
                .style("Quote")
                .indent(Some(720), None, None, None)
                .add_run(Run::new().add_text(text)),
        ))]),
        ContentBlock::Code { text, .. } => {
            let lines: Vec<&str> = if text.is_empty() {
                vec![""]
            } else {
                text.split('\n').collect()
            };
            Ok(lines
                .into_iter()
                .map(|line| {
                    let mut para = Paragraph::new()
                        .style("CodeBlock")
                        .add_run(Run::new().add_text(line).fonts(mono_fonts()).size(20));
                    para.property = para
                        .property
                        .shading(Shading::new().fill(CODE_FILL).shd_type(ShdType::Clear));
                    DocumentChild::Paragraph(Box::new(para))
                })
                .collect())
        }
    }
}

fn run_with_font(text: &str, font: Option<&FontSpec>) -> Result<Run, String> {
    let mut run = Run::new().add_text(text);
    let Some(font) = font else {
        return Ok(run);
    };
    if let Some(name) = non_empty(font.name.as_deref()) {
        run = run.fonts(RunFonts::new().ascii(name).hi_ansi(name).east_asia(name));
    }
    if let Some(size) = font.size {
        if !size.is_finite() || size <= 0.0 {
            return Err(format!(
                "font.size must be a positive point size, got {}",
                size
            ));
        }
        run = run.size((size * 2.0).round() as usize);
    }
    if font.bold == Some(true) {
        run = run.bold();
    }
    if font.italic == Some(true) {
        run = run.italic();
    }
    if font.underline == Some(true) {
        run = run.underline("single");
    }
    if let Some(color) = normalize_color(font.color.as_deref())? {
        run = run.color(color);
    }
    if let Some(highlight) = normalize_highlight(font.highlight.as_deref())? {
        run = run.highlight(highlight);
    }
    Ok(run)
}

// ============================================================================
// Tables
// ============================================================================

fn build_table(
    headers: Option<&[String]>,
    rows: &[Vec<String>],
    options: Option<&TableOptions>,
) -> Result<Table, String> {
    let columns = rows
        .iter()
        .map(Vec::len)
        .chain(headers.map(<[String]>::len))
        .max()
        .unwrap_or(0);
    if columns == 0 {
        return Err("table block needs at least one header or row cell".to_string());
    }

    let header_fill = normalize_color(
        options
            .and_then(|options| options.header_fill.as_deref())
            .or(Some(DEFAULT_HEADER_FILL)),
    )?
    .unwrap_or_else(|| DEFAULT_HEADER_FILL.to_string());
    let table_style = options.and_then(|options| non_empty(options.style.as_deref()));
    if options.and_then(|options| options.header) == Some(true) && headers.is_none() {
        return Err(
            "table options.header=true requires a 'headers' list (or drop the option)".to_string(),
        );
    }
    let emphasize_header = options
        .and_then(|options| options.header)
        .unwrap_or(headers.is_some());
    let cell_align = match options.and_then(|options| non_empty(options.align.as_deref())) {
        Some(align) => Some(parse_alignment(align)?),
        None => None,
    };
    let vertical_align =
        match options.and_then(|options| non_empty(options.vertical_align.as_deref())) {
            Some(value) => Some(parse_vertical_align(value)?),
            None => None,
        };
    let column_widths = column_widths(options, columns)?;
    validate_table_options(options)?;
    let table_layout = match options.and_then(|options| non_empty(options.layout.as_deref())) {
        Some(value) => Some(parse_table_layout(value)?),
        None => None,
    };

    let mut table = Table::new(Vec::new());
    if let Some(headers) = headers {
        let cells = (0..columns).map(|column| {
            let text = headers.get(column).map(String::as_str).unwrap_or("");
            table_cell(
                text,
                emphasize_header,
                &header_fill,
                cell_align,
                vertical_align,
                column_widths.as_deref(),
                column,
            )
        });
        table = table.add_row(TableRow::new(cells.collect()));
    }
    for row in rows {
        let cells = (0..columns).map(|column| {
            let text = row.get(column).map(String::as_str).unwrap_or("");
            table_cell(
                text,
                false,
                &header_fill,
                cell_align,
                vertical_align,
                column_widths.as_deref(),
                column,
            )
        });
        table = table.add_row(TableRow::new(cells.collect()));
    }

    table = apply_table_borders(table, options.and_then(|options| options.border.as_ref()))?;
    if let Some(style) = table_style {
        table = table.style(style);
    }
    if let Some(padding) = options.and_then(|options| options.cell_padding) {
        let dxa = inches_to_dxa(padding)?;
        table = table.margins(TableCellMargins::new().margin(dxa, dxa, dxa, dxa));
    } else if let Some(margins) = options.and_then(|options| options.cell_margins.as_ref()) {
        table = table.margins(cell_margins(margins)?);
    }
    if let Some(widths) = column_widths {
        table = table.layout(TableLayoutType::Fixed).set_grid(widths);
    } else {
        table = table.width(5000, WidthType::Pct);
    }
    // F-O4a: the explicitly given layout/width apply after the defaults, so
    // they supersede them (an absent field keeps the default unchanged).
    if let Some(layout) = table_layout {
        table = table.layout(layout);
    }
    if let Some(width) = options.and_then(|options| options.width) {
        table = table.width(inches_to_dxa(width)?, WidthType::Dxa);
    }
    if let Some(fill) = alternating_row_fill(options)? {
        apply_alternating_row_fill(&mut table, &fill);
    }
    if let Some(merge) = options.and_then(|options| options.merge.as_ref()) {
        apply_merge(&mut table, merge)?;
    }
    Ok(table)
}

#[allow(clippy::too_many_arguments)]
fn table_cell(
    text: &str,
    header: bool,
    header_fill: &str,
    cell_align: Option<AlignmentType>,
    vertical_align: Option<VAlignType>,
    column_widths: Option<&[usize]>,
    column: usize,
) -> TableCell {
    let mut run = Run::new().add_text(text);
    if header {
        run = run.bold();
    }
    let mut para = Paragraph::new().add_run(run);
    if let Some(align) = cell_align {
        para = para.align(align);
    }
    let mut cell = TableCell::new().add_paragraph(para);
    if header {
        cell = cell.shading(Shading::new().fill(header_fill).shd_type(ShdType::Clear));
    }
    if let Some(vertical_align) = vertical_align {
        cell = cell.vertical_align(vertical_align);
    }
    if let Some(width) = column_widths.and_then(|widths| widths.get(column)) {
        cell = cell.width(*width, WidthType::Dxa);
    }
    cell
}

/// Column widths in dxa; `None` when `options.column_widths` is unset.
fn column_widths(
    options: Option<&TableOptions>,
    columns: usize,
) -> Result<Option<Vec<usize>>, String> {
    let Some(widths) = options.and_then(|options| options.column_widths.as_ref()) else {
        return Ok(None);
    };
    if widths.len() != columns {
        return Err(format!(
            "table options.column_widths has {} entr(ies) but the table has {} column(s)",
            widths.len(),
            columns
        ));
    }
    let mut dxa = Vec::with_capacity(widths.len());
    for width in widths {
        dxa.push(inches_to_dxa(*width)?);
    }
    Ok(Some(dxa))
}

/// F-O4a cross-field validation shared by every `TableOptions` application
/// site (new table, existing table, addressed cell). `cell_padding` and
/// `cell_margins` are two spellings of the same table-level property, so
/// giving both fails loudly instead of one being silently dropped.
fn validate_table_options(options: Option<&TableOptions>) -> Result<(), String> {
    let Some(options) = options else {
        return Ok(());
    };
    if options.cell_padding.is_some() && options.cell_margins.is_some() {
        return Err(
            "table options.cell_padding and table options.cell_margins are mutually exclusive: cell_margins sets the four sides independently."
                .to_string(),
        );
    }
    Ok(())
}

/// Parses the `layout` value of [`TableOptions`].
fn parse_table_layout(value: &str) -> Result<TableLayoutType, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "fixed" => Ok(TableLayoutType::Fixed),
        "autofit" => Ok(TableLayoutType::Autofit),
        other => Err(format!(
            "Invalid table layout '{other}': use fixed | autofit."
        )),
    }
}

/// Maps `cell_margins` (four independent sides in inches) onto the docx-rs
/// margins structure. `TableCellMargins::margin` takes `(top, right, bottom,
/// left)`; sides that are not given become 0.
fn cell_margins(margins: &CellMarginsSpec) -> Result<TableCellMargins, String> {
    let side = |value: Option<f64>| match value {
        Some(value) => inches_to_dxa(value),
        None => Ok(0),
    };
    Ok(TableCellMargins::new().margin(
        side(margins.top)?,
        side(margins.right)?,
        side(margins.bottom)?,
        side(margins.left)?,
    ))
}

/// Fill of the alternate rows (rows 2, 4, ... counted from 1), when
/// `alternating_rows` is enabled; an explicit `alternating_fill` enables it.
fn alternating_row_fill(options: Option<&TableOptions>) -> Result<Option<String>, String> {
    let Some(options) = options else {
        return Ok(None);
    };
    let enabled = options
        .alternating_rows
        .unwrap_or(options.alternating_fill.is_some());
    if !enabled {
        return Ok(None);
    }
    Ok(Some(
        normalize_color(options.alternating_fill.as_deref())?
            .unwrap_or_else(|| DEFAULT_ALTERNATING_FILL.to_string()),
    ))
}

/// Shades the alternate rows (0-based odd indices — rows 2, 4, ... counted
/// from 1, mirroring the W library's `apply_alternating_row_shading`).
fn apply_alternating_row_fill(table: &mut Table, fill: &str) {
    for (index, row) in table.rows.iter_mut().enumerate() {
        if index % 2 == 0 {
            continue;
        }
        let TableChild::TableRow(row) = row;
        for cell in row.cells.iter_mut() {
            let TableRowChild::TableCell(cell) = cell;
            cell.property = cell
                .property
                .clone()
                .shading(Shading::new().fill(fill).shd_type(ShdType::Clear));
        }
    }
}

/// Applies the cell-scoped subset of `TableOptions` to one addressed cell
/// (F-O4a: `format` with `row_index`/`col_index`). The supported fields are
/// `cell_fill | border | vertical_align | width`; every table-level field
/// fails loudly instead of being silently dropped.
pub(crate) fn apply_table_options_to_cell(
    cell: &mut TableCell,
    options: &TableOptions,
) -> Result<(), String> {
    for (field, present) in [
        ("style", options.style.is_some()),
        ("header", options.header.is_some()),
        ("header_fill", options.header_fill.is_some()),
        ("column_widths", options.column_widths.is_some()),
        ("align", options.align.is_some()),
        ("cell_padding", options.cell_padding.is_some()),
        ("merge", options.merge.is_some()),
        ("alternating_rows", options.alternating_rows.is_some()),
        ("alternating_fill", options.alternating_fill.is_some()),
        ("layout", options.layout.is_some()),
        ("cell_margins", options.cell_margins.is_some()),
    ] {
        if present {
            return Err(format!(
                "table options.{field} applies to the whole table: cell formatting (row_index/col_index) supports cell_fill | border | vertical_align | width."
            ));
        }
    }
    if let Some(fill) = normalize_color(options.cell_fill.as_deref())? {
        *cell = cell
            .clone()
            .shading(Shading::new().fill(fill.as_str()).shd_type(ShdType::Clear));
    }
    match border_spec_action(options.border.as_ref(), false)? {
        BorderAction::Keep => {}
        BorderAction::Clear => *cell = cell.clone().clear_all_border(),
        BorderAction::Set {
            border_type,
            color,
            size,
        } => {
            *cell = cell
                .clone()
                .set_borders(cell_borders(border_type, &color, size));
        }
    }
    if let Some(value) = non_empty(options.vertical_align.as_deref()) {
        *cell = cell.clone().vertical_align(parse_vertical_align(value)?);
    }
    if let Some(width) = options.width {
        *cell = cell.clone().width(inches_to_dxa(width)?, WidthType::Dxa);
    }
    Ok(())
}

fn apply_table_borders(mut table: Table, border: Option<&BorderSpec>) -> Result<Table, String> {
    match border_spec_action(border, true)? {
        BorderAction::Keep => {}
        BorderAction::Clear => table = table.clear_all_border(),
        BorderAction::Set {
            border_type,
            color,
            size,
        } => table = table.set_borders(table_borders(border_type, &color, size)),
    }
    Ok(table)
}

/// What a `TableOptions.border` spec asks for.
enum BorderAction {
    /// Leave the current borders untouched (no spec was given).
    Keep,
    /// Remove the borders (`border.style="none"`).
    Clear,
    /// Apply this border to every edge.
    Set {
        border_type: BorderType,
        color: String,
        size: usize,
    },
}

/// Parses a border spec. `default_single` reproduces the "new tables get
/// single borders when the option is absent" behaviour of [`build_table`];
/// edits of existing tables and cells keep their borders when the option is
/// absent.
fn border_spec_action(
    border: Option<&BorderSpec>,
    default_single: bool,
) -> Result<BorderAction, String> {
    let Some(border) = border else {
        return if default_single {
            Ok(BorderAction::Set {
                border_type: BorderType::Single,
                color: DEFAULT_BORDER_COLOR.to_string(),
                size: 4,
            })
        } else {
            Ok(BorderAction::Keep)
        };
    };
    let style = non_empty(border.style.as_deref())
        .unwrap_or("single")
        .to_ascii_lowercase();
    if style == "none" {
        return Ok(BorderAction::Clear);
    }
    let border_type = match style.as_str() {
        "single" => BorderType::Single,
        "double" => BorderType::Double,
        other => {
            return Err(format!(
                "Invalid table border style '{}': use single | double | none.",
                other
            ))
        }
    };
    let color = normalize_color(border.color.as_deref())?
        .unwrap_or_else(|| DEFAULT_BORDER_COLOR.to_string());
    let size = border.size.unwrap_or(4);
    Ok(BorderAction::Set {
        border_type,
        color,
        size,
    })
}

/// The same border spec applied to the four edges of one cell.
fn cell_borders(border_type: BorderType, color: &str, size: usize) -> TableCellBorders {
    let mut borders = TableCellBorders::with_empty();
    for position in [
        TableCellBorderPosition::Top,
        TableCellBorderPosition::Left,
        TableCellBorderPosition::Bottom,
        TableCellBorderPosition::Right,
    ] {
        borders = borders.set(
            TableCellBorder::new(position)
                .border_type(border_type)
                .color(color.to_string())
                .size(size),
        );
    }
    borders
}

/// The same border spec applied to all six table edges.
fn table_borders(border_type: BorderType, color: &str, size: usize) -> TableBorders {
    let mut borders = TableBorders::new();
    for position in [
        TableBorderPosition::Top,
        TableBorderPosition::Left,
        TableBorderPosition::Bottom,
        TableBorderPosition::Right,
        TableBorderPosition::InsideH,
        TableBorderPosition::InsideV,
    ] {
        borders = borders.set(
            TableBorder::new(position)
                .border_type(border_type)
                .color(color.to_string())
                .size(size),
        );
    }
    borders
}

/// Applies `TableOptions` to an **existing** table (F-D4/F-D6/F-O4a). Absent
/// options leave the corresponding table aspect untouched; a merge is applied
/// last so the coordinate checks see the unmerged grid.
pub(crate) fn apply_table_options_to_table(
    table: &mut Table,
    options: &TableOptions,
) -> Result<(), String> {
    validate_table_options(Some(options))?;
    if options.cell_fill.is_some() {
        return Err(
            "table options.cell_fill addresses one cell: it is only used by cell formatting (operation=\"format\" with row_index/col_index)."
                .to_string(),
        );
    }
    if let Some(style) = non_empty(options.style.as_deref()) {
        table.property = table.property.clone().style(style);
    }
    match border_spec_action(options.border.as_ref(), false)? {
        BorderAction::Keep => {}
        BorderAction::Clear => table.property = table.property.clone().clear_all_border(),
        BorderAction::Set {
            border_type,
            color,
            size,
        } => {
            table.property =
                table
                    .property
                    .clone()
                    .set_borders(table_borders(border_type, &color, size))
        }
    }
    if let Some(padding) = options.cell_padding {
        let dxa = inches_to_dxa(padding)?;
        table.property = table
            .property
            .clone()
            .set_margins(TableCellMargins::new().margin(dxa, dxa, dxa, dxa));
    } else if let Some(margins) = options.cell_margins.as_ref() {
        table.property = table.property.clone().set_margins(cell_margins(margins)?);
    }
    if let Some(layout) = non_empty(options.layout.as_deref()) {
        table.property = table.property.clone().layout(parse_table_layout(layout)?);
    }
    if let Some(width) = options.width {
        table.property = table
            .property
            .clone()
            .width(inches_to_dxa(width)?, WidthType::Dxa);
    }
    if let Some(widths) = options.column_widths.as_ref() {
        let dxa = existing_table_column_widths(table, widths)?;
        table.grid = dxa.clone();
        for row in table.rows.iter_mut() {
            let TableChild::TableRow(row) = row;
            if row.cells.len() != dxa.len() {
                // Rows shrunk by an earlier merge keep per-cell spans.
                continue;
            }
            for (cell, width) in row.cells.iter_mut().zip(dxa.iter()) {
                let TableRowChild::TableCell(cell) = cell;
                cell.property = cell.property.clone().width(*width, WidthType::Dxa);
            }
        }
    }
    let cell_align = match non_empty(options.align.as_deref()) {
        Some(align) => Some(parse_alignment(align)?),
        None => None,
    };
    let vertical_align = match non_empty(options.vertical_align.as_deref()) {
        Some(value) => Some(parse_vertical_align(value)?),
        None => None,
    };
    for row in table.rows.iter_mut() {
        let TableChild::TableRow(row) = row;
        for cell in row.cells.iter_mut() {
            let TableRowChild::TableCell(cell) = cell;
            if let Some(align) = cell_align {
                for content in cell.children.iter_mut() {
                    if let TableCellContent::Paragraph(para) = content {
                        para.property = para.property.clone().align(align);
                    }
                }
            }
            if let Some(vertical_align) = vertical_align {
                cell.property = cell.property.clone().vertical_align(vertical_align);
            }
        }
    }
    // The header row is emphasized when asked for explicitly or when a fill is
    // provided (existing tables have no `headers` list to imply it).
    let emphasize_header = options
        .header
        .unwrap_or_else(|| options.header_fill.is_some());
    if emphasize_header {
        let fill = normalize_color(options.header_fill.as_deref())?
            .unwrap_or_else(|| DEFAULT_HEADER_FILL.to_string());
        if let Some(TableChild::TableRow(row)) = table.rows.first_mut() {
            for cell in row.cells.iter_mut() {
                let TableRowChild::TableCell(cell) = cell;
                cell.property = cell
                    .property
                    .clone()
                    .shading(Shading::new().fill(fill.as_str()).shd_type(ShdType::Clear));
                for content in cell.children.iter_mut() {
                    if let TableCellContent::Paragraph(para) = content {
                        for child in para.children.iter_mut() {
                            if let ParagraphChild::Run(run) = child {
                                run.run_property = run.run_property.clone().bold();
                            }
                        }
                    }
                }
            }
        }
    }
    if let Some(fill) = alternating_row_fill(Some(options))? {
        apply_alternating_row_fill(table, &fill);
    }
    if let Some(merge) = options.merge.as_ref() {
        apply_merge(table, merge)?;
    }
    Ok(())
}

/// Column widths (dxa) for an existing table; the count must equal the widest
/// row so unmerged rows can carry 1:1 cell widths.
fn existing_table_column_widths(table: &Table, widths: &[f64]) -> Result<Vec<usize>, String> {
    let columns = table
        .rows
        .iter()
        .map(|row| {
            let TableChild::TableRow(row) = row;
            row.cells.len()
        })
        .max()
        .unwrap_or(0);
    if widths.len() != columns {
        return Err(format!(
            "table options.column_widths has {} entr(ies) but the table has {} column(s)",
            widths.len(),
            columns
        ));
    }
    let mut dxa = Vec::with_capacity(widths.len());
    for width in widths {
        dxa.push(inches_to_dxa(*width)?);
    }
    Ok(dxa)
}

/// Applies a rectangular cell merge (R-2): `w:gridSpan` and `w:vMerge`
/// (`restart` on the first row, `continue` below) are written together, and
/// the covered cells' content is concatenated into the kept top-left cell so
/// no text is dropped.
pub(crate) fn apply_merge(table: &mut Table, merge: &MergeSpec) -> Result<(), String> {
    if merge.end_row < merge.start_row || merge.end_col < merge.start_col {
        return Err(format!(
            "table options.merge needs start_row<=end_row and start_col<=end_col (got {}:{}-{}:{})",
            merge.start_row, merge.start_col, merge.end_row, merge.end_col
        ));
    }
    if merge.start_row == merge.end_row && merge.start_col == merge.end_col {
        return Err("table options.merge needs at least two cells".to_string());
    }
    let rows = table.rows.len();
    if merge.end_row >= rows {
        return Err(format!(
            "table options.merge end_row {} out of range (0-{})",
            merge.end_row,
            rows.saturating_sub(1)
        ));
    }
    for row_index in merge.start_row..=merge.end_row {
        let width = table_row(table, row_index)?.cells.len();
        if merge.end_col >= width {
            return Err(format!(
                "table options.merge end_col {} out of range (0-{}) in row {}",
                merge.end_col,
                width.saturating_sub(1),
                row_index
            ));
        }
    }

    // Collect the covered cells' content (row-major; the kept cell contributes
    // its own content first).
    let mut moved: Vec<TableCellContent> = Vec::new();
    for row_index in merge.start_row..=merge.end_row {
        for col_index in merge.start_col..=merge.end_col {
            if row_index == merge.start_row && col_index == merge.start_col {
                continue;
            }
            let row = table_row(table, row_index)?;
            let cell = match row.cells.get(col_index) {
                Some(TableRowChild::TableCell(cell)) => cell,
                None => {
                    return Err(format!(
                        "table cell ({}, {}) not found for merge",
                        row_index, col_index
                    ))
                }
            };
            moved.extend(cell.children.iter().cloned());
        }
    }

    let horizontal = merge.end_col - merge.start_col + 1;
    let vertical = merge.end_row > merge.start_row;
    for row_index in merge.start_row..=merge.end_row {
        let row = table_row_mut(table, row_index)?;
        {
            let cell = match row.cells.get_mut(merge.start_col) {
                Some(TableRowChild::TableCell(cell)) => cell,
                None => {
                    return Err(format!(
                        "table cell ({}, {}) not found for merge",
                        row_index, merge.start_col
                    ))
                }
            };
            if horizontal > 1 {
                cell.property = cell.property.clone().grid_span(horizontal);
            }
            if vertical {
                let merge_type = if row_index == merge.start_row {
                    VMergeType::Restart
                } else {
                    VMergeType::Continue
                };
                cell.property = cell.property.clone().vertical_merge(merge_type);
            }
            if row_index == merge.start_row {
                cell.children.append(&mut moved);
            }
            if cell.children.is_empty() {
                cell.children
                    .push(TableCellContent::Paragraph(Box::new(Paragraph::new())));
            }
        }
        row.cells.drain(merge.start_col + 1..=merge.end_col);
    }
    Ok(())
}

/// Row entry of a table by index (shared with the edit face's merged-cell
/// addressing, M-3).
pub(crate) fn table_row(table: &Table, index: usize) -> Result<&TableRow, String> {
    match table.rows.get(index) {
        Some(TableChild::TableRow(row)) => Ok(row),
        None => Err(format!("table row {} not found", index)),
    }
}

/// Mutable half of [`table_row`].
pub(crate) fn table_row_mut(table: &mut Table, index: usize) -> Result<&mut TableRow, String> {
    match table.rows.get_mut(index) {
        Some(TableChild::TableRow(row)) => Ok(row),
        None => Err(format!("table row {} not found", index)),
    }
}

// ============================================================================
// Images
// ============================================================================

// ============================================================================
// Package hygiene (D07 / D13)
// ============================================================================

/// Builds the DOCX package bytes and drops the parts the writer leaves behind.
///
/// `docx-rs` always writes `word/comments.xml` and `word/commentsExtended.xml`
/// but only adds the relationship of `comments.xml` when the document really has
/// comments (`zipper/mod.rs:187-193` vs `documents/mod.rs:1198/1275`), which
/// leaves two unreachable parts in every generated file — the reason
/// `read_mode=comments` could never read a produced document (D07). The empty
/// `word/media/` directory entry the writer also emits is dropped for the same
/// reason (D13).
///
/// Dropping a part also drops the relationships that pointed at it (N01): the
/// writer's `rId5 → commentsExtended.xml` is unconditional, so removing the part
/// alone left every produced package with a dangling internal relationship that
/// strict OPC readers reject (python-docx could not open a single file).
///
/// The produced package is then asked to mark its default styles (F3-01,
/// [`ensure_default_styles`]) and to re-emit the `xml:space="preserve"` of its
/// field codes (D5, [`preserve_instr_text_space`]).
pub(crate) fn pack_docx_bytes(docx: docx_rs::Docx) -> Result<Vec<u8>, String> {
    let mut raw = Vec::new();
    docx.build()
        .pack(&mut std::io::Cursor::new(&mut raw))
        .map_err(|e| tool_err!("build DOCX", e))?;
    // `docx-rs` collects the comments of a built document *inside* `pack()`
    // (`documents/mod.rs:1000` `update_dependencies`), so the registry is still
    // empty up front; whether this document carries comments is therefore asked
    // of the produced package — an empty `word/comments.xml` is the writer's
    // no-comment shape.
    let stripped = if comments_part_has_entries(&raw) {
        raw
    } else {
        strip_zip_entries(
            &raw,
            &["word/comments.xml", "word/commentsExtended.xml"],
            &["word/media/"],
        )?
    };
    let styled = ensure_default_styles(&stripped)?;
    preserve_instr_text_space(&styled)
}

/// True when a packaged `word/comments.xml` carries at least one `<w:comment>`
/// (the wrapper alone is `<w:comments …/>`).
fn comments_part_has_entries(data: &[u8]) -> bool {
    let Ok(mut archive) = zip::ZipArchive::new(std::io::Cursor::new(data)) else {
        return false;
    };
    let Ok(mut file) = archive.by_name("word/comments.xml") else {
        return false;
    };
    let mut text = String::new();
    if std::io::Read::read_to_string(&mut file, &mut text).is_err() {
        return false;
    }
    text.contains("<w:comment ")
}

/// Re-emits `xml:space="preserve"` on the `<w:instrText>` elements whose
/// instruction text starts or ends with whitespace (D5).
///
/// Word writes the attribute exactly for that shape (` TOC \o "1-3" \h \z \u `,
/// ` PAGE \* MERGEFORMAT `); the `docx-rs` model carries the instruction text
/// only (`RunChild::InstrTextString` → `InstrText::Unsupported`), so an
/// attribute read from a Word-authored package is gone by the time the model is
/// written back. The pass therefore works on the produced package and re-emits
/// the attribute the text calls for; a text without surrounding whitespace is
/// left alone (the writer's own field codes stay byte-identical), and a package
/// that needs no change is returned byte-identical.
fn preserve_instr_text_space(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data))
        .map_err(|e| tool_err!("open DOCX package", e))?;
    // First sweep: which XML parts really change? Reading them costs nothing
    // next to a repack, and an untouched package must stay byte-identical.
    let mut patched: Vec<(String, Vec<u8>)> = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| tool_err!("read DOCX package entry", e))?;
        let name = entry.name().to_string();
        if !name.ends_with(".xml") {
            continue;
        }
        let mut text = String::new();
        // A part that is not UTF-8 XML is left untouched (nothing is proven).
        if std::io::Read::read_to_string(&mut entry, &mut text).is_err() {
            continue;
        }
        let with_attribute = add_instr_text_space(&text);
        if with_attribute != text {
            patched.push((name, with_attribute.into_bytes()));
        }
    }
    if patched.is_empty() {
        return Ok(data.to_vec());
    }
    replace_zip_entries(data, &patched)
}

/// Repacks a ZIP package with the named entries replaced (every other entry is
/// copied byte for byte, entry order and directory entries are preserved).
fn replace_zip_entries(data: &[u8], replacements: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data.to_vec()))
        .map_err(|e| tool_err!("open DOCX package", e))?;
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options: zip::write::FileOptions<'_, ()> =
        zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| tool_err!("read DOCX package entry", e))?;
        let name = entry.name().to_string();
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut bytes)
            .map_err(|e| tool_err!(format!("read DOCX part '{}'", name), e))?;
        if let Some((_, replacement)) = replacements.iter().find(|(part, _)| part == &name) {
            bytes = replacement.clone();
        }
        writer
            .start_file(name.clone(), options)
            .map_err(|e| tool_err!(format!("write DOCX part '{}'", name), e))?;
        std::io::Write::write_all(&mut writer, &bytes)
            .map_err(|e| tool_err!(format!("write DOCX part '{}'", name), e))?;
    }
    let cursor = writer
        .finish()
        .map_err(|e| tool_err!("finish DOCX package", e))?;
    Ok(cursor.into_inner())
}

/// Marks the default style of every family in a produced package (F3-01).
///
/// `docx-rs 0.4` writes `<w:style w:type="paragraph" w:styleId="Normal">`
/// without the `w:default` marker and emits no default for the character,
/// table and numbering families (`styles.rs:66-88` of the crate). Readers that
/// resolve a style through that marker — python-docx's `paragraph.style` and
/// `run.style` did — answered `None` for every produced document, and
/// `.style.name` raised `AttributeError`; the acceptance run found it in
/// **93 of 93** archived DOCX artifacts, so the loss is as old as the write
/// path. The model has no field for the attribute, hence the pass runs on the
/// produced package; a part that already declares its defaults (an edited Word
/// document) is returned byte-identical.
fn ensure_default_styles(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data.to_vec()))
        .map_err(|e| tool_err!("open DOCX package", e))?;
    let mut styles = String::new();
    match archive.by_name("word/styles.xml") {
        Ok(mut part) => {
            // A part that is not readable UTF-8 XML is left untouched.
            if std::io::Read::read_to_string(&mut part, &mut styles).is_err() {
                return Ok(data.to_vec());
            }
        }
        Err(_) => return Ok(data.to_vec()),
    }
    let Some(patched) = add_default_style_markers(&styles) else {
        return Ok(data.to_vec());
    };
    replace_zip_entries(
        data,
        &[("word/styles.xml".to_string(), patched.into_bytes())],
    )
}

/// Default definition appended for a style family the part does not cover.
///
/// The ids and names are Word's own (`DefaultParagraphFont`, `TableNormal`,
/// `NoList`) — the ones OPC readers look up by name.
const DEFAULT_STYLE_FAMILIES: [(&str, &str); 4] = [
    (
        "paragraph",
        r#"<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal" /></w:style>"#,
    ),
    (
        "character",
        r#"<w:style w:type="character" w:default="1" w:styleId="DefaultParagraphFont"><w:name w:val="Default Paragraph Font" /></w:style>"#,
    ),
    (
        "table",
        r#"<w:style w:type="table" w:default="1" w:styleId="TableNormal"><w:name w:val="Normal Table" /></w:style>"#,
    ),
    (
        "numbering",
        r#"<w:style w:type="numbering" w:default="1" w:styleId="NoList"><w:name w:val="No List" /></w:style>"#,
    ),
];

/// Rewrites a `word/styles.xml` part so every style family carries a default;
/// `None` when the part already does (and nothing else needs patching).
///
/// A marker-less `Normal` (the writer's own shape) gets the marker on its
/// existing definition instead of a second paragraph default, because OPC
/// style resolution takes the **last** default of a family.
fn add_default_style_markers(xml: &str) -> Option<String> {
    let close = xml.rfind("</w:styles>")?;
    let mut declared: Vec<String> = Vec::new();
    // Byte range of the start tag of a marker-less `Normal`.
    let mut normal: Option<(usize, usize)> = None;
    let mut cursor = 0usize;
    while let Some(offset) = xml[cursor..].find("<w:style ") {
        let start = cursor + offset;
        let end = start + start_tag_end(&xml[start..])?;
        let attrs = tag_attributes(&xml[start..end]);
        let attr = |name: &str| {
            attrs
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        };
        if matches!(attr("default"), Some("1") | Some("true")) {
            if let Some(style_type) = attr("type") {
                declared.push(style_type.to_string());
            }
        } else if attr("type") == Some("paragraph") && attr("styleId") == Some("Normal") {
            normal = Some((start, end - 1)); // `end - 1` is the closing `>`
        }
        cursor = end;
    }

    let appended: Vec<&str> = DEFAULT_STYLE_FAMILIES
        .iter()
        .filter(|(family, _)| {
            let declared_already = declared.iter().any(|declared| declared == family);
            // The paragraph family is patched onto the existing `Normal`
            // instead of being appended as a second default.
            let patched_in_place = *family == "paragraph" && normal.is_some();
            !declared_already && !patched_in_place
        })
        .map(|(_, definition)| *definition)
        .collect();
    let Some((normal_start, normal_gt)) = normal else {
        if appended.is_empty() {
            return None;
        }
        let mut out = String::with_capacity(xml.len() + 512);
        out.push_str(&xml[..close]);
        for definition in appended {
            out.push_str(definition);
        }
        out.push_str(&xml[close..]);
        return Some(out);
    };

    let mut out = String::with_capacity(xml.len() + 512);
    out.push_str(&xml[..normal_start]);
    out.push_str(&xml[normal_start..normal_gt]);
    out.push_str(" w:default=\"1\"");
    out.push_str(&xml[normal_gt..close]);
    for definition in appended {
        out.push_str(definition);
    }
    out.push_str(&xml[close..]);
    Some(out)
}

/// The `name="value"` attributes of one start tag, namespace prefix stripped
/// (`w:styleId` → `styleId`); the element name itself is not an attribute.
fn tag_attributes(tag: &str) -> Vec<(String, String)> {
    // The closing `>` (and a self-closing `/`) would otherwise stay on the last
    // attribute's value.
    let inner = tag
        .trim_start_matches('<')
        .trim_end_matches(['>', '/'])
        .trim();
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for ch in inner.chars() {
        match quote {
            Some(open) => {
                current.push(ch);
                if ch == open {
                    quote = None;
                }
            }
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                current.push(ch);
            }
            None if ch.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            None => current.push(ch),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
        .into_iter()
        .filter_map(|token| {
            let (name, value) = token.split_once('=')?;
            let name = name.rsplit(':').next().unwrap_or(name);
            Some((
                name.to_string(),
                value.trim_matches(['"', '\'']).to_string(),
            ))
        })
        .collect()
}

/// Adds `xml:space="preserve"` to every `<w:instrText>` element whose text
/// starts or ends with whitespace and that does not carry the attribute yet;
/// everything else is copied verbatim (D5).
fn add_instr_text_space(xml: &str) -> String {
    const OPEN: &str = "<w:instrText";
    const CLOSE: &str = "</w:instrText>";
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(start) = rest.find(OPEN) {
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        let Some(tag_end) = start_tag_end(tail) else {
            out.push_str(tail);
            return out;
        };
        let tag = &tail[..tag_end];
        let body = &tail[tag_end..];
        let Some(close) = body.find(CLOSE) else {
            out.push_str(tail);
            return out;
        };
        let text = &body[..close];
        if !tag.contains("xml:space") && element_text_needs_space(text) {
            // Re-open the tag with the attribute (the tag ends with `>`).
            out.push_str(tag.trim_end_matches('>'));
            out.push_str(" xml:space=\"preserve\">");
        } else {
            out.push_str(tag);
        }
        out.push_str(text);
        out.push_str(CLOSE);
        rest = &body[close + CLOSE.len()..];
    }
    out.push_str(rest);
    out
}

/// True when an XML processor may drop whitespace the text needs: leading or
/// trailing whitespace of element content is a hint (`xml:space="default"`),
/// while both Word and the field-code readers need it verbatim.
fn element_text_needs_space(text: &str) -> bool {
    text.starts_with(char::is_whitespace) || text.ends_with(char::is_whitespace)
}

/// Rewrites a ZIP package without the named entries (exact names) and the
/// directory entries under the named prefixes; removes the matching
/// `[Content_Types].xml` overrides **and** every relationship whose target part
/// the pass dropped, so parts, relationships and content types stay consistent.
fn strip_zip_entries(
    data: &[u8],
    drop_names: &[&str],
    drop_dir_prefixes: &[&str],
) -> Result<Vec<u8>, String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data))
        .map_err(|e| tool_err!("open DOCX package", e))?;
    let dropped = |name: &str, is_dir: bool| {
        drop_names.contains(&name)
            || (is_dir && drop_dir_prefixes.iter().any(|prefix| name.starts_with(prefix)))
    };
    // N01: the parts that survive the pass, so a relationship can be checked
    // against them. Names are read in a first sweep, the content in a second, so
    // the rewrite keeps streaming part by part. The set stores ASCII-case-folded
    // names, the form `resolve_part_name` returns (OPC part-name comparison, D4).
    let mut parts: std::collections::HashSet<String> = std::collections::HashSet::new();
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|e| tool_err!("read DOCX package entry", e))?;
        let name = entry.name().to_string();
        if !entry.is_dir() && !dropped(&name, false) {
            parts.insert(name.to_ascii_lowercase());
        }
    }
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options: zip::write::FileOptions<'_, ()> =
        zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| tool_err!("read DOCX package entry", e))?;
        let name = entry.name().to_string();
        if dropped(&name, entry.is_dir()) {
            continue;
        }
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut bytes)
            .map_err(|e| tool_err!(format!("read DOCX part '{}'", name), e))?;
        if name == "[Content_Types].xml" {
            bytes = strip_content_type_overrides(&bytes, drop_names)?;
        } else if name.ends_with(".rels") {
            bytes = strip_dangling_relationships(&bytes, &name, &parts)?;
        }
        writer
            .start_file(name.clone(), options)
            .map_err(|e| tool_err!(format!("write DOCX part '{}'", name), e))?;
        std::io::Write::write_all(&mut writer, &bytes)
            .map_err(|e| tool_err!(format!("write DOCX part '{}'", name), e))?;
    }
    let cursor = writer
        .finish()
        .map_err(|e| tool_err!("finish DOCX package", e))?;
    Ok(cursor.into_inner())
}

/// Removes `<Override PartName="/…">` entries for the dropped parts.
fn strip_content_type_overrides(data: &[u8], drop_names: &[&str]) -> Result<Vec<u8>, String> {
    let xml = String::from_utf8(data.to_vec()).map_err(|e| tool_err!("decode content types", e))?;
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml.as_str();
    while let Some(start) = rest.find("<Override") {
        let Some(end) = rest[start..].find("/>") else { break };
        let end = start + end + 2;
        let element = &rest[start..end];
        let dropped = drop_names
            .iter()
            .any(|name| element.contains(&format!("PartName=\"/{name}\"")));
        out.push_str(&rest[..start]);
        if !dropped {
            out.push_str(element);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    Ok(out.into_bytes())
}

/// Removes every `<Relationship>` of one `.rels` part whose internal target is
/// not a part of the package (N01).
///
/// An internal relationship must resolve to a part (OPC); a dangling one makes
/// the package inconsistent even though Word repairs it silently. Targets are
/// resolved the way OPC defines it — percent-decoded and ASCII-case-folded
/// against `parts` (D4). External targets (`TargetMode="External"`), elements
/// whose attributes cannot be read and elements that are not self-closing are
/// left untouched — this pass only removes what it proved dead.
fn strip_dangling_relationships(
    data: &[u8],
    rels_name: &str,
    parts: &std::collections::HashSet<String>,
) -> Result<Vec<u8>, String> {
    let Some(base) = rels_base_dir(rels_name) else {
        return Ok(data.to_vec());
    };
    let xml =
        String::from_utf8(data.to_vec()).map_err(|e| tool_err!("decode DOCX relationships", e))?;
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml.as_str();
    while let Some(start) = rest.find("<Relationship") {
        // `<Relationships …>` (the container element) shares the prefix and is
        // not a relationship; its tag name must end right here.
        let after = &rest[start + "<Relationship".len()..];
        let element_starts = after
            .chars()
            .next()
            .is_some_and(|c| c.is_whitespace() || c == '>' || c == '/');
        if !element_starts {
            let skip = start + "<Relationship".len();
            out.push_str(&rest[..skip]);
            rest = &rest[skip..];
            continue;
        }
        let Some(end) = element_end(&rest[start..]) else {
            break;
        };
        let end = start + end;
        let element = &rest[start..end];
        out.push_str(&rest[..start]);
        if !relationship_is_dangling(element, base, parts) {
            out.push_str(element);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    Ok(out.into_bytes())
}

/// Folder a `.rels` part resolves its targets against: the folder of the part
/// that owns it (`word/_rels/document.xml.rels` → `word/`, `_rels/.rels` → the
/// package root). `None` when the name is not a `_rels` part.
fn rels_base_dir(rels_name: &str) -> Option<&str> {
    rels_name.rfind("_rels/").map(|cut| &rels_name[..cut])
}

/// True when the relationship addresses a part that is not in the package.
///
/// `TargetMode="External"` is never dangling; a missing or unreadable `Target`
/// attribute is left to the writer rather than guessed at.
fn relationship_is_dangling(
    element: &str,
    base: &str,
    parts: &std::collections::HashSet<String>,
) -> bool {
    if attribute(element, "TargetMode") == Some("External") {
        return false;
    }
    let Some(target) = attribute(element, "Target") else {
        return false;
    };
    match resolve_part_name(base, target) {
        Some(name) => !parts.contains(&name),
        // A target that walks out of the package root cannot resolve.
        None => true,
    }
}

/// Resolves one internal relationship target against `base` (`None`: the target
/// leaves the package root). A leading `/` makes the target package-absolute.
///
/// OPC compares part names after URI decoding and ASCII case folding (the ZIP
/// entry name is the decoded name, the target a URI reference), so
/// `Target="media/Logo%20A.PNG"` resolves to the part `media/logo a.png`
/// instead of being dropped as dangling (D4). The returned name is folded, and
/// `parts` holds folded names for the same reason.
fn resolve_part_name(base: &str, target: &str) -> Option<String> {
    let decoded = percent_encoding::percent_decode_str(target).decode_utf8_lossy();
    let joined = match decoded.strip_prefix('/') {
        Some(absolute) => absolute.to_string(),
        None => format!("{base}{decoded}"),
    };
    let mut segments: Vec<&str> = Vec::new();
    for segment in joined.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop()?;
            }
            other => segments.push(other),
        }
    }
    Some(segments.join("/").to_ascii_lowercase())
}

/// Value of `name="…"` inside one XML element (`None` when absent).
fn attribute<'a>(element: &'a str, name: &str) -> Option<&'a str> {
    let start = element.find(&format!("{name}=\""))? + name.len() + 2;
    let end = start + element[start..].find('"')?;
    Some(&element[start..end])
}

/// End offset (exclusive) of the start tag that begins at offset 0, scanning
/// past attribute values in both quote styles so a `>` inside one cannot end the
/// tag early (an early end would truncate the `Target` read and could make the
/// pass cut half an element).
fn start_tag_end(text: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (offset, byte) in text.bytes().enumerate() {
        match byte {
            b'"' | b'\'' => match quote {
                Some(open) if open == byte => quote = None,
                None => quote = Some(byte),
                _ => {}
            },
            b'>' if quote.is_none() => return Some(offset + 1),
            _ => {}
        }
    }
    None
}

/// End offset (exclusive) of a **self-closing** element starting at offset 0
/// (`None` for anything else, including an element with a separate closing tag).
///
/// The rewrite removes an element by cutting its byte range, so it may only
/// touch a shape it can cut completely: dropping the start tag of
/// `<Relationship …></Relationship>` would leave the closing tag behind and
/// break the XML. Such an element — and everything after it, because its end is
/// unknown — is left untouched (fail-open, D4). Single-quoted attributes are
/// never read by [`attribute`], so those elements are never dropped either.
fn element_end(text: &str) -> Option<usize> {
    let end = start_tag_end(text)?;
    if text[..end].trim_end().ends_with("/>") {
        Some(end)
    } else {
        None
    }
}

/// Dangling internal relationships of a package (`"<rels part> → <target>"`,
/// N01 test aid) — the reader-side counterpart of
/// [`strip_dangling_relationships`], written without its helpers so a bug in
/// them cannot hide here. It mirrors the OPC name rules of D4: targets are
/// percent-decoded and compared ASCII-case-insensitively against the part names.
#[cfg(test)]
pub(crate) fn dangling_relationships(data: &[u8]) -> Vec<String> {
    let mut archive = match zip::ZipArchive::new(std::io::Cursor::new(data.to_vec())) {
        Ok(archive) => archive,
        Err(e) => return vec![format!("unreadable package: {e}")],
    };
    let mut names: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut rels: Vec<(String, String)> = Vec::new();
    for index in 0..archive.len() {
        let mut file = match archive.by_index(index) {
            Ok(file) => file,
            Err(e) => return vec![format!("unreadable entry: {e}")],
        };
        let name = file.name().to_string();
        if name.ends_with(".rels") {
            let mut text = String::new();
            if std::io::Read::read_to_string(&mut file, &mut text).is_err() {
                return vec![format!("unreadable relationship part {name}")];
            }
            rels.push((name.clone(), text));
        }
        names.insert(name.to_ascii_lowercase());
    }

    let mut out = Vec::new();
    for (name, xml) in rels {
        let base = match name.rfind("_rels/") {
            Some(cut) => name[..cut].to_string(),
            None => continue,
        };
        let mut rest = xml.as_str();
        while let Some(start) = rest.find("<Relationship") {
            let Some(offset) = rest[start..].find("/>") else {
                break;
            };
            let element = &rest[start..start + offset];
            rest = &rest[start + offset + 2..];
            if element.contains(r#"TargetMode="External""#) {
                continue;
            }
            let target = element
                .split("Target=\"")
                .nth(1)
                .and_then(|tail| tail.split('"').next())
                .unwrap_or_default();
            let decoded = percent_encoding::percent_decode_str(target).decode_utf8_lossy();
            let joined = match decoded.strip_prefix('/') {
                Some(absolute) => absolute.to_string(),
                None => format!("{base}{decoded}"),
            };
            let mut segments: Vec<&str> = Vec::new();
            let mut escaped = false;
            for segment in joined.split('/') {
                match segment {
                    "" | "." => {}
                    ".." => escaped |= segments.pop().is_none(),
                    other => segments.push(other),
                }
            }
            let resolved = segments.join("/").to_ascii_lowercase();
            if escaped || !names.contains(&resolved) {
                out.push(format!("{name} → {target}"));
            }
        }
    }
    out
}

// ============================================================================
// Markdown images (D05)
// ============================================================================

/// Private-use sentinels marking one embedded image inside the parsed text.
/// The markdown pipeline is text-only, so an `![alt](path)` occurrence is
/// rewritten to this token before parsing and expanded into a real picture run
/// afterwards. Both characters are outside every script, so they cannot occur
/// in a user's markdown by accident.
const IMAGE_TOKEN_START: char = '\u{E000}';
const IMAGE_TOKEN_END: char = '\u{E001}';

/// Markdown → DOCX children with the `![alt](path)` images really embedded.
///
/// Returns the children plus one warning per image that could not be embedded
/// (missing file, unsupported format, or a path outside the working directory);
/// a failing image never disappears silently and never blocks the rest of the
/// document (D05).
///
/// `numbering` allocates the list definitions the document needs (F3-02): the
/// caller registers them on the same `Docx` the children are added to, so the
/// `numId`s the converter writes always resolve.
pub(crate) fn markdown_to_children_with_images(
    markdown: &str,
    working_dir: &Path,
    numbering: &mut dyn FnMut(MarkdownListKind) -> usize,
) -> Result<(Vec<DocumentChild>, Vec<String>), String> {
    let mut rewritten = String::with_capacity(markdown.len());
    let mut pictures: Vec<Option<Pic>> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut in_fence = false;

    for line in markdown.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            rewritten.push_str(line);
            continue;
        }
        if in_fence {
            rewritten.push_str(line);
            continue;
        }
        let mut rest = line;
        while let Some(start) = rest.find("![") {
            let Some(alt_end_rel) = rest[start + 2..].find("](") else {
                break;
            };
            let alt_end = start + 2 + alt_end_rel;
            let Some(url_end_rel) = rest[alt_end + 2..].find(')') else {
                break;
            };
            let url_end = alt_end + 2 + url_end_rel;
            let alt = &rest[start + 2..alt_end];
            let url = rest[alt_end + 2..url_end].trim();
            rewritten.push_str(&rest[..start]);
            match load_image_pic(url, None, None, working_dir) {
                Ok(pic) => {
                    rewritten.push(IMAGE_TOKEN_START);
                    rewritten.push_str(&pictures.len().to_string());
                    rewritten.push(IMAGE_TOKEN_END);
                    pictures.push(Some(pic));
                }
                Err(e) => {
                    warnings.push(format!(
                        "markdown image '{}' ({}) was not embedded: {}",
                        if alt.trim().is_empty() { url } else { alt },
                        url,
                        e
                    ));
                    pictures.push(None);
                }
            }
            rest = &rest[url_end + 1..];
        }
        rewritten.push_str(rest);
    }

    let mut children =
        crate::utils::markdown_to_docx::markdown_to_docx_children_numbered(&rewritten, numbering);
    for child in &mut children {
        expand_image_tokens_in_child(child, &pictures);
    }
    Ok((children, warnings))
}

fn expand_image_tokens_in_child(child: &mut DocumentChild, pictures: &[Option<Pic>]) {
    match child {
        DocumentChild::Paragraph(para) => {
            let expanded: Vec<ParagraphChild> = para
                .children
                .drain(..)
                .flat_map(|inner| expand_image_tokens_in_paragraph_child(inner, pictures))
                .collect();
            para.children = expanded;
        }
        DocumentChild::Table(table) => {
            for row_child in &mut table.rows {
                #[allow(irrefutable_let_patterns)]
                if let TableChild::TableRow(row) = row_child {
                    for cell_child in &mut row.cells {
                        #[allow(irrefutable_let_patterns)]
                        if let TableRowChild::TableCell(cell) = cell_child {
                            for content in &mut cell.children {
                                if let TableCellContent::Paragraph(para) = content {
                                    let expanded: Vec<ParagraphChild> = para
                                        .children
                                        .drain(..)
                                        .flat_map(|inner| {
                                            expand_image_tokens_in_paragraph_child(inner, pictures)
                                        })
                                        .collect();
                                    para.children = expanded;
                                }
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

fn expand_image_tokens_in_paragraph_child(
    child: ParagraphChild,
    pictures: &[Option<Pic>],
) -> Vec<ParagraphChild> {
    let ParagraphChild::Run(run) = child else {
        return vec![child];
    };
    if !run.children.iter().any(|inner| match inner {
        RunChild::Text(text) => text.text.contains(IMAGE_TOKEN_START),
        _ => false,
    }) {
        return vec![ParagraphChild::Run(run)];
    }
    let property = run.run_property.clone();
    let mut pieces: Vec<ParagraphChild> = Vec::new();
    let mut pending: Vec<RunChild> = Vec::new();
    let flush = |pending: &mut Vec<RunChild>, pieces: &mut Vec<ParagraphChild>| {
        if pending.is_empty() {
            return;
        }
        let mut piece = Run::new();
        piece.run_property = property.clone();
        piece.children = std::mem::take(pending);
        pieces.push(ParagraphChild::Run(Box::new(piece)));
    };
    for inner in run.children {
        let RunChild::Text(text) = inner else {
            pending.push(inner);
            continue;
        };
        let mut cursor = 0usize;
        let value = text.text;
        while let Some(open) = value[cursor..].find(IMAGE_TOKEN_START) {
            let open = cursor + open;
            if open > cursor {
                pending.push(RunChild::Text(Text::new(&value[cursor..open])));
            }
            let Some(close_rel) = value[open..].find(IMAGE_TOKEN_END) else {
                break;
            };
            let close = open + close_rel;
            let index: Option<usize> = value[open + IMAGE_TOKEN_START.len_utf8()..close]
                .parse()
                .ok();
            match index.and_then(|index| pictures.get(index)).and_then(Option::as_ref) {
                Some(pic) => {
                    flush(&mut pending, &mut pieces);
                    // The paragraph is the placeholder the markdown renderer
                    // produced; reuse it for the picture run.
                    pieces.push(ParagraphChild::Run(Box::new(
                        Run::new().add_image(pic.clone()),
                    )));
                }
                None => {
                    pending.push(RunChild::Text(Text::new("[Image]")))
                }
            }
            cursor = close + IMAGE_TOKEN_END.len_utf8();
        }
        if cursor < value.len() {
            pending.push(RunChild::Text(Text::new(&value[cursor..])));
        }
    }
    flush(&mut pending, &mut pieces);
    pieces
}

/// Reads an image (working-directory restricted) into a `Pic`, converting
/// inches to EMU. Kept in sync with `insert_image`'s format list.
pub(crate) fn load_image_pic(
    path: &str,
    width: Option<f64>,
    height: Option<f64>,
    working_dir: &Path,
) -> Result<Pic, String> {
    let img_path = ensure_path_within_working_dir(Path::new(path), working_dir)?;
    let extension = img_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(
        extension.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tiff" | "tif" | "svg"
    ) {
        return Err(format!(
            "Unsupported image format '.{}'. Supported formats: png, jpg/jpeg, gif, bmp, webp, tiff, svg",
            extension
        ));
    }
    let data = std::fs::read(&img_path)
        .map_err(|e| tool_err!(format!("read image file '{}'", img_path.display()), e))?;
    let (px_w, px_h) =
        image::image_dimensions(&img_path).map_err(|e| tool_err!("read image dimensions", e))?;
    if px_w == 0 || px_h == 0 {
        return Err("Image has zero width or height".to_string());
    }
    let (w_emu, h_emu) = image_emu(px_w, px_h, width, height)?;
    Ok(Pic::new(&data).size(w_emu, h_emu))
}

/// Target size in EMU: explicit sides are honored, a single side keeps the
/// original aspect ratio, and no size falls back to the pixel size at 96 DPI.
pub(crate) fn image_emu(
    px_w: u32,
    px_h: u32,
    width: Option<f64>,
    height: Option<f64>,
) -> Result<(u32, u32), String> {
    match (width, height) {
        (Some(width), Some(height)) => Ok((inches_to_emu(width)?, inches_to_emu(height)?)),
        (Some(width), None) => {
            let w_emu = u64::from(inches_to_emu(width)?);
            Ok((w_emu as u32, scale_emu(w_emu, px_h, px_w)?))
        }
        (None, Some(height)) => {
            let h_emu = u64::from(inches_to_emu(height)?);
            Ok((scale_emu(h_emu, px_w, px_h)?, h_emu as u32))
        }
        (None, None) => {
            let w_emu = u64::from(px_w) * 9525;
            let h_emu = u64::from(px_h) * 9525;
            Ok((bounded_emu(w_emu)?, bounded_emu(h_emu)?))
        }
    }
}

fn scale_emu(base: u64, numerator: u32, denominator: u32) -> Result<u32, String> {
    bounded_emu((base * u64::from(numerator) / u64::from(denominator)).max(1))
}

fn bounded_emu(value: u64) -> Result<u32, String> {
    u32::try_from(value).map_err(|_| format!("image size {} EMU is too large", value))
}

/// Inches to EMU (1 in = 914400 EMU).
fn inches_to_emu(inches: f64) -> Result<u32, String> {
    if !inches.is_finite() || inches <= 0.0 {
        return Err(format!(
            "image size must be a positive number of inches, got {}",
            inches
        ));
    }
    let emu = inches * 914_400.0;
    if emu > f64::from(u32::MAX) {
        return Err(format!("image size {} inches is too large", inches));
    }
    Ok(emu.round() as u32)
}

/// Inches to twips (1 in = 1440 dxa).
fn inches_to_dxa(inches: f64) -> Result<usize, String> {
    if !inches.is_finite() || inches < 0.0 {
        return Err(format!(
            "size must be a non-negative number of inches, got {}",
            inches
        ));
    }
    let dxa = (inches * 1440.0).round();
    if dxa > usize::MAX as f64 {
        return Err(format!("size {} inches is too large", inches));
    }
    Ok(dxa as usize)
}

// ============================================================================
// Small parsers
// ============================================================================

/// Parses a paragraph/cell alignment name (shared with `insert_image`'s
/// `image_options.align`).
pub(crate) fn parse_alignment(value: &str) -> Result<AlignmentType, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "left" | "start" => Ok(AlignmentType::Left),
        "center" | "centre" => Ok(AlignmentType::Center),
        "right" | "end" => Ok(AlignmentType::Right),
        "justify" | "both" => Ok(AlignmentType::Both),
        other => Err(format!(
            "Invalid align '{}': use left | center | right | justify.",
            other
        )),
    }
}

fn parse_vertical_align(value: &str) -> Result<VAlignType, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "top" => Ok(VAlignType::Top),
        "center" | "centre" | "middle" => Ok(VAlignType::Center),
        "bottom" => Ok(VAlignType::Bottom),
        other => Err(format!(
            "Invalid vertical_align '{}': use top | center | bottom.",
            other
        )),
    }
}

/// Normalizes an optional `RRGGBB` color (`#` prefix optional, case-insensitive).
fn normalize_color(value: Option<&str>) -> Result<Option<String>, String> {
    let Some(value) = non_empty(value) else {
        return Ok(None);
    };
    let hex = value.strip_prefix('#').unwrap_or(value);
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!(
            "Invalid color '{}': use a 6-digit hex value like \"1F1F1F\".",
            value
        ));
    }
    Ok(Some(hex.to_ascii_uppercase()))
}

/// Validates `font.highlight` against `ST_HighlightColor` (docx-rs passes the
/// string straight through, so an unchecked value would land in the XML).
fn normalize_highlight(value: Option<&str>) -> Result<Option<String>, String> {
    let Some(value) = non_empty(value) else {
        return Ok(None);
    };
    let lowercase = value.to_ascii_lowercase();
    HIGHLIGHT_COLORS
        .iter()
        .find(|color| color.to_ascii_lowercase() == lowercase)
        .map(|color| Some((*color).to_string()))
        .ok_or_else(|| {
            format!(
                "Invalid highlight '{}': use one of {}.",
                value,
                HIGHLIGHT_COLORS.join("|")
            )
        })
}

pub(crate) fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

// ============================================================================
// Formatting (F-D5 / F-D7)
// ============================================================================

/// Registers `id` when the document does not define it yet (used by
/// `format_options` for style ids; existing definitions are never replaced).
pub(crate) fn ensure_style_registered(docx: &mut Docx, id: &str, style_type: StyleType) {
    let mut styles = std::mem::take(&mut docx.styles);
    if !is_style_defined(&styles, id) {
        styles = styles.add_style(minimal_style(id, style_type));
    }
    docx.styles = styles;
}

/// Registers a requested paragraph style id when missing.
pub(crate) fn ensure_paragraph_style_registered(docx: &mut Docx, id: &str) {
    ensure_style_registered(docx, id, StyleType::Paragraph);
}

/// Registers a requested table style id when missing.
pub(crate) fn ensure_table_style_registered(docx: &mut Docx, id: &str) {
    ensure_style_registered(docx, id, StyleType::Table);
}

/// Applies character formatting to a run's properties (only the attributes
/// present in `spec` are touched — the run's other formatting survives).
pub(crate) fn apply_text_format(run: &mut Run, spec: &TextFormatSpec) -> Result<(), String> {
    let mut property = run.run_property.clone();
    if let Some(name) = non_empty(spec.name.as_deref()) {
        property = property.fonts(RunFonts::new().ascii(name).hi_ansi(name).east_asia(name));
    }
    if let Some(size) = spec.size {
        if !size.is_finite() || size <= 0.0 || size > 1638.0 {
            return Err(format!(
                "text.size must be a positive point size (max 1638), got {}",
                size
            ));
        }
        property = property.size((size * 2.0).round() as usize);
    }
    if let Some(bold) = spec.bold {
        property = if bold {
            property.bold()
        } else {
            property.disable_bold()
        };
    }
    if let Some(italic) = spec.italic {
        property = if italic {
            property.italic()
        } else {
            property.disable_italic()
        };
    }
    if let Some(underline) = spec.underline {
        property = property.underline(if underline { "single" } else { "none" });
    }
    if let Some(strike) = spec.strike {
        property = if strike {
            property.strike()
        } else {
            property.disable_strike()
        };
    }
    if let Some(color) = normalize_color(spec.color.as_deref())? {
        property = property.color(color);
    }
    if let Some(highlight) = normalize_highlight(spec.highlight.as_deref())? {
        property = property.highlight(highlight);
    }
    let superscript = spec.superscript == Some(true);
    let subscript = spec.subscript == Some(true);
    if superscript && subscript {
        return Err("text format cannot set both superscript and subscript".to_string());
    }
    if superscript {
        property = property.vert_align(VertAlignType::SuperScript);
    } else if subscript {
        property = property.vert_align(VertAlignType::SubScript);
    } else if spec.superscript == Some(false) || spec.subscript == Some(false) {
        property = property.vert_align(VertAlignType::Baseline);
    }
    run.run_property = property;
    Ok(())
}

/// Applies paragraph formatting to a paragraph's properties (F-D5). Indent and
/// line-spacing blocks are rebuilt from the spec when any of their fields is
/// given; everything else is preserved.
pub(crate) fn apply_paragraph_format(
    para: &mut Paragraph,
    spec: &ParagraphFormatSpec,
) -> Result<(), String> {
    let mut property = para.property.clone();
    if let Some(align) = non_empty(spec.align.as_deref()) {
        property = property.align(parse_alignment(align)?);
    }
    if let Some(style) = non_empty(spec.style.as_deref()) {
        property = property.style(style);
    }
    let first_line = spec.indent_first_line.map(inches_to_dxa).transpose()?;
    let hanging = spec.hanging.map(inches_to_dxa).transpose()?;
    if first_line.is_some() && hanging.is_some() {
        return Err("paragraph format cannot set both indent_first_line and hanging".to_string());
    }
    if spec.indent_left.is_some() || first_line.is_some() || hanging.is_some() {
        let mut indent = property
            .indent
            .clone()
            .unwrap_or_else(|| Indent::new(None, None, None, None));
        if let Some(left) = spec.indent_left.map(inches_to_dxa).transpose()? {
            indent.start = Some(left as i32);
        }
        if let Some(value) = first_line {
            indent.special_indent = Some(SpecialIndentType::FirstLine(value as i32));
            indent.hanging_chars = None;
        }
        if let Some(value) = hanging {
            indent.special_indent = Some(SpecialIndentType::Hanging(value as i32));
            indent.first_line_chars = None;
        }
        property.indent = Some(indent);
    }
    if spec.line_spacing.is_some() || spec.space_before.is_some() || spec.space_after.is_some() {
        let mut spacing = property.line_spacing.clone().unwrap_or_default();
        if let Some(multiple) = spec.line_spacing {
            if !multiple.is_finite() || multiple <= 0.0 || multiple > 100.0 {
                return Err(format!(
                    "paragraph.line_spacing must be a positive multiple of single spacing, got {}",
                    multiple
                ));
            }
            spacing = spacing
                .line((multiple * 240.0).round() as i32)
                .line_rule(LineSpacingType::Auto);
        }
        if let Some(points) = spec.space_before {
            spacing = spacing.before(points_to_twips(points, "paragraph.space_before")?);
        }
        if let Some(points) = spec.space_after {
            spacing = spacing.after(points_to_twips(points, "paragraph.space_after")?);
        }
        property.line_spacing = Some(spacing);
    }
    para.property = property;
    Ok(())
}

/// Applies document-level page settings (F-D5 `target=document`) plus the F-D8
/// document furniture (default header/footer, page-number start). Unset fields
/// keep the document's current values.
pub(crate) fn apply_document_format(
    docx: &mut Docx,
    spec: &DocumentFormatSpec,
    current_page_size: Option<(u32, u32)>,
) -> Result<(), String> {
    // D11: `w:orient` alone is a label — Word lays the page out from
    // `w:pgSz/@w:w`/`@w:h`, so the requested orientation decides which of the
    // two axes is the width. Normalizing with min/max keeps the call
    // idempotent: asking for landscape twice yields the same page.
    let wanted_size = non_empty(spec.page_size.as_deref());
    let wanted_orientation = non_empty(spec.orientation.as_deref());
    if wanted_size.is_some() || wanted_orientation.is_some() {
        let base = match wanted_size {
            Some(size) => page_size_twips(size)?,
            None => current_page_size.unwrap_or(DEFAULT_PAGE_SIZE_TWIPS),
        };
        let (short, long) = (base.0.min(base.1), base.0.max(base.1));
        let landscape = match wanted_orientation {
            Some(orientation) => match orientation.to_ascii_lowercase().as_str() {
                "landscape" => Some(true),
                "portrait" => Some(false),
                other => {
                    return Err(format!(
                        "Invalid orientation '{}': use portrait | landscape.",
                        other
                    ))
                }
            },
            None => None,
        };
        let (width, height, orient) = match landscape {
            Some(true) => (long, short, Some(PageOrientationType::Landscape)),
            Some(false) => (short, long, Some(PageOrientationType::Portrait)),
            None => (base.0, base.1, None),
        };
        let size = PageSize::new().size(width, height);
        docx.document.section_property.page_size = match orient {
            Some(orient) => size.orient(orient),
            None => size,
        };
    }
    if let Some(margins) = spec.margins.as_ref() {
        let margin = &mut docx.document.section_property.page_margin;
        if let Some(top) = margins.top {
            margin.top = margin_twips(top, "margins.top")?;
        }
        if let Some(bottom) = margins.bottom {
            margin.bottom = margin_twips(bottom, "margins.bottom")?;
        }
        if let Some(left) = margins.left {
            margin.left = margin_twips(left, "margins.left")?;
        }
        if let Some(right) = margins.right {
            margin.right = margin_twips(right, "margins.right")?;
        }
    }
    if let Some(text) = non_empty(spec.header.as_deref()) {
        set_default_header(docx, Header::new().add_paragraph(field_paragraph(text)));
    }
    if let Some(text) = non_empty(spec.footer.as_deref()) {
        set_default_footer(docx, Footer::new().add_paragraph(field_paragraph(text)));
    }
    if let Some(start) = spec.page_number_start {
        docx.document.section_property.page_num_type = Some(PageNumType::new().start(start));
    }
    Ok(())
}

/// Sets the default header part. docx-rs numbers header parts from
/// `document_rels.header_count`, so the count is reset first: an existing
/// default header is replaced in place (part 1) instead of leaving a dangling
/// `word/header{2}.xml` reference behind.
fn set_default_header(docx: &mut Docx, header: Header) {
    docx.document_rels.header_count = 0;
    let updated = std::mem::replace(docx, Docx::new()).header(header);
    *docx = updated;
}

/// Sets the default footer part (same count reset as [`set_default_header`]).
fn set_default_footer(docx: &mut Docx, footer: Footer) {
    docx.document_rels.footer_count = 0;
    let updated = std::mem::replace(docx, Docx::new()).footer(footer);
    *docx = updated;
}

/// Builds a header/footer paragraph: `{page}` becomes a PAGE field and
/// `{numpages}` a NUMPAGES field (Word fills both in on open); other text is
/// written verbatim.
fn field_paragraph(text: &str) -> Paragraph {
    const TOKENS: [(&str, bool); 2] = [("{page}", true), ("{numpages}", false)];
    let mut paragraph = Paragraph::new();
    let mut rest = text;
    loop {
        let next = TOKENS
            .iter()
            .filter_map(|(token, is_page)| rest.find(token).map(|index| (index, *token, *is_page)))
            .min_by_key(|(index, _, _)| *index);
        match next {
            Some((index, token, is_page)) => {
                if index > 0 {
                    paragraph = paragraph.add_run(Run::new().add_text(&rest[..index]));
                }
                paragraph = paragraph.add_run(page_field_run(is_page));
                rest = &rest[index + token.len()..];
            }
            None => {
                if !rest.is_empty() {
                    paragraph = paragraph.add_run(Run::new().add_text(rest));
                }
                return paragraph;
            }
        }
    }
}

/// A run carrying a PAGE or NUMPAGES field.
fn page_field_run(is_page: bool) -> Run {
    let instr = if is_page {
        InstrText::PAGE(InstrPAGE::new())
    } else {
        InstrText::NUMPAGES(InstrNUMPAGES::new())
    };
    Run::new()
        .add_field_char(FieldCharType::Begin, false)
        .add_instr_text(instr)
        .add_field_char(FieldCharType::Separate, false)
        .add_text("1")
        .add_field_char(FieldCharType::End, false)
}

/// Named page size in twips (A4/Letter/Legal portrait dimensions).
fn page_size_twips(size: &str) -> Result<(u32, u32), String> {
    match size.to_ascii_lowercase().as_str() {
        "a4" => Ok((11906, 16838)),
        "letter" => Ok((12240, 15840)),
        "legal" => Ok((12240, 20160)),
        other => Err(format!(
            "Invalid page_size '{}': use a4 | letter | legal.",
            other
        )),
    }
}

/// Inches to twips for page margins (1 in = 1440 twips).
fn margin_twips(inches: f64, label: &str) -> Result<i32, String> {
    if !inches.is_finite() || !(0.0..=22.0).contains(&inches) {
        return Err(format!(
            "{} must be a non-negative number of inches, got {}",
            label, inches
        ));
    }
    Ok((inches * 1440.0).round() as i32)
}

/// Points to twentieths of a point (`w:spacing` before/after units).
fn points_to_twips(points: f64, label: &str) -> Result<u32, String> {
    if !points.is_finite() || !(0.0..=1584.0).contains(&points) {
        return Err(format!(
            "{} must be a non-negative number of points, got {}",
            label, points
        ));
    }
    Ok((points * 20.0).round() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir() -> tempfile::TempDir {
        tempfile::TempDir::new().expect("temp dir")
    }

    fn pack(docx: Docx) -> Vec<u8> {
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .expect("pack DOCX");
        output
    }

    fn zip_entry(data: &[u8], entry: &str) -> Option<String> {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data.to_vec())).ok()?;
        let mut file = archive.by_name(entry).ok()?;
        let mut out = String::new();
        std::io::Read::read_to_string(&mut file, &mut out).ok()?;
        Some(out)
    }

    fn blocks(json: &str) -> Vec<ContentBlock> {
        serde_json::from_str(json).expect("blocks JSON")
    }

    fn block(json: &str) -> ContentBlock {
        serde_json::from_str(json).expect("block JSON")
    }

    // ---- M-1: numbering minimal validation ----

    #[test]
    fn test_m1_numbering_minimal_validation() {
        let mut docx = Docx::new();
        let spec = blocks(
            r#"[
                {"type":"list","ordered":false,"items":[{"text":"b"}]},
                {"type":"list","ordered":true,"items":[{"text":"o"}]}
            ]"#,
        );
        let ids = ensure_list_numbering(&mut docx, &spec);
        // Bullet keeps the shared id 100; the ordered list gets a fresh num
        // instance (numId 102 over abstract definition 101).
        assert_eq!(ids.bullet, 100);
        assert_eq!(ids.ordered, vec![102]);
        let ordered_id = ids.ordered[0];

        let para = Paragraph::new()
            .numbering(NumberingId::new(ordered_id), IndentLevel::new(0))
            .add_run(Run::new().add_text("first"));
        let para2 = Paragraph::new()
            .numbering(NumberingId::new(ids.bullet), IndentLevel::new(1))
            .add_run(Run::new().add_text("bullet"));
        let data = pack(docx.add_paragraph(para).add_paragraph(para2));

        // numbering.xml carries both the abstract definition and the num.
        let numbering = zip_entry(&data, "word/numbering.xml").expect("word/numbering.xml");
        assert!(
            numbering.contains(r#"<w:abstractNum w:abstractNumId="100""#),
            "{numbering}"
        );
        assert!(
            numbering.contains(r#"<w:abstractNum w:abstractNumId="101""#),
            "{numbering}"
        );
        assert!(numbering.contains(r#"<w:num w:numId="100""#), "{numbering}");
        assert!(
            numbering.contains(&format!(r#"<w:num w:numId="{ordered_id}""#)),
            "{numbering}"
        );
        assert!(
            numbering.contains(r#"<w:numFmt w:val="bullet""#),
            "{numbering}"
        );
        assert!(
            numbering.contains(r#"<w:numFmt w:val="decimal""#),
            "{numbering}"
        );

        // document.xml references the numId through w:numPr.
        let document = zip_entry(&data, "word/document.xml").expect("word/document.xml");
        assert!(document.contains("<w:numPr>"), "{document}");
        assert!(
            document.contains(&format!(r#"<w:numId w:val="{ordered_id}" />"#)),
            "{document}"
        );
        assert!(document.contains(r#"<w:ilvl w:val="1" />"#), "{document}");

        // the package registers the numbering part.
        let rels = zip_entry(&data, "word/_rels/document.xml.rels").expect("document.xml.rels");
        assert!(rels.contains("numbering.xml"), "{rels}");

        // and the library can read the result back (roundtrip).
        let read_back = docx_rs::read_docx(&data).expect("read_docx");
        let numbered = read_back
            .document
            .children
            .iter()
            .filter(|child| match child {
                DocumentChild::Paragraph(para) => para.property.numbering_property.is_some(),
                _ => false,
            })
            .count();
        assert_eq!(numbered, 2, "both numbered paragraphs must roundtrip");
    }

    // ---- styles ----

    #[test]
    fn test_ensure_docx_styles_registers_baseline() {
        let mut docx = Docx::new();
        ensure_docx_styles(&mut docx, &[]);
        for id in BASE_STYLE_IDS {
            assert!(
                docx.styles.find_style_by_id(id).is_some(),
                "missing base style {id}"
            );
        }
        let data = pack(docx);
        let styles = zip_entry(&data, "word/styles.xml").expect("styles.xml");
        for id in BASE_STYLE_IDS {
            assert!(
                styles.contains(&format!(r#"w:styleId="{id}""#)),
                "styles.xml lacks {id}"
            );
        }
        // explicit fonts/colors only: no theme references (§5.4 / R-22).
        assert!(!styles.contains("Theme"), "{styles}");
        assert!(!styles.contains("themeColor"), "{styles}");
    }

    #[test]
    fn test_ensure_docx_styles_keeps_existing_definitions() {
        let custom = Style::new("Quote", StyleType::Paragraph)
            .name("Quote")
            .size(48);
        let mut docx = Docx::new().add_style(custom);
        ensure_docx_styles(&mut docx, &[]);
        let quotes = docx
            .styles
            .styles
            .iter()
            .filter(|style| style.style_id == "Quote")
            .count();
        assert_eq!(quotes, 1, "existing style must not be duplicated");
        assert_eq!(
            docx.styles.styles.len(),
            BASE_STYLE_IDS.len(),
            "remaining baseline styles are still registered"
        );
        let quote = docx.styles.find_style_by_id("Quote").expect("quote style");
        assert!(
            quote.run_property.sz.is_some(),
            "the existing (custom) definition must be kept"
        );
    }

    #[test]
    fn test_ensure_docx_styles_registers_requested_styles() {
        let mut docx = Docx::new();
        ensure_docx_styles(
            &mut docx,
            &blocks(
                r#"[
                    {"type":"paragraph","text":"x","style":"MyPara"},
                    {"type":"table","rows":[["a"]],"options":{"style":"MyTable"}}
                ]"#,
            ),
        );
        assert!(docx.styles.find_style_by_id("MyPara").is_some());
        assert!(docx.styles.find_style_by_id("MyTable").is_some());
        assert_eq!(
            docx.styles
                .find_style_by_id("MyTable")
                .map(|style| style.style_type),
            Some(StyleType::Table)
        );
    }

    #[test]
    fn test_normal_style_is_never_registered_twice() {
        let mut docx = Docx::new();
        ensure_docx_styles(
            &mut docx,
            &blocks(r#"[{"type":"paragraph","text":"x","style":"Normal"}]"#),
        );
        assert!(docx.styles.find_style_by_id("Normal").is_none());
    }

    // ---- numbering helpers ----

    #[test]
    fn test_ensure_list_numbering_reuses_existing_definitions() {
        let mut docx = Docx::new();
        let lists = blocks(
            r#"[{"type":"list","ordered":true,"items":[{"text":"a"}]},{"type":"list","ordered":true,"items":[{"text":"b"}]}]"#,
        );
        let first = ensure_list_numbering(&mut docx, &lists);
        let second = ensure_list_numbering(&mut docx, &lists);
        // The bullet definition is reused; ordered lists always get fresh num
        // instances (P2-3: each list restarts at 1) over one abstract stub.
        assert_eq!(first.bullet, second.bullet);
        assert_eq!(first.ordered.len(), 2);
        assert_ne!(first.ordered[0], first.ordered[1]);
        assert_ne!(first.ordered, second.ordered);
        assert_eq!(docx.numberings.abstract_nums.len(), 2);
        // 1 bullet num + 2 ordered nums per call.
        assert_eq!(docx.numberings.numberings.len(), 1 + 2 * 2);
    }

    #[test]
    fn test_ensure_list_numbering_avoids_taken_ids() {
        let mut docx = Docx::new();
        // A foreign decimal definition already owns id 100.
        docx.numberings = docx
            .numberings
            .add_abstract_numbering(ordered_abstract_numbering(100))
            .add_numbering(Numbering::new(100, 100));
        let lists = blocks(r#"[{"type":"list","ordered":true,"items":[{"text":"a"}]}]"#);
        let ids = ensure_list_numbering(&mut docx, &lists);
        // The existing abstract definition is reused, but the list gets a new
        // num instance that does not collide with id 100.
        assert_ne!(ids.ordered[0], 100);
        assert!(
            docx.numberings
                .numberings
                .iter()
                .any(|numbering| numbering.id == ids.ordered[0] && numbering.abstract_num_id == 100),
            "fresh num instance must reference the existing abstract definition"
        );
        assert_ne!(ids.bullet, 100, "bullet must not collide with id 100");
    }

    #[test]
    fn test_ordered_lists_get_independent_numbering() {
        let dir = test_dir();
        let lists = blocks(
            r#"[
                {"type":"list","ordered":true,"items":[{"text":"a1"},{"text":"a2"}]},
                {"type":"paragraph","text":"gap"},
                {"type":"list","ordered":true,"items":[{"text":"b1"}]}
            ]"#,
        );
        let mut docx = Docx::new();
        let ids = ensure_list_numbering(&mut docx, &lists);
        let children =
            blocks_to_children(&lists, dir.path(), Some(&ids)).expect("blocks map cleanly");
        for child in children {
            match child {
                DocumentChild::Paragraph(para) => docx = docx.add_paragraph(*para),
                other => docx.document.children.push(other),
            }
        }
        let data = pack(docx);
        let document = zip_entry(&data, "word/document.xml").expect("document.xml");
        let first = format!(r#"<w:numId w:val="{}" />"#, ids.ordered[0]);
        let second = format!(r#"<w:numId w:val="{}" />"#, ids.ordered[1]);
        assert!(document.contains(&first), "{document}");
        assert!(document.contains(&second), "{document}");
        assert_ne!(
            ids.ordered[0], ids.ordered[1],
            "each ordered list needs its own counter instance"
        );
        // One decimal abstract definition shared by two num instances.
        let numbering = zip_entry(&data, "word/numbering.xml").expect("numbering.xml");
        assert_eq!(
            numbering
                .matches(r#"<w:abstractNum w:abstractNumId="101""#)
                .count(),
            1,
            "{numbering}"
        );
        assert_eq!(
            numbering
                .matches(r#"<w:abstractNumId w:val="101" />"#)
                .count(),
            2,
            "two num instances must point at the shared abstract definition: {numbering}"
        );
    }

    #[test]
    fn test_blocks_need_numbering() {
        assert!(!blocks_need_numbering(&[]));
        assert!(!blocks_need_numbering(&blocks(
            r#"[{"type":"paragraph","text":"x"}]"#
        )));
        assert!(!blocks_need_numbering(&blocks(
            r#"[{"type":"list","ordered":false,"items":[]}]"#
        )));
        assert!(blocks_need_numbering(&blocks(
            r#"[{"type":"list","ordered":false,"items":[{"text":"a"}]}]"#
        )));
    }

    // ---- blocks -> children ----

    #[test]
    fn test_blocks_to_children_ten_types() {
        let dir = test_dir();
        let image_path = dir.path().join("pixel.bmp");
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            2,
            2,
            image::Rgb([0, 128, 255]),
        ));
        img.save_with_format(&image_path, image::ImageFormat::Bmp)
            .expect("write test image");

        let spec = serde_json::json!([
            {"type": "paragraph", "text": "body", "align": "center", "font": {"bold": true, "size": 12, "color": "#FF0000", "underline": true, "italic": true, "highlight": "yellow", "name": "Arial"}},
            {"type": "heading", "level": 3, "text": "head", "align": "right"},
            {"type": "list", "ordered": true, "items": [{"text": "one"}, {"text": "two", "level": 2}]},
            {"type": "table", "headers": ["h1", "h2"], "rows": [["a", "b"], ["c"]], "options": {"header_fill": "ABCDEF", "border": {"style": "double", "color": "123456", "size": 6}, "column_widths": [2.0, 3.0], "align": "center", "cell_padding": 0.05, "vertical_align": "center"}},
            {"type": "image", "path": image_path.to_string_lossy(), "width": 1.0, "align": "center"},
            {"type": "page_break"},
            {"type": "toc", "title": "Contents", "max_level": 4},
            {"type": "hyperlink", "text": "site", "url": "https://example.com"},
            {"type": "quote", "text": "quoted"},
            {"type": "code", "language": "rust", "text": "fn main() {\n}"}
        ]);
        let blocks: Vec<ContentBlock> =
            serde_json::from_value(spec).expect("blocks must deserialize");
        let mut docx = Docx::new();
        ensure_docx_styles(&mut docx, &blocks);
        let ids = ensure_list_numbering(&mut docx, &blocks);
        let children =
            blocks_to_children(&blocks, dir.path(), Some(&ids)).expect("blocks map cleanly");
        // 1 paragraph + 1 heading + 2 list items + 1 table + 1 image + 1 break
        // + title + toc + hyperlink + quote + 2 code lines = 13 children.
        assert_eq!(children.len(), 13);
        for child in children {
            match child {
                DocumentChild::Paragraph(para) => docx = docx.add_paragraph(*para),
                DocumentChild::Table(table) => docx = docx.add_table(*table),
                DocumentChild::TableOfContents(toc) => docx = docx.add_table_of_contents(*toc),
                other => docx.document.children.push(other),
            }
        }
        let data = pack(docx);
        let document = zip_entry(&data, "word/document.xml").expect("document.xml");
        assert!(
            document.contains(r#"<w:pStyle w:val="Heading3" />"#),
            "{document}"
        );
        assert!(
            document.contains(r#"<w:jc w:val="center" />"#),
            "{document}"
        );
        assert!(document.contains("<w:numPr>"), "{document}");
        assert!(document.contains("<w:tbl"), "{document}");
        assert!(document.contains("<w:drawing>"), "{document}");
        assert!(document.contains(r#"<w:br w:type="page" />"#), "{document}");
        assert!(document.contains("TOC"), "{document}");
        assert!(document.contains("<w:hyperlink"), "{document}");
        assert!(document.contains("ABCDEF"), "{document}");
        assert!(
            document.contains(r#"<w:shd w:val="clear" w:color="auto" w:fill="F0F0F0" />"#),
            "{document}"
        );
        assert!(document.contains("Consolas"), "{document}");
        let numbering = zip_entry(&data, "word/numbering.xml").expect("numbering.xml");
        assert!(
            numbering.contains(r#"<w:numFmt w:val="decimal""#),
            "{numbering}"
        );
        let rels = zip_entry(&data, "word/_rels/document.xml.rels").expect("rels");
        assert!(rels.contains("hyperlink"), "{rels}");
    }

    #[test]
    fn test_table_without_header_is_not_shaded() {
        let table = build_table(None, &[vec!["a".to_string(), "b".to_string()]], None)
            .expect("table builds");
        let mut docx = Docx::new().add_table(table);
        let data = pack(std::mem::replace(&mut docx, Docx::new()));
        let document = zip_entry(&data, "word/document.xml").expect("document.xml");
        assert!(!document.contains("D9E2F3"), "{document}");
    }

    #[test]
    fn test_table_header_shading_and_border_render() {
        let table = build_table(Some(&["h1".to_string()]), &[vec!["a".to_string()]], None)
            .expect("table builds");
        let docx = Docx::new().add_table(table);
        let data = pack(docx);
        let document = zip_entry(&data, "word/document.xml").expect("document.xml");
        assert!(document.contains("D9E2F3"), "{document}");
        assert!(document.contains("<w:tblBorders>"), "{document}");
        assert!(document.contains(r#"w:color="808080""#), "{document}");
    }

    #[test]
    fn test_build_table_applies_depth_options() {
        let options: TableOptions = serde_json::from_str(
            r#"{"header":true,"header_fill":"AABBCC","alternating_rows":true,"alternating_fill":"F2F2F2","layout":"autofit","width":6.0,"cell_margins":{"top":0.05,"bottom":0.1,"left":0.15,"right":0.2}}"#,
        )
        .expect("table options");
        let headers = vec!["H1".to_string(), "H2".to_string()];
        let rows = vec![
            vec!["a".to_string(), "b".to_string()],
            vec!["c".to_string(), "d".to_string()],
        ];
        let table = build_table(Some(&headers), &rows, Some(&options)).expect("table builds");
        let document = zip_entry(&pack(Docx::new().add_table(table)), "word/document.xml")
            .expect("document.xml");
        assert!(document.contains(r#"w:type="autofit""#), "{document}");
        assert!(document.contains(r#"w:tblW w:w="8640""#), "{document}");
        let margins = &document[document.find("<w:tblCellMar>").expect("margins")..];
        assert!(
            margins.contains(r#"<w:top w:w="72" w:type="dxa" />"#),
            "{margins}"
        );
        assert!(
            margins.contains(r#"<w:left w:w="216" w:type="dxa" />"#),
            "{margins}"
        );
        assert!(
            margins.contains(r#"<w:bottom w:w="144" w:type="dxa" />"#),
            "{margins}"
        );
        assert!(
            margins.contains(r#"<w:right w:w="288" w:type="dxa" />"#),
            "{margins}"
        );
        assert_eq!(document.matches("AABBCC").count(), 2, "{document}");
        // Rows 2 and 4 counted from 1: only the second row is banded.
        assert_eq!(document.matches("F2F2F2").count(), 2, "{document}");
    }

    #[test]
    fn test_table_border_none_clears_borders() {
        let table = build_table(
            Some(&["h1".to_string()]),
            &[],
            Some(&serde_json::from_str(r#"{"border":{"style":"none"}}"#).expect("table options")),
        )
        .expect("table builds");
        let docx = Docx::new().add_table(table);
        let data = pack(docx);
        let document = zip_entry(&data, "word/document.xml").expect("document.xml");
        assert!(document.contains("w:val=\"nil\""), "{document}");
    }

    #[test]
    fn test_table_column_width_count_mismatch_is_rejected() {
        let options: TableOptions =
            serde_json::from_str(r#"{"column_widths":[1.0]}"#).expect("options");
        let err = build_table(
            Some(&["a".to_string(), "b".to_string()]),
            &[],
            Some(&options),
        )
        .expect_err("mismatch must fail");
        assert!(err.contains("column_widths"), "{err}");
    }

    #[test]
    fn test_invalid_align_is_rejected() {
        let err = parse_alignment("sideways").expect_err("invalid alignment must fail");
        assert!(err.contains("Invalid align"), "{err}");
    }

    #[test]
    fn test_invalid_vertical_align_is_rejected() {
        let err = parse_vertical_align("up").expect_err("invalid alignment must fail");
        assert!(err.contains("Invalid vertical_align"), "{err}");
    }

    #[test]
    fn test_color_normalization() {
        assert_eq!(
            normalize_color(Some("#a1b2c3")).expect("color"),
            Some("A1B2C3".to_string())
        );
        assert_eq!(normalize_color(Some("  ")).expect("blank"), None);
        assert!(normalize_color(Some("red")).is_err());
        assert!(normalize_color(Some("#12345")).is_err());
    }

    #[test]
    fn test_font_size_and_image_size_validation() {
        let err = run_with_font(
            "x",
            Some(&FontSpec {
                name: None,
                size: Some(0.0),
                bold: None,
                italic: None,
                underline: None,
                color: None,
                highlight: None,
            }),
        )
        .expect_err("zero size must fail");
        assert!(err.contains("positive point size"), "{err}");

        let err = inches_to_emu(-1.0).expect_err("negative inches must fail");
        assert!(err.contains("positive number of inches"), "{err}");
        let err = inches_to_dxa(f64::NAN).expect_err("NaN inches must fail");
        assert!(err.contains("non-negative number of inches"), "{err}");
    }

    #[test]
    fn test_image_emu_keeps_aspect_ratio() {
        let (w, h) = image_emu(200, 100, Some(2.0), None).expect("width only");
        assert_eq!(w, 1_828_800);
        assert_eq!(h, 914_400);
        let (w, h) = image_emu(100, 200, None, Some(2.0)).expect("height only");
        assert_eq!(w, 914_400);
        assert_eq!(h, 1_828_800);
        let (w, h) = image_emu(96, 96, None, None).expect("pixel default");
        assert_eq!((w, h), (96 * 9525, 96 * 9525));
    }

    #[test]
    fn test_hyperlink_block_requires_url() {
        let dir = test_dir();
        let err = blocks_to_children(
            &blocks(r#"[{"type":"hyperlink","text":"x","url":"  "}]"#),
            dir.path(),
            None,
        )
        .expect_err("empty url must fail");
        assert!(err.contains("url must not be empty"), "{err}");
    }

    #[test]
    fn test_image_block_outside_working_dir_is_rejected() {
        let dir = test_dir();
        let outside = std::env::temp_dir().join("outside-office-blocks.bmp");
        std::fs::write(&outside, b"not an image").expect("write file");
        let spec = format!(
            r#"[{{"type":"image","path":"{}"}}]"#,
            outside.to_string_lossy().replace('\\', "\\\\")
        );
        let err = blocks_to_children(&blocks(&spec), dir.path(), None)
            .expect_err("outside path must fail");
        assert!(err.contains("Access denied"), "{err}");
        let _ = std::fs::remove_file(&outside);
    }

    #[test]
    fn test_reject_markdown_and_blocks() {
        let both = blocks(r#"[{"type":"paragraph","text":"x"}]"#);
        let err = reject_markdown_and_blocks(Some("# x"), Some(&both))
            .expect_err("both sources must fail");
        assert!(err.contains("mutually exclusive"), "{err}");
        assert!(reject_markdown_and_blocks(Some("# x"), None).is_ok());
        assert!(reject_markdown_and_blocks(None, Some(&both)).is_ok());
        // P2-1: an empty markdown string counts as "not provided", so blocks win.
        assert!(reject_markdown_and_blocks(Some(""), Some(&both)).is_ok());
        assert!(reject_markdown_and_blocks(Some("   "), Some(&both)).is_ok());
        // P2-2: an explicitly empty blocks array is rejected everywhere.
        let err = reject_markdown_and_blocks(None, Some(&[])).expect_err("empty blocks must fail");
        assert!(err.contains("must not be empty"), "{err}");
        let err = reject_markdown_and_blocks(Some("# x"), Some(&[]))
            .expect_err("empty blocks must fail even with markdown");
        assert!(err.contains("must not be empty"), "{err}");
    }

    #[test]
    fn test_table_style_is_applied_to_the_table() {
        let options: TableOptions =
            serde_json::from_str(r#"{"style":"MyTable"}"#).expect("table options");
        let table =
            build_table(Some(&["h".to_string()]), &[], Some(&options)).expect("table builds");
        let data = pack(Docx::new().add_table(table));
        let document = zip_entry(&data, "word/document.xml").expect("document.xml");
        assert!(
            document.contains(r#"<w:tblStyle w:val="MyTable" />"#),
            "options.style must reach w:tblStyle: {document}"
        );
    }

    #[test]
    fn test_table_header_without_headers_is_rejected() {
        let options: TableOptions =
            serde_json::from_str(r#"{"header":true}"#).expect("table options");
        let err = build_table(None, &[vec!["a".to_string()]], Some(&options))
            .expect_err("header without headers must fail");
        assert!(err.contains("requires a 'headers' list"), "{err}");
    }

    #[test]
    fn test_invalid_highlight_is_rejected() {
        let err = normalize_highlight(Some("banana")).expect_err("invalid highlight must fail");
        assert!(err.contains("Invalid highlight"), "{err}");
        assert_eq!(
            normalize_highlight(Some("YELLOW")).expect("valid highlight"),
            Some("yellow".to_string())
        );
        assert_eq!(
            normalize_highlight(Some("darkBlue")).expect("camelCase highlight"),
            Some("darkBlue".to_string())
        );
        assert_eq!(normalize_highlight(Some("  ")).expect("blank"), None);
        let err = run_with_font(
            "x",
            Some(&FontSpec {
                name: None,
                size: None,
                bold: None,
                italic: None,
                underline: None,
                color: None,
                highlight: Some("banana".to_string()),
            }),
        )
        .expect_err("font.highlight must be validated");
        assert!(err.contains("Invalid highlight"), "{err}");
    }

    #[test]
    fn test_block_json_is_strict_about_types() {
        let err = serde_json::from_str::<ContentBlock>(r#"{"type":"unknown"}"#)
            .expect_err("unknown block type must fail");
        assert!(err.to_string().contains("unknown"), "{err}");
        let err = serde_json::from_str::<ContentBlock>(r#"{"type":"quote","text":"x","extra":1}"#)
            .expect_err("unknown field must fail");
        assert!(err.to_string().contains("extra"), "{err}");
        // `merge` is a supported table option (batch 2); its shape is strict.
        let parsed = block(
            r#"{"type":"table","rows":[["a"]],"options":{"merge":{"start_row":0,"start_col":0,"end_row":0,"end_col":1}}}"#,
        );
        match parsed {
            ContentBlock::Table { options, .. } => {
                assert_eq!(
                    options
                        .and_then(|options| options.merge)
                        .map(|merge| merge.end_col),
                    Some(1)
                );
            }
            other => panic!("unexpected block: {other:?}"),
        }
        let err = serde_json::from_str::<ContentBlock>(
            r#"{"type":"table","rows":[["a"]],"options":{"merge":{"start_row":0}}}"#,
        )
        .expect_err("incomplete merge spec must fail");
        assert!(err.to_string().contains("start_col"), "{err}");
        let heading = block(r#"{"type":"heading","level":2,"text":"t"}"#);
        assert!(matches!(heading, ContentBlock::Heading { level: 2, .. }));
    }

    #[test]
    fn test_list_block_without_numbering_is_rejected() {
        let dir = test_dir();
        let err = blocks_to_children(
            &blocks(r#"[{"type":"list","ordered":false,"items":[{"text":"a"}]}]"#),
            dir.path(),
            None,
        )
        .expect_err("list without numbering must fail");
        assert!(err.contains("numbering"), "{err}");
    }

    // ---- fix2-office 批 2: table merge / table options ----

    fn options(json: &str) -> TableOptions {
        serde_json::from_str(json).expect("table options JSON")
    }

    #[test]
    fn test_table_merge_writes_grid_span_and_v_merge() {
        let spec = serde_json::json!([
            {"type": "table", "rows": [["a", "b", "c"], ["d", "e", "f"], ["g", "h", "i"]],
             "options": {"merge": {"start_row": 0, "start_col": 0, "end_row": 1, "end_col": 1}}}
        ]);
        let blocks: Vec<ContentBlock> = serde_json::from_value(spec).expect("blocks");
        let mut docx = Docx::new();
        let children = blocks_to_children(&blocks, Path::new("."), None).expect("table builds");
        for child in children {
            if let DocumentChild::Table(table) = child {
                docx = docx.add_table(*table);
            } else {
                docx.document.children.push(child);
            }
        }
        let data = pack(docx);
        let document = zip_entry(&data, "word/document.xml").expect("document.xml");
        assert!(
            document.contains(r#"<w:gridSpan w:val="2" />"#),
            "horizontal span must be written: {document}"
        );
        assert!(
            document.contains(r#"<w:vMerge w:val="restart" />"#),
            "first row must restart the vertical merge: {document}"
        );
        assert!(
            document.contains(r#"<w:vMerge w:val="continue" />"#),
            "second row must continue the vertical merge: {document}"
        );
        // The covered cells' text moved into the kept cell (no data loss):
        // a, b, d, e in the merged cell, c / f, g / h / i untouched.
        assert_eq!(document.matches("<w:tc>").count(), 7, "{document}");
        for text in ["a", "b", "d", "e", "c", "f", "g", "h", "i"] {
            assert!(document.contains(&format!(">{text}<")), "{document}");
        }
    }

    #[test]
    fn test_table_merge_validation() {
        let table = build_table(Some(&["a".to_string()]), &[], None).expect("table");
        let mut table = table;

        let single = MergeSpec {
            start_row: 0,
            start_col: 0,
            end_row: 0,
            end_col: 0,
        };
        let err = apply_merge(&mut table, &single).expect_err("single cell must fail");
        assert!(err.contains("at least two cells"), "{err}");

        let out_of_range = MergeSpec {
            start_row: 0,
            start_col: 0,
            end_row: 5,
            end_col: 1,
        };
        let err = apply_merge(&mut table, &out_of_range).expect_err("row out of range");
        assert!(err.contains("end_row 5 out of range"), "{err}");

        let reversed = MergeSpec {
            start_row: 1,
            start_col: 0,
            end_row: 0,
            end_col: 1,
        };
        let err = apply_merge(&mut table, &reversed).expect_err("reversed range");
        assert!(err.contains("start_row<=end_row"), "{err}");
    }

    #[test]
    fn test_apply_table_options_to_existing_table() {
        let table = build_table(
            Some(&["h1".to_string(), "h2".to_string()]),
            &[
                vec!["a".to_string(), "b".to_string()],
                vec!["c".to_string(), "d".to_string()],
            ],
            None,
        )
        .expect("table builds");
        let mut table = table;
        let table_options = options(
            r#"{
                "header": true,
                "header_fill": "ABCDEF",
                "border": {"style": "double", "color": "123456", "size": 6},
                "column_widths": [1.5, 2.5],
                "align": "center",
                "cell_padding": 0.05,
                "vertical_align": "center"
            }"#,
        );
        apply_table_options_to_table(&mut table, &table_options).expect("options apply");
        let data = pack(Docx::new().add_table(table));
        let document = zip_entry(&data, "word/document.xml").expect("document.xml");
        assert!(document.contains("ABCDEF"), "header shading: {document}");
        assert!(document.contains(r#"w:color="123456""#), "{document}");
        assert!(
            document.contains(r#"<w:gridCol w:w="2160" w:type="dxa" />"#),
            "{document}"
        );
        assert!(
            document.contains(r#"<w:gridCol w:w="3600" w:type="dxa" />"#),
            "{document}"
        );
        assert!(
            document.contains(r#"<w:tcW w:w="2160" w:type="dxa" />"#),
            "{document}"
        );
        assert!(document.contains("<w:tblCellMar>"), "{document}");
        assert!(
            document.contains(r#"<w:jc w:val="center" />"#),
            "{document}"
        );
        assert!(
            document.contains(r#"<w:vAlign w:val="center" />"#),
            "{document}"
        );
    }

    #[test]
    fn test_text_format_spec_applies_to_run() {
        let spec: TextFormatSpec = serde_json::from_str(
            r##"{"name":"Arial","size":14,"bold":true,"italic":true,"underline":true,"strike":true,"color":"#FF0000","highlight":"yellow","superscript":true}"##,
        )
        .expect("text spec");
        let mut run = Run::new().add_text("x");
        apply_text_format(&mut run, &spec).expect("format applies");
        let data = pack(Docx::new().add_paragraph(Paragraph::new().add_run(run)));
        let document = zip_entry(&data, "word/document.xml").expect("document.xml");
        assert!(document.contains(r#"w:ascii="Arial""#), "{document}");
        assert!(document.contains(r#"<w:sz w:val="28" />"#), "{document}");
        assert!(document.contains("<w:b />"), "{document}");
        assert!(document.contains("<w:i />"), "{document}");
        assert!(document.contains(r#"<w:u w:val="single" />"#), "{document}");
        assert!(document.contains("<w:strike />"), "{document}");
        assert!(document.contains("FF0000"), "{document}");
        assert!(
            document.contains(r#"<w:highlight w:val="yellow" />"#),
            "{document}"
        );
        assert!(
            document.contains(r#"<w:vertAlign w:val="superscript" />"#),
            "{document}"
        );

        // false removes the attribute again (no silent no-op).
        let off: TextFormatSpec =
            serde_json::from_str(r#"{"bold":false,"subscript":true}"#).expect("spec");
        let mut run = Run::new().add_text("y").bold();
        apply_text_format(&mut run, &off).expect("format applies");
        let data = pack(Docx::new().add_paragraph(Paragraph::new().add_run(run)));
        let document = zip_entry(&data, "word/document.xml").expect("document.xml");
        assert!(document.contains(r#"<w:b w:val="false" />"#), "{document}");
        assert!(
            document.contains(r#"<w:vertAlign w:val="subscript" />"#),
            "{document}"
        );

        let both: TextFormatSpec =
            serde_json::from_str(r#"{"superscript":true,"subscript":true}"#).expect("spec");
        let err = apply_text_format(&mut Run::new().add_text("z"), &both)
            .expect_err("super+sub must fail");
        assert!(err.contains("superscript and subscript"), "{err}");
    }

    #[test]
    fn test_paragraph_format_spec_applies() {
        let spec: ParagraphFormatSpec = serde_json::from_str(
            r#"{"align":"center","indent_left":0.5,"indent_first_line":0.25,"line_spacing":1.5,"space_before":6,"space_after":12}"#,
        )
        .expect("paragraph spec");
        let mut para = Paragraph::new().add_run(Run::new().add_text("p"));
        apply_paragraph_format(&mut para, &spec).expect("format applies");
        let data = pack(Docx::new().add_paragraph(para));
        let document = zip_entry(&data, "word/document.xml").expect("document.xml");
        assert!(
            document.contains(r#"<w:jc w:val="center" />"#),
            "{document}"
        );
        assert!(document.contains(r#"w:left="720""#), "{document}");
        assert!(document.contains(r#"w:firstLine="360""#), "{document}");
        assert!(document.contains(r#"w:line="360""#), "{document}");
        assert!(document.contains(r#"w:lineRule="auto""#), "{document}");
        assert!(document.contains(r#"w:before="120""#), "{document}");
        assert!(document.contains(r#"w:after="240""#), "{document}");

        let conflict: ParagraphFormatSpec =
            serde_json::from_str(r#"{"indent_first_line":0.1,"hanging":0.2}"#).expect("spec");
        let err = apply_paragraph_format(&mut Paragraph::new(), &conflict)
            .expect_err("first_line+hanging must fail");
        assert!(err.contains("indent_first_line and hanging"), "{err}");
    }

    #[test]
    fn test_document_format_spec_applies() {
        let spec: DocumentFormatSpec = serde_json::from_str(
            r#"{"page_size":"a4","orientation":"landscape","margins":{"top":1.0,"left":0.5}}"#,
        )
        .expect("document spec");
        let mut docx = Docx::new();
        apply_document_format(&mut docx, &spec, None).expect("format applies");
        let data = pack(docx);
        let document = zip_entry(&data, "word/document.xml").expect("document.xml");
        assert!(document.contains(r#"w:orient="landscape""#), "{document}");
        assert!(document.contains(r#"<w:pgMar w:top="1440""#), "{document}");
        assert!(document.contains(r#"w:left="720""#), "{document}");
        // untouched margins keep their defaults (bottom/right = 1701).
        assert!(document.contains(r#"w:bottom="1701""#), "{document}");
        assert!(document.contains(r#"w:right="1701""#), "{document}");

        let bad: DocumentFormatSpec = serde_json::from_str(r#"{"page_size":"a3"}"#).expect("spec");
        let err = apply_document_format(&mut Docx::new(), &bad, None).expect_err("unknown size");
        assert!(err.contains("Invalid page_size 'a3'"), "{err}");
    }

    // ---- F-D8: header / footer / page numbering ----

    #[test]
    fn test_document_format_header_footer_and_page_number() {
        let spec: DocumentFormatSpec = serde_json::from_str(
            r#"{"header":"Confidential","footer":"Page {page} of {numpages}","page_number_start":3}"#,
        )
        .expect("document spec");
        let mut docx = Docx::new();
        ensure_docx_styles(&mut docx, &[]);
        apply_document_format(&mut docx, &spec, None).expect("document furniture applies");
        let data = pack(docx);

        let document = zip_entry(&data, "word/document.xml").expect("document.xml");
        // w:headerReference / w:footerReference carry the rIds docx-rs derives
        // from the header/footer count (rIdHeader1 / rIdFooter1).
        assert!(
            document.contains("w:headerReference") && document.contains("rIdHeader1"),
            "{document}"
        );
        assert!(
            document.contains("w:footerReference") && document.contains("rIdFooter1"),
            "{document}"
        );
        assert!(
            document.contains("w:pgNumType") && document.contains(r#"w:start="3""#),
            "{document}"
        );

        let header = zip_entry(&data, "word/header1.xml").expect("header1.xml part");
        assert!(header.contains("Confidential"), "{header}");
        let footer = zip_entry(&data, "word/footer1.xml").expect("footer1.xml part");
        assert!(footer.contains("Page "), "{footer}");
        assert!(footer.contains("PAGE"), "{footer}");
        assert!(footer.contains("NUMPAGES"), "{footer}");

        // The header/footer rIds resolve through the document relationships and
        // both parts are declared in [Content_Types].xml.
        let rels = zip_entry(&data, "word/_rels/document.xml.rels").expect("document rels");
        assert!(rels.contains(r#"Id="rIdHeader1""#), "{rels}");
        assert!(rels.contains("header1.xml"), "{rels}");
        assert!(rels.contains(r#"Id="rIdFooter1""#), "{rels}");
        assert!(rels.contains("footer1.xml"), "{rels}");
        let content_types = zip_entry(&data, "[Content_Types].xml").expect("content types");
        assert!(
            content_types.contains("/word/header1.xml"),
            "{content_types}"
        );
        assert!(
            content_types.contains("/word/footer1.xml"),
            "{content_types}"
        );
    }

    #[test]
    fn test_document_format_without_furniture_keeps_defaults() {
        let spec: DocumentFormatSpec =
            serde_json::from_str(r#"{"margins":{"top":1.0}}"#).expect("spec");
        let mut docx = Docx::new();
        apply_document_format(&mut docx, &spec, None).expect("margins only");
        let data = pack(docx);
        assert!(zip_entry(&data, "word/header1.xml").is_none());
        assert!(zip_entry(&data, "word/footer1.xml").is_none());
        let document = zip_entry(&data, "word/document.xml").expect("document.xml");
        assert!(!document.contains("w:headerReference"), "{document}");
        assert!(!document.contains("w:pgNumType"), "{document}");
    }

    // ---- N01: relationship hygiene of the write exit ----

    /// Every relationship of a produced package resolves to a part of it.
    ///
    /// The writer's unconditional `rId5 → commentsExtended.xml` used to survive
    /// the part-dropping pass (D07), so every produced file was an inconsistent
    /// OPC package that python-docx refused to open.
    #[test]
    fn test_n01_packed_package_has_no_dangling_relationship() {
        let data = pack_docx_bytes(
            Docx::new().add_paragraph(Paragraph::new().add_run(Run::new().add_text("Body"))),
        )
        .expect("pack");
        assert_eq!(dangling_relationships(&data), Vec::<String>::new());
        let rels = zip_entry(&data, "word/_rels/document.xml.rels").expect("rels");
        assert!(!rels.contains("comments.xml"), "{rels}");
        assert!(!rels.contains("commentsExtended.xml"), "{rels}");
    }

    /// A document that really carries comments keeps both parts and both
    /// relationships: nothing is stripped, so nothing may be dropped either.
    #[test]
    fn test_n01_comment_documents_keep_their_relationship_targets() {
        let comment = Comment::new(1)
            .author("Alice")
            .date("2026-01-02T03:04:05Z")
            .add_paragraph(Paragraph::new().add_run(Run::new().add_text("Remark")));
        let docx = Docx::new().add_paragraph(
            Paragraph::new()
                .add_run(Run::new().add_text("The "))
                .add_comment_start(comment)
                .add_run(Run::new().add_text("quick brown"))
                .add_comment_end(1),
        );
        let data = pack_docx_bytes(docx).expect("pack");
        assert_eq!(dangling_relationships(&data), Vec::<String>::new());
        assert!(zip_entry(&data, "word/comments.xml").is_some());
        assert!(zip_entry(&data, "word/commentsExtended.xml").is_some());
    }

    /// The relationship rewrite is name-agnostic: a nested `.rels` part, a
    /// relative `../` target, a package-absolute target and an external target
    /// are each resolved the way OPC defines it.
    #[test]
    fn test_n01_relationship_targets_resolve_per_opc_rules() {
        let mut parts = std::collections::HashSet::new();
        for name in ["word/media/image1.png", "word/styles.xml"] {
            parts.insert(name.to_string());
        }

        // A nested part resolves against its own folder.
        let header = concat!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            r#"<Relationship Id="rId1" Type="…/image" Target="media/image1.png" />"#,
            r#"<Relationship Id="rId2" Type="…/image" Target="media/gone.png" />"#,
            r#"</Relationships>"#,
        );
        let rewritten = strip_dangling_relationships(
            header.as_bytes(),
            "word/_rels/header1.xml.rels",
            &parts,
        )
        .expect("rewrite");
        let rewritten = String::from_utf8(rewritten).expect("utf8");
        assert!(rewritten.contains("media/image1.png"), "{rewritten}");
        assert!(!rewritten.contains("gone.png"), "{rewritten}");

        // Package-absolute targets, `../` targets and external targets.
        let document = concat!(
            r#"<Relationships xmlns="…">"#,
            r#"<Relationship Id="rId1" Type="…/styles" Target="/word/styles.xml" />"#,
            r#"<Relationship Id="rId2" Type="…/image" Target="../word/media/image1.png" />"#,
            r#"<Relationship Id="rId3" Type="…/hyperlink" Target="https://example.com/x" TargetMode="External" />"#,
            r#"<Relationship Id="rId4" Type="…/image" Target="../../outside.png" />"#,
            r#"</Relationships>"#,
        );
        let rewritten = strip_dangling_relationships(
            document.as_bytes(),
            "word/_rels/document.xml.rels",
            &parts,
        )
        .expect("rewrite");
        let rewritten = String::from_utf8(rewritten).expect("utf8");
        for kept in ["/word/styles.xml", "../word/media/image1.png", "example.com"] {
            assert!(rewritten.contains(kept), "{kept} missing from {rewritten}");
        }
        assert!(!rewritten.contains("outside.png"), "{rewritten}");
        assert_eq!(attribute(&rewritten, "Target"), Some("/word/styles.xml"));
        assert_eq!(rels_base_dir("_rels/.rels"), Some(""));
        assert_eq!(rels_base_dir("word/_rels/document.xml.rels"), Some("word/"));
        assert_eq!(rels_base_dir("word/document.xml"), None);
    }

    // ---- D4: OPC part-name rules of the relationship rewrite ----

    /// A target that is percent-encoded or differs from the part name in ASCII
    /// case must resolve to the part (OPC compares decoded, case-folded names)
    /// and never be dropped as dangling; a target that only looks similar still
    /// is, and `../` / package-absolute / external targets keep their meaning.
    #[test]
    fn test_d4_relationship_targets_follow_opc_name_rules() {
        // `parts` holds the folded names `strip_zip_entries` records.
        let mut parts = std::collections::HashSet::new();
        for name in [
            "word/media/logo a.png",
            "word/media/image1.png",
            "word/styles.xml",
        ] {
            parts.insert(name.to_ascii_lowercase());
        }
        let xml = concat!(
            r#"<Relationships xmlns="…">"#,
            r#"<Relationship Id="rId1" Type="…/image" Target="media/logo%20a.png" />"#,
            r#"<Relationship Id="rId2" Type="…/image" Target="Media/IMAGE1.PNG" />"#,
            r#"<Relationship Id="rId3" Type="…/styles" Target="/WORD/Styles.XML" />"#,
            r#"<Relationship Id="rId4" Type="…/image" Target="MEDIA/LOGO%20A.PNG" />"#,
            r#"<Relationship Id="rId5" Type="…/image" Target="media/logo%2520a.png" />"#,
            r#"<Relationship Id="rId6" Type="…/image" Target="../word/media/image1.png" />"#,
            r#"<Relationship Id="rId7" Type="…/hyperlink" Target="https://example.com/x" TargetMode="External" />"#,
            r#"<Relationship Id="rId8" Type="…/image" Target="../../outside.png" />"#,
            r#"</Relationships>"#,
        );
        let rewritten =
            strip_dangling_relationships(xml.as_bytes(), "word/_rels/document.xml.rels", &parts)
                .expect("rewrite");
        let rewritten = String::from_utf8(rewritten).expect("utf8");
        for kept in [
            r#"Target="media/logo%20a.png""#,
            r#"Target="Media/IMAGE1.PNG""#,
            r#"Target="/WORD/Styles.XML""#,
            r#"Target="MEDIA/LOGO%20A.PNG""#,
            r#"Target="../word/media/image1.png""#,
            "example.com",
        ] {
            assert!(rewritten.contains(kept), "{kept} missing from {rewritten}");
        }
        // `%2520` decodes to the literal `%20`, which is not a part name, and a
        // target that walks out of the package reaches no part either.
        assert!(!rewritten.contains("%2520"), "{rewritten}");
        assert!(!rewritten.contains("outside.png"), "{rewritten}");
    }

    /// A dangling element may only be cut when its full range is known: a `>`
    /// inside a single-quoted attribute must not truncate it (half an element
    /// would be written back), and an element with a separate closing tag ends
    /// the pass instead of leaving `</Relationship>` orphaned.
    #[test]
    fn test_d4_relationship_rewrite_only_cuts_self_closing_elements() {
        let mut parts = std::collections::HashSet::new();
        parts.insert("word/styles.xml".to_string());
        let xml = concat!(
            r#"<Relationships xmlns="…">"#,
            r#"<Relationship Id="rId1" Type="…/styles" Target="/word/styles.xml" />"#,
            r#"<Relationship Id="rId2" Type="…/image" Target="media/gone.png" Label='a>b' />"#,
            r#"<Relationship Id="rId3" Type="…/image" Target="media/gone.png"></Relationship>"#,
            r#"<Relationship Id="rId4" Type="…/image" Target="media/gone.png" />"#,
            r#"</Relationships>"#,
        );
        let rewritten =
            strip_dangling_relationships(xml.as_bytes(), "word/_rels/document.xml.rels", &parts)
                .expect("rewrite");
        let rewritten = String::from_utf8(rewritten).expect("utf8");
        // rId2 is dangling with a `Label='a>b'`: the whole element goes, and the
        // `>` inside the single-quoted value never ends it early.
        assert!(!rewritten.contains("b' />"), "{rewritten}");
        assert!(!rewritten.contains("rId2"), "{rewritten}");
        // Fail-open from rId3 on: its end is unknown, so it stays and the pass
        // stops (rId4 is still there, not half-removed).
        assert!(rewritten.contains(r#"Target="/word/styles.xml""#), "{rewritten}");
        assert!(
            rewritten.contains(r#"Target="media/gone.png"></Relationship>"#),
            "{rewritten}"
        );
        assert!(rewritten.contains(r#"<Relationship Id="rId4""#), "{rewritten}");
    }

    // ---- D5: `xml:space` of the field codes across the writer ----

    /// A `<w:instrText>` whose text carries surrounding whitespace gets
    /// `xml:space="preserve"` back (Word's own criterion) although the model
    /// only carries the text; a code without surrounding whitespace stays
    /// attribute-free (no blanket injection).
    #[test]
    fn test_d5_instr_text_space_preserve_is_reemitted() {
        let field = |text: &str| {
            let run = Run::new()
                .add_field_char(FieldCharType::Begin, false)
                .add_instr_text(InstrText::Unsupported(text.to_string()))
                .add_field_char(FieldCharType::Separate, false)
                .add_text("1")
                .add_field_char(FieldCharType::End, false);
            Docx::new().add_paragraph(Paragraph::new().add_run(run))
        };

        let data = pack_docx_bytes(field(" PAGE  \\* MERGEFORMAT ")).expect("pack");
        let document = zip_entry(&data, "word/document.xml").expect("document.xml");
        assert!(
            document.contains(
                r#"<w:instrText xml:space="preserve"> PAGE  \* MERGEFORMAT </w:instrText>"#
            ),
            "{document}"
        );

        let data = pack_docx_bytes(field("PAGE")).expect("pack");
        let document = zip_entry(&data, "word/document.xml").expect("document.xml");
        assert!(
            document.contains("<w:instrText>PAGE</w:instrText>"),
            "{document}"
        );
    }

    // ---- F3-01: default style markers ----

    /// Every produced package declares one default per style family, and the
    /// paragraph default is the writer's own `Normal` (marked in place).
    #[test]
    fn test_f3_01_packed_styles_declare_every_default_family() {
        let data = pack_docx_bytes(
            Docx::new().add_paragraph(Paragraph::new().add_run(Run::new().add_text("Body"))),
        )
        .expect("pack");
        let styles = zip_entry(&data, "word/styles.xml").expect("styles.xml");
        for expected in [
            r#"<w:style w:type="paragraph" w:styleId="Normal" w:default="1">"#,
            r#"<w:style w:type="character" w:default="1" w:styleId="DefaultParagraphFont">"#,
            r#"<w:style w:type="table" w:default="1" w:styleId="TableNormal">"#,
            r#"<w:style w:type="numbering" w:default="1" w:styleId="NoList">"#,
        ] {
            assert!(
                styles.contains(expected),
                "styles.xml lacks {expected}: {styles}"
            );
        }
        // Exactly one default per family: style resolution takes the last
        // default of a family, so a duplicate would be a silent override.
        assert_eq!(styles.matches(r#"w:default="1""#).count(), 4, "{styles}");
    }

    /// A marker-less `Normal` is patched in place (no second paragraph
    /// default), a declared family is not duplicated, and the pass is
    /// idempotent — the rest of the part survives verbatim.
    #[test]
    fn test_f3_01_markerless_normal_is_patched_without_duplicates() {
        let part = concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<w:styles xmlns:w="x"><w:docDefaults /><w:latentStyles />"#,
            r#"<w:style w:type="paragraph" w:styleId="Normal"><w:name w:val="Normal" /></w:style>"#,
            r#"<w:style w:type="character" w:default="true" w:styleId="DefaultParagraphFont"><w:name w:val="Default Paragraph Font" /></w:style>"#,
            r#"</w:styles>"#,
        );
        let patched = add_default_style_markers(part).expect("the part lacks two default families");
        assert!(
            patched.contains(r#"<w:style w:type="paragraph" w:styleId="Normal" w:default="1">"#),
            "{patched}"
        );
        assert_eq!(
            patched.matches(r#"w:type="character""#).count(),
            1,
            "{patched}"
        );
        assert_eq!(patched.matches(r#"w:styleId="Normal""#).count(), 1, "{patched}");
        assert!(patched.contains(r#"w:styleId="TableNormal""#), "{patched}");
        assert!(patched.contains(r#"w:styleId="NoList""#), "{patched}");
        // The additions land before the closing tag, after every existing
        // style (the schema requires docDefaults/latentStyles to come first).
        let appended_at = patched.find(r#"w:styleId="TableNormal""#).unwrap();
        assert!(appended_at < patched.find("</w:styles>").unwrap(), "{patched}");
        assert!(patched.contains("<w:latentStyles />"), "{patched}");
        // `w:default="true"` counts as a declared default, and a second pass
        // has nothing left to add.
        assert_eq!(add_default_style_markers(&patched), None);
    }
}

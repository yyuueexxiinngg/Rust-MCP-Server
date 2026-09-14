use crate::utils::image_utils::{detect_mime_from_bytes, get_image_dimensions};
use crate::utils::office_format::{is_old_format, OfficeFormat};
use crate::utils::office_render::OfficePageImage;
use ppt_rs::oxml::slide::ParsedSlide;
use ppt_rs::oxml::xmlchemy::{XmlElement, XmlParser};
use std::collections::HashMap;
use std::io::{Cursor, Read, Write};

#[derive(Debug, Clone)]
pub struct ImageMeta {
    pub index: usize,
    pub path: String,
    pub filename: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub size_bytes: u64,
    pub description: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SlideContent {
    pub index: usize,
    pub images: Vec<(String, u32, u32, u64)>,
    pub text: String,
}

pub fn extract_text_from_bytes(
    data: &[u8],
    format: OfficeFormat,
    sheet_name: Option<&str>,
) -> Result<String, String> {
    if is_old_format(format) {
        return Err(format!(
            "{:?} is a legacy Office binary format and cannot be parsed directly. \
            LibreOffice is required to convert it to the modern OpenXML format first.",
            format
        ));
    }
    match format {
        OfficeFormat::Docx | OfficeFormat::Doc => extract_docx_text(data),
        OfficeFormat::Pptx | OfficeFormat::Ppt => extract_pptx_text(data),
        OfficeFormat::Xlsx | OfficeFormat::Xls => extract_xlsx_text(data, sheet_name),
        OfficeFormat::Pdf => extract_pdf_text(data),
        OfficeFormat::Ipynb => extract_ipynb_text(data),
        OfficeFormat::Unknown => Err("Unsupported office format".to_string()),
    }
}

pub fn extract_docx_markdown(data: &[u8]) -> Result<String, String> {
    use docx_rs::*;

    let docx = read_docx(data).map_err(|e| format!("DOCX read error: {}", e))?;
    let mut md = String::new();
    let heading_map = docx.styles.create_heading_style_map();
    let image_map: HashMap<String, usize> = docx
        .images
        .iter()
        .enumerate()
        .map(|(i, (id, _, _, _))| (id.clone(), i))
        .collect();
    let mut ctx = DocxMarkdownCtx {
        heading_map: &heading_map,
        image_map: &image_map,
        hyperlinks: docx_hyperlink_targets(data),
        number_formats: docx_number_formats(&docx),
        list_counters: HashMap::new(),
    };

    render_document_children_markdown(&docx.document.children, &mut md, &mut ctx);

    Ok(md.trim().to_string())
}

/// Read-side state of the DOCX → markdown renderer.
///
/// Two lookups cannot be derived from the parsed paragraph tree itself: the
/// number format of a list level (D08 — the XML distinguishes bullets from
/// ordered lists, the model only carries `numId`/`ilvl`) and the target of an
/// external hyperlink (D09 — the reader fills `rid` but leaves the writer-only
/// `path` empty).
struct DocxMarkdownCtx<'a> {
    heading_map: &'a HashMap<String, usize>,
    image_map: &'a HashMap<String, usize>,
    /// `rId → Target` of the `.../hyperlink` relationships of
    /// `word/_rels/document.xml.rels`.
    hyperlinks: HashMap<String, String>,
    /// `(numId, ilvl) → w:numFmt` value (`bullet`, `decimal`, `lowerLetter`, ...).
    number_formats: HashMap<(usize, usize), String>,
    /// Running ordered-list counters, keyed like `number_formats`: one counter
    /// per `numId`/`ilvl` pair, so a second list restarting the same definition
    /// continues where the definition left off — the same rule Word applies.
    list_counters: HashMap<(usize, usize), usize>,
}

impl DocxMarkdownCtx<'_> {
    /// D08: the marker a `w:numPr` paragraph renders with. A `bullet` level is
    /// unordered (`- `), `none` renders no marker at all, every other format
    /// counts up (`1. `, `2. `, ...).
    fn list_marker(&mut self, num_id: usize, level: usize) -> String {
        let format = self
            .number_formats
            .get(&(num_id, level))
            .map(String::as_str)
            .unwrap_or("decimal");
        match format {
            "bullet" => "- ".to_string(),
            "none" => String::new(),
            _ => {
                let counter = self.list_counters.entry((num_id, level)).or_insert(0);
                *counter += 1;
                format!("{}. ", counter)
            }
        }
    }
}

/// `(numId, ilvl) → w:numFmt` of every list definition the document carries.
///
/// `w:num` maps `numId → abstractNumId`; a `w:lvlOverride/w:lvl` of the
/// numbered instance supersedes the abstract level it overrides.
fn docx_number_formats(docx: &docx_rs::Docx) -> HashMap<(usize, usize), String> {
    let mut abstract_levels: HashMap<usize, HashMap<usize, String>> = HashMap::new();
    for abstract_num in &docx.numberings.abstract_nums {
        let levels = abstract_num
            .levels
            .iter()
            .map(|level| (level.level, level.format.val.clone()))
            .collect();
        abstract_levels.insert(abstract_num.id, levels);
    }

    let mut formats = HashMap::new();
    for numbering in &docx.numberings.numberings {
        if let Some(levels) = abstract_levels.get(&numbering.abstract_num_id) {
            for (level, format) in levels {
                formats.insert((numbering.id, *level), format.clone());
            }
        }
        for override_ in &numbering.level_overrides {
            if let Some(level) = &override_.override_level {
                formats.insert((numbering.id, override_.level), level.format.val.clone());
            }
        }
    }
    formats
}

/// D09: `rId → URL` of the hyperlink relationships of
/// `word/_rels/document.xml.rels`.
///
/// A package without that part (or without any hyperlink relationship) yields
/// an empty map — the renderer then falls back to the bare link text, exactly
/// as it did before.
fn docx_hyperlink_targets(data: &[u8]) -> HashMap<String, String> {
    let Ok(mut archive) = zip::ZipArchive::new(Cursor::new(data)) else {
        return HashMap::new();
    };
    let Ok(mut entry) = archive.by_name("word/_rels/document.xml.rels") else {
        return HashMap::new();
    };
    let mut xml = String::new();
    if entry.read_to_string(&mut xml).is_err() {
        return HashMap::new();
    }
    hyperlink_relationships(&xml)
}

/// `<Relationship Type=".../hyperlink" Id="rIdN" Target="url"/>` entries of a
/// `.rels` part, as `rId → Target`.
fn hyperlink_relationships(rels_xml: &str) -> HashMap<String, String> {
    const OPEN: &str = "<Relationship";
    let mut out = HashMap::new();
    let mut pos = 0;
    while let Some(offset) = rels_xml[pos..].find(OPEN) {
        let start = pos + offset;
        let after = start + OPEN.len();
        pos = after;
        if !rels_xml[after..].starts_with(|c: char| c.is_whitespace()) {
            continue;
        }
        let Some(end) = rels_xml[start..].find('>').map(|i| start + i + 1) else {
            break;
        };
        let element = &rels_xml[start..end];
        let (Some(id), Some(rel_type), Some(target)) = (
            rels_attribute(element, "Id"),
            rels_attribute(element, "Type"),
            rels_attribute(element, "Target"),
        ) else {
            continue;
        };
        if rel_type.ends_with("/hyperlink") {
            out.insert(id, target);
        }
    }
    out
}

/// The value of one attribute of an XML element (`name="value"`, single quotes
/// accepted); the name must match whole, so `Id=` does not hit `rId=`.
fn rels_attribute(element: &str, name: &str) -> Option<String> {
    let mut rest = element;
    while let Some(position) = rest.find(name) {
        let after = &rest[position + name.len()..];
        let whole_name = position == 0
            || !rest[..position].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == ':');
        if whole_name {
            if let Some(value) = after.trim_start().strip_prefix('=') {
                let value = value.trim_start();
                let quote = value.chars().next()?;
                if quote == '"' || quote == '\'' {
                    let inner = &value[1..];
                    if let Some(end) = inner.find(quote) {
                        return Some(inner[..end].to_string());
                    }
                }
            }
        }
        rest = after;
    }
    None
}

fn render_document_children_markdown(
    children: &[docx_rs::DocumentChild],
    out: &mut String,
    ctx: &mut DocxMarkdownCtx,
) {
    for child in children {
        match child {
            docx_rs::DocumentChild::Paragraph(para) => {
                render_paragraph_markdown(para, out, ctx);
            }
            docx_rs::DocumentChild::Table(table) => {
                render_table_markdown(table, out, ctx);
            }
            docx_rs::DocumentChild::Section(_section) => {
                out.push_str("\n---\n\n");
            }
            docx_rs::DocumentChild::StructuredDataTag(_sdt) => {}
            docx_rs::DocumentChild::BookmarkStart(_)
            | docx_rs::DocumentChild::BookmarkEnd(_)
            | docx_rs::DocumentChild::CommentStart(_)
            | docx_rs::DocumentChild::CommentEnd(_)
            | docx_rs::DocumentChild::TableOfContents(_) => {}
        }
    }
}

fn render_paragraph_markdown(
    para: &docx_rs::Paragraph,
    out: &mut String,
    ctx: &mut DocxMarkdownCtx,
) {
    let style_id = para
        .property
        .style
        .as_ref()
        .map(|s| s.val.clone())
        .unwrap_or_default();

    let heading_level = ctx.heading_map.get(&style_id).copied();
    let is_numbered = para.property.numbering_property.is_some();

    // Check for horizontal rule: paragraph with borders set, no significant text
    let has_borders = para.property.borders.is_some();
    let raw_text = paragraph_raw_text(para);
    let text_is_empty_or_whitespace = raw_text.trim().is_empty() || raw_text.trim() == "\u{00A0}";

    if has_borders && text_is_empty_or_whitespace {
        out.push_str("---\n\n");
        return;
    }

    // Check for blockquote: paragraph has left indent
    let indent_left = para.property.indent.as_ref().and_then(|i| i.start);
    let is_blockquote =
        indent_left.unwrap_or(0) >= 720 && heading_level.is_none() && !is_numbered && !has_borders;

    let nest_level = if is_blockquote {
        let left = indent_left.unwrap_or(0);
        if left >= 1440 {
            2
        } else {
            1
        }
    } else {
        0
    };

    if let Some(level) = heading_level {
        let text = paragraph_raw_text(para);
        if text.trim().is_empty() {
            return;
        }
        let level_actual = level.min(6);
        let hashes = "#".repeat(level_actual);
        let formatted = paragraph_formatted_text(para, ctx);
        out.push_str(&format!("{} {}\n\n", hashes, formatted.trim()));
    } else if is_numbered {
        let formatted = paragraph_formatted_text(para, ctx);
        if formatted.trim().is_empty() {
            return;
        }
        // Get the numbering level from the numbering property for indentation
        let numbering = para.property.numbering_property.as_ref();
        let num_level = numbering
            .and_then(|np| np.level.as_ref().map(|l| l.val))
            .unwrap_or(0);
        let num_id = numbering.and_then(|np| np.id.as_ref().map(|i| i.id));
        // D08: the marker follows the level's `w:numFmt` — bullets stay
        // unordered, ordered levels count up per list definition.
        let marker = match num_id {
            Some(num_id) => ctx.list_marker(num_id, num_level),
            None => "1. ".to_string(),
        };
        let indent_spaces = "    ".repeat(num_level.min(3));
        out.push_str(&format!("{}{}{}\n", indent_spaces, marker, formatted.trim()));
    } else {
        let formatted = paragraph_formatted_text(para, ctx);
        if formatted.trim().is_empty() {
            out.push('\n');
            return;
        }
        let prefix = if is_blockquote {
            "> ".repeat(nest_level)
        } else {
            String::new()
        };
        out.push_str(&prefix);
        out.push_str(&formatted);
        out.push_str("\n\n");
    }
}

fn paragraph_raw_text(para: &docx_rs::Paragraph) -> String {
    let mut text = String::new();
    for child in &para.children {
        match child {
            docx_rs::ParagraphChild::Run(run) => {
                for rc in &run.children {
                    if let docx_rs::RunChild::Text(t) = rc {
                        text.push_str(&t.text);
                    }
                }
            }
            docx_rs::ParagraphChild::Insert(ins) => {
                for ic in &ins.children {
                    if let docx_rs::InsertChild::Run(run) = ic {
                        for rc in &run.children {
                            if let docx_rs::RunChild::Text(t) = rc {
                                text.push_str(&t.text);
                            }
                        }
                    }
                }
            }
            docx_rs::ParagraphChild::Hyperlink(hl) => {
                for hc in &hl.children {
                    if let docx_rs::ParagraphChild::Run(run) = hc {
                        for rc in &run.children {
                            if let docx_rs::RunChild::Text(t) = rc {
                                text.push_str(&t.text);
                            }
                        }
                    }
                }
            }
            docx_rs::ParagraphChild::Delete(_) => {
                // Skip deleted revision marks
            }
            _ => {}
        }
    }
    text
}

fn paragraph_formatted_text(para: &docx_rs::Paragraph, ctx: &DocxMarkdownCtx) -> String {
    let mut result = String::new();
    for child in &para.children {
        match child {
            docx_rs::ParagraphChild::Run(run) => {
                result.push_str(&run_formatted_text(run, ctx));
            }
            docx_rs::ParagraphChild::Insert(ins) => {
                for ic in &ins.children {
                    if let docx_rs::InsertChild::Run(run) = ic {
                        result.push_str(&run_formatted_text(run, ctx));
                    }
                }
            }
            docx_rs::ParagraphChild::Hyperlink(hl) => {
                let mut link_text = String::new();
                // D09: the reader fills `rid`; `path` stays empty (writer-only
                // field), so the URL comes from the package rels.
                let url = match &hl.link {
                    docx_rs::HyperlinkData::External { rid, path } => {
                        if !path.is_empty() {
                            path.clone()
                        } else {
                            ctx.hyperlinks.get(rid).cloned().unwrap_or_default()
                        }
                    }
                    docx_rs::HyperlinkData::Anchor { anchor } => format!("#{anchor}"),
                };
                for hc in &hl.children {
                    if let docx_rs::ParagraphChild::Run(run) = hc {
                        link_text.push_str(&run_formatted_text(run, ctx));
                    }
                }
                if !url.is_empty() {
                    result.push_str(&format!("[{}]({})", link_text, url));
                } else {
                    result.push_str(&link_text);
                }
            }
            docx_rs::ParagraphChild::Delete(_) => {
                // Skip deleted revision marks
            }
            _ => {}
        }
    }
    result
}

fn run_formatted_text(run: &docx_rs::Run, ctx: &DocxMarkdownCtx) -> String {
    let mut text = String::new();
    for child in &run.children {
        match child {
            docx_rs::RunChild::Text(t) => text.push_str(&t.text),
            docx_rs::RunChild::Drawing(d) => {
                if let Some(ref data) = d.data {
                    match data {
                        docx_rs::DrawingData::Pic(pic) => {
                            if let Some(img_idx) = ctx.image_map.get(&pic.id) {
                                text.push_str(&format!("{{{{IMAGE:{}}}}}", img_idx));
                            }
                        }
                        docx_rs::DrawingData::TextBox(_) => {
                            text.push_str("{{IMAGE:textbox}}");
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if text.is_empty() {
        return text;
    }

    let rp = &run.run_property;

    let is_bold = rp.bold.is_some();
    let is_italic = rp.italic.is_some();
    let is_strike = rp.strike.is_some() || rp.dstrike.is_some();

    if is_strike {
        text = format!("~~{}~~", text);
    }
    if is_bold && is_italic {
        text = format!("***{}***", text);
    } else if is_bold {
        text = format!("**{}**", text);
    } else if is_italic {
        text = format!("*{}*", text);
    }
    text
}

fn render_table_markdown(
    table: &docx_rs::Table,
    out: &mut String,
    ctx: &DocxMarkdownCtx,
) {
    let mut rows: Vec<Vec<String>> = Vec::new();
    for row_child in &table.rows {
        let docx_rs::TableChild::TableRow(row) = row_child;
        let mut cells = Vec::new();
        for cell_child in &row.cells {
            let docx_rs::TableRowChild::TableCell(cell) = cell_child;
            let mut cell_text = String::new();
            for content in &cell.children {
                if let docx_rs::TableCellContent::Paragraph(p) = content {
                    cell_text.push_str(&paragraph_formatted_text(p, ctx));
                    cell_text.push(' ');
                }
            }
            cells.push(cell_text.trim().to_string());
        }
        if !cells.iter().all(|c| c.is_empty()) {
            rows.push(cells);
        }
    }

    if rows.is_empty() {
        return;
    }

    let col_count = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    if col_count == 0 {
        return;
    }

    for (ri, row) in rows.iter().enumerate() {
        out.push('|');
        for ci in 0..col_count {
            out.push(' ');
            out.push_str(row.get(ci).map(|s| s.as_str()).unwrap_or(""));
            out.push_str(" |");
        }
        out.push('\n');

        if ri == 0 {
            out.push('|');
            for _ in 0..col_count {
                out.push_str(" --- |");
            }
            out.push('\n');
        }
    }
    out.push('\n');
}

pub fn extract_docx_text(data: &[u8]) -> Result<String, String> {
    extract_docx_markdown(data)
}

pub fn extract_docx_images(
    data: &[u8],
    temp_dir: &std::path::Path,
) -> Result<(Vec<ImageMeta>, usize), String> {
    use docx_rs::*;

    let docx = read_docx(data).map_err(|e| format!("DOCX read error: {}", e))?;
    let mut images = Vec::new();

    let total_images = docx.images.len();
    for (idx, (_id, _path, image_data, _png_data)) in docx.images.iter().enumerate() {
        let bytes = &image_data.0;
        if bytes.is_empty() {
            tracing::warn!("Skipping DOCX image #{} with empty data", idx);
            continue;
        }
        let (mime, ext) = match detect_mime_from_bytes(bytes) {
            Some("image/jpeg") => ("image/jpeg", "jpg"),
            Some("image/png") => ("image/png", "png"),
            Some("image/gif") => ("image/gif", "gif"),
            Some("image/bmp") => ("image/bmp", "bmp"),
            Some("image/webp") => ("image/webp", "webp"),
            Some("image/tiff") => ("image/tiff", "tiff"),
            Some(other) => {
                tracing::warn!(
                    "Skipping DOCX image #{} with unsupported MIME type: {}",
                    idx,
                    other
                );
                continue;
            }
            None => {
                tracing::warn!("Skipping DOCX image #{} with unknown format", idx);
                continue;
            }
        };

        let hash_bytes = {
            use sha2::{Digest, Sha256};
            let mut h = Sha256::new();
            h.update(bytes);
            h.finalize()
        };
        let hash_str = format!("{:x}", hash_bytes);
        let filename = format!("docx_img_{:04}_{}.{}", idx, &hash_str[..8], ext);
        let filepath = temp_dir.join(&filename);

        std::fs::write(&filepath, bytes)
            .map_err(|e| format!("Failed to write docx image: {}", e))?;

        let metadata = std::fs::metadata(&filepath)
            .map_err(|e| format!("Failed to read image metadata: {}", e))?;

        let dims = get_image_dimensions(&filepath);

        images.push(ImageMeta {
            index: idx,
            path: filepath.to_string_lossy().to_string(),
            filename,
            mime_type: mime.to_string(),
            width: dims.map(|d| d.0).unwrap_or(0),
            height: dims.map(|d| d.1).unwrap_or(0),
            size_bytes: metadata.len(),
            description: Some(format!("Image {}", idx + 1)),
        });
    }

    Ok((images, total_images))
}

pub fn extract_docx_with_images(
    data: &[u8],
    temp_dir: &std::path::Path,
) -> Result<(String, Vec<ImageMeta>), String> {
    let markdown = extract_docx_markdown(data)?;
    let (images, _) = extract_docx_images(data, temp_dir)?;

    Ok((markdown, images))
}

// ============================================================================
// read_mode=outline (fix2-office batch 7: F-D10 / F-P9)
// ============================================================================

/// Per-list entry cap of `read_mode=outline` (R-20). Sections beyond the cap
/// are truncated with a hint; the reported indices stay valid.
pub const OUTLINE_MAX_ENTRIES: usize = 200;

/// Character cap of one outline text preview.
const OUTLINE_PREVIEW_CHARS: usize = 60;

/// One top-level paragraph as the DOCX outline reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineParagraph {
    /// Index among top-level paragraphs — the same enumeration
    /// `format_options.target_ref.paragraph_index` addresses.
    index: usize,
    /// Style id (`Heading2`, `Normal`, ...; `(none)` when absent).
    style: String,
    /// Heading level 1..9 when the style id says so.
    heading: Option<usize>,
    text: String,
    /// D16: the paragraph carries no text but does carry something — `image`
    /// for an embedded drawing, `page break` for `<w:br w:type="page"/>`. The
    /// outline used to report every one of them as `(empty)`.
    marker: Option<&'static str>,
}

impl OutlineParagraph {
    /// 0-based index among the document's top-level paragraphs.
    pub fn index(&self) -> usize {
        self.index
    }

    /// Style id of the paragraph (`(none)` when the paragraph carries none).
    pub fn style(&self) -> &str {
        &self.style
    }

    /// Heading level 1..9, or `None` for a body paragraph.
    pub fn heading(&self) -> Option<usize> {
        self.heading
    }

    /// Full paragraph text (newlines preserved; tables inside the paragraph are
    /// not rendered).
    pub fn text(&self) -> &str {
        &self.text
    }

    /// `true` when the paragraph is a heading (a style level was detected).
    pub fn is_heading(&self) -> bool {
        self.heading.is_some()
    }
}

/// Every top-level paragraph of a DOCX in document order.
///
/// This is the one enumeration `read_mode=outline` (`[pN]`),
/// `read_mode=paragraph`/`read_mode=search` (F-O11), the `paragraph_index`
/// anchor of `insert`/`replace`/`delete` and
/// `format_options.target_ref.paragraph_index` share; paragraphs inside tables
/// are **not** counted (tables are addressed as `[tN]`).
fn collect_outline_paragraphs(docx: &docx_rs::Docx) -> Vec<OutlineParagraph> {
    use docx_rs::DocumentChild;

    let heading_map = docx.styles.create_heading_style_map();
    let mut paragraphs: Vec<OutlineParagraph> = Vec::new();
    for child in &docx.document.children {
        if let DocumentChild::Paragraph(para) = child {
            paragraphs.push(OutlineParagraph {
                index: paragraphs.len(),
                style: para
                    .property
                    .style
                    .as_ref()
                    .map(|style| style.val.clone())
                    .unwrap_or_else(|| "(none)".to_string()),
                heading: outline_heading_level(para, &heading_map),
                text: paragraph_raw_text(para),
                marker: if paragraph_has_drawing(para) {
                    Some("image")
                } else {
                    None
                },
            });
        }
    }
    paragraphs
}

/// Every top-level paragraph of a DOCX (F-O11, `read_mode=paragraph` and
/// `read_mode=search`), using the same enumeration the outline reports.
pub fn extract_docx_paragraphs(data: &[u8]) -> Result<Vec<OutlineParagraph>, String> {
    let docx = docx_rs::read_docx(data).map_err(|e| format!("DOCX read error: {}", e))?;
    Ok(collect_outline_paragraphs(&docx))
}

/// D16: top-level paragraph indexes whose `w:p` carries an explicit page break
/// (`<w:br w:type="page"/>`), in document order.
///
/// `docx-rs` keeps `Break`'s type private, so the parsed model cannot tell a
/// page break from a line break; the package part is scanned with the same
/// enumeration the outline uses (top-level `w:p` only — table paragraphs are
/// excluded through the `w:tbl` depth).
pub fn page_break_paragraph_indexes(data: &[u8]) -> Vec<usize> {
    let mut archive = match zip::ZipArchive::new(std::io::Cursor::new(data)) {
        Ok(archive) => archive,
        Err(_) => return Vec::new(),
    };
    let mut xml = String::new();
    if let Ok(mut entry) = archive.by_name("word/document.xml") {
        if std::io::Read::read_to_string(&mut entry, &mut xml).is_err() {
            return Vec::new();
        }
    }
    let mut result = Vec::new();
    let mut table_depth = 0usize;
    let mut paragraph_index: Option<usize> = None;
    let mut paragraphs_seen = 0usize;
    let mut has_page_break = false;
    let mut rest = xml.as_str();
    while let Some(start) = rest.find('<') {
        let Some(end) = rest[start..].find('>') else { break };
        let tag = &rest[start..start + end + 1];
        rest = &rest[start + end + 1..];
        let closing = tag.starts_with("</");
        let self_closing = tag.ends_with("/>");
        let name: &str = {
            let inner = tag.trim_start_matches('<').trim_start_matches('/');
            let cut = inner
                .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
                .unwrap_or(inner.len());
            &inner[..cut]
        };
        match name {
            "w:tbl" => {
                if closing {
                    table_depth = table_depth.saturating_sub(1);
                } else if !self_closing {
                    table_depth += 1;
                }
            }
            "w:p" if table_depth == 0 => {
                if closing || self_closing {
                    if let Some(index) = paragraph_index.take() {
                        if has_page_break {
                            result.push(index);
                        }
                        has_page_break = false;
                    }
                } else {
                    paragraph_index = Some(paragraphs_seen);
                    paragraphs_seen += 1;
                }
            }
            "w:br" if paragraph_index.is_some() && tag.contains("w:type=\"page\"") => {
                has_page_break = true;
            }
            _ => {}
        }
    }
    result
}

/// True when the paragraph carries an embedded drawing (`w:drawing`).
fn paragraph_has_drawing(para: &docx_rs::Paragraph) -> bool {
    fn run_has_drawing(run: &docx_rs::Run) -> bool {
        run.children
            .iter()
            .any(|child| matches!(child, docx_rs::RunChild::Drawing(_)))
    }
    para.children.iter().any(|child| match child {
        docx_rs::ParagraphChild::Run(run) => run_has_drawing(run),
        docx_rs::ParagraphChild::Insert(ins) => ins
            .children
            .iter()
            .any(|c| matches!(c, docx_rs::InsertChild::Run(run) if run_has_drawing(run))),
        docx_rs::ParagraphChild::Hyperlink(link) => link.children.iter().any(|c| match c {
            docx_rs::ParagraphChild::Run(run) => run_has_drawing(run),
            _ => false,
        }),
        _ => false,
    })
}

/// Preview of a paragraph that may have no text but a non-text content marker
/// (D16): `(image)` / `(page break)` instead of an unqualified `(empty)`.
fn outline_preview_with_marker(text: &str, marker: Option<&'static str>) -> String {
    match marker {
        Some(marker) => format!("({marker})"),
        None => outline_preview(text),
    }
}

/// Blanks-collapsed, length-capped preview of one outline entry text.
pub(crate) fn outline_preview(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return "(empty)".to_string();
    }
    if flat.chars().count() > OUTLINE_PREVIEW_CHARS {
        let truncated: String = flat.chars().take(OUTLINE_PREVIEW_CHARS).collect();
        return format!("{truncated}…");
    }
    flat
}

/// Heading level of a paragraph for the outline.
///
/// The style definition lookup runs first (`create_heading_style_map`), then
/// the style id is matched directly against `Heading1`..`Heading9` — the same
/// rule as the edit face's `heading_level`, so documents whose styles are not
/// registered (pre-P0-A products, foreign files) still outline correctly.
fn outline_heading_level(
    paragraph: &docx_rs::Paragraph,
    heading_map: &HashMap<String, usize>,
) -> Option<usize> {
    let style_id = paragraph.property.style.as_ref()?.val.as_str();
    if let Some(level) = heading_map.get(style_id) {
        return Some((*level).clamp(1, 9));
    }
    let level: usize = style_id.strip_prefix("Heading")?.trim().parse().ok()?;
    (1..=9).contains(&level).then_some(level)
}

/// `true` when `word/document.xml` carries a TOC field instruction
/// (`<w:instrText>TOC …</w:instrText>`).
fn contains_toc_instruction(xml: &str) -> bool {
    let mut rest = xml;
    while let Some(pos) = rest.find("instrText") {
        rest = &rest[pos + "instrText".len()..];
        let Some(open_end) = rest.find('>') else {
            return false;
        };
        let after_open = &rest[open_end + 1..];
        let Some(close_start) = after_open.find('<') else {
            return false;
        };
        let instruction = after_open[..close_start].trim();
        if instruction.to_ascii_uppercase().starts_with("TOC") {
            return true;
        }
        rest = &after_open[close_start..];
    }
    false
}

/// TOC presence for the outline header: a `w:instrText` TOC field in the raw
/// document XML, a `TOC1..TOC9`-styled paragraph, or a parsed TOC element.
fn docx_has_toc(data: &[u8], styled_or_element: bool) -> bool {
    if styled_or_element {
        return true;
    }
    let Ok(mut archive) = zip::ZipArchive::new(Cursor::new(data)) else {
        return false;
    };
    let Ok(mut file) = archive.by_name("word/document.xml") else {
        return false;
    };
    let mut xml = String::new();
    if file.read_to_string(&mut xml).is_err() {
        return false;
    }
    contains_toc_instruction(&xml)
}

/// Rows, column count and first-row preview of one DOCX table.
fn outline_table_info(table: &docx_rs::Table) -> (usize, usize, String) {
    let mut rows = 0usize;
    let mut cols = 0usize;
    let mut header: Vec<String> = Vec::new();
    for row_child in &table.rows {
        let docx_rs::TableChild::TableRow(row) = row_child;
        rows += 1;
        let mut cells = Vec::new();
        for cell_child in &row.cells {
            let docx_rs::TableRowChild::TableCell(cell) = cell_child;
            let mut text = String::new();
            for content in &cell.children {
                if let docx_rs::TableCellContent::Paragraph(paragraph) = content {
                    let value = paragraph_raw_text(paragraph);
                    if !value.trim().is_empty() {
                        if !text.is_empty() {
                            text.push(' ');
                        }
                        text.push_str(value.trim());
                    }
                }
            }
            cells.push(text);
        }
        cols = cols.max(cells.len());
        if rows == 1 {
            header = cells;
        }
    }
    (rows, cols, header.join(" | "))
}

/// Structure listing of a DOCX (`read_mode=outline`, F-D10): heading tree with
/// paragraph indices and style ids, the paragraph index list, the table list
/// (row/column counts + first row), the image count, the paragraph total and
/// whether the document carries a TOC field.
///
/// Paragraph/table indices follow the edit face's enumeration (top-level
/// `DocumentChild::{Paragraph,Table}` in document order), so
/// `format_options.target_ref.paragraph_index`, `table_index`/`row_index`/
/// `col_index` and `set_cell` accept them directly. Lists are capped at
/// [`OUTLINE_MAX_ENTRIES`] entries with a truncation hint (R-20).
pub fn extract_docx_outline(data: &[u8]) -> Result<String, String> {
    use docx_rs::*;

    let docx = read_docx(data).map_err(|e| format!("DOCX read error: {}", e))?;
    let mut paragraphs = collect_outline_paragraphs(&docx);
    // D16: mark the paragraphs that carry a page break but no text.
    let page_breaks = page_break_paragraph_indexes(data);
    for para in &mut paragraphs {
        if para.marker.is_none() && page_breaks.contains(&para.index) {
            para.marker = Some("page break");
        }
    }

    let mut tables: Vec<(usize, usize, usize, String)> = Vec::new();
    let mut toc_element = false;
    for child in &docx.document.children {
        match child {
            DocumentChild::Paragraph(para) => {
                let style_id = para.property.style.as_ref().map(|style| style.val.as_str());
                if style_id.is_some_and(|id| {
                    id.to_ascii_uppercase().starts_with("TOC")
                        || id.eq_ignore_ascii_case("TableofContents")
                }) {
                    toc_element = true;
                }
            }
            DocumentChild::Table(table) => {
                let (rows, cols, header) = outline_table_info(table);
                tables.push((tables.len(), rows, cols, header));
            }
            DocumentChild::TableOfContents(_) => toc_element = true,
            _ => {}
        }
    }

    let mut out = String::new();
    out.push_str("## DOCX Outline\n");
    out.push_str(&format!(
        "Paragraphs: {} | Tables: {} | Images: {} | TOC field: {}\n",
        paragraphs.len(),
        tables.len(),
        docx.images.len(),
        if docx_has_toc(data, toc_element) {
            "yes"
        } else {
            "no"
        }
    ));

    out.push_str("\n### Headings\n");
    let headings: Vec<&OutlineParagraph> = paragraphs
        .iter()
        .filter(|para| para.heading.is_some())
        .collect();
    if headings.is_empty() {
        out.push_str("(none)\n");
    }
    for para in headings.iter().take(OUTLINE_MAX_ENTRIES) {
        let level = para.heading.unwrap_or(1);
        out.push_str(&format!(
            "- [p{}] {} \"{}\" ({})\n",
            para.index,
            "#".repeat(level),
            outline_preview(&para.text),
            para.style
        ));
    }
    if headings.len() > OUTLINE_MAX_ENTRIES {
        out.push_str(&format!(
            "- ... {} more heading(s) omitted (paragraph indices continue past p{}).\n",
            headings.len() - OUTLINE_MAX_ENTRIES,
            paragraphs.len().saturating_sub(1)
        ));
    }

    out.push_str("\n### Paragraphs (index | style | text)\n");
    for para in paragraphs.iter().take(OUTLINE_MAX_ENTRIES) {
        out.push_str(&format!(
            "- [p{}] {} - \"{}\"\n",
            para.index,
            para.style,
            outline_preview_with_marker(&para.text, para.marker)
        ));
    }
    if paragraphs.len() > OUTLINE_MAX_ENTRIES {
        out.push_str(&format!(
            "- ... {} more paragraph(s) omitted.\n",
            paragraphs.len() - OUTLINE_MAX_ENTRIES
        ));
    }

    out.push_str("\n### Tables\n");
    if tables.is_empty() {
        out.push_str("(none)\n");
    }
    for (index, rows, cols, header) in &tables {
        out.push_str(&format!(
            "- [t{}] {}x{} - first row: \"{}\"\n",
            index,
            rows,
            cols,
            outline_preview(header)
        ));
    }

    Ok(out)
}

// ============================================================================
// read_mode=comments (round 6 r6-office4e: F-O5)
// ============================================================================

/// One comment entry of `read_mode=comments` (F-O5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocxCommentEntry {
    pub id: usize,
    pub author: String,
    pub date: String,
    /// Index among top-level paragraphs (the outline `[pN]` enumeration);
    /// `None` when the anchor is not a top-level paragraph (table-cell
    /// anchors and orphaned ranges degrade to `null`).
    pub paragraph_index: Option<usize>,
    /// Summary of the text the comment range covers.
    pub anchored_text: String,
    /// Comment body text (paragraphs; tables inside a comment body are not
    /// rendered — upstream docx-rs TODO).
    pub text: String,
}

/// Result of `read_mode=comments` (F-O5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocxCommentsView {
    pub comments: Vec<DocxCommentEntry>,
    /// Number of comments whose anchor is not a top-level paragraph
    /// (`paragraph_index: null`, reported in the meta note).
    pub unanchored: usize,
}

/// Character cap of one `anchored_text` summary (mirrors the 512-char cap of
/// the PDF info custom values).
const COMMENT_ANCHOR_MAX_CHARS: usize = 512;

/// Comment-range anchor scan state: `id → (top-level paragraph index, covered
/// text)` plus the stack of currently open ranges.
///
/// Both OOXML spellings share this one state: a `w:commentRangeStart` inside a
/// `w:p` (the common Word output) and one directly under `w:body` (the
/// spelling docx-rs's `Docx::add_comment_start` emits). A range left open
/// across paragraphs keeps collecting text (multi-paragraph comments); a
/// range whose end lies in another container keeps the text collected up to
/// the container boundary.
#[derive(Default)]
struct CommentAnchorScan {
    anchors: HashMap<usize, (Option<usize>, String)>,
    active: Vec<usize>,
}

impl CommentAnchorScan {
    fn open(&mut self, id: usize, paragraph_index: Option<usize>) {
        self.active.push(id);
        let entry = self
            .anchors
            .entry(id)
            .or_insert_with(|| (paragraph_index, String::new()));
        if entry.0.is_none() {
            entry.0 = paragraph_index;
        }
    }

    fn close(&mut self) {
        self.active.pop();
    }

    fn push_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        for id in &self.active {
            self.anchors.entry(*id).or_default().1.push_str(text);
        }
    }

    /// Walks one paragraph's children in order (directly plus one level inside
    /// `w:hyperlink`/`w:ins`), so range text is the text between the markers.
    fn scan_paragraph_children(
        &mut self,
        children: &[docx_rs::ParagraphChild],
        paragraph_index: usize,
    ) {
        use docx_rs::*;

        for child in children {
            match child {
                ParagraphChild::CommentStart(start) => self.open(start.id, Some(paragraph_index)),
                ParagraphChild::CommentEnd(_) => self.close(),
                ParagraphChild::Run(run) => {
                    let text = run_plain_text(run);
                    self.push_text(&text);
                }
                ParagraphChild::Hyperlink(hyperlink) => {
                    self.scan_paragraph_children(&hyperlink.children, paragraph_index)
                }
                ParagraphChild::Insert(insert) => {
                    for inner in &insert.children {
                        match inner {
                            InsertChild::CommentStart(start) => {
                                self.open(start.id, Some(paragraph_index))
                            }
                            InsertChild::CommentEnd(_) => self.close(),
                            InsertChild::Run(run) => {
                                let text = run_plain_text(run);
                                self.push_text(&text);
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// Plain text of one run (mirrors the run handling of `paragraph_raw_text`).
fn run_plain_text(run: &docx_rs::Run) -> String {
    let mut text = String::new();
    for child in &run.children {
        if let docx_rs::RunChild::Text(value) = child {
            text.push_str(&value.text);
        }
    }
    text
}

/// Comment body text: the paragraphs of `CommentChild`, joined by newlines
/// (tables inside a comment body are an upstream docx-rs TODO and skipped).
fn comment_body_text(comment: &docx_rs::Comment) -> String {
    let mut paragraphs: Vec<String> = Vec::new();
    for child in &comment.children {
        if let docx_rs::CommentChild::Paragraph(paragraph) = child {
            let text = paragraph_raw_text(paragraph);
            if !text.trim().is_empty() {
                paragraphs.push(text);
            }
        }
    }
    paragraphs.join("\n")
}

/// Caps `text` at `max` characters, appending `…` when it was shortened.
fn cap_text_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut capped: String = text.chars().take(max).collect();
    capped.push('…');
    capped
}

/// Reads the comments of a DOCX (`read_mode=comments`, F-O5): every comment of
/// `word/comments.xml` joined by id with its range anchor in the document body.
///
/// The anchor paragraph index follows the outline `[pN]` enumeration (only
/// top-level `DocumentChild::Paragraph`), so it can be fed straight to
/// `format_options.target_ref.paragraph_index`; anchors that are not a
/// top-level paragraph report `paragraph_index: null`.
pub fn extract_docx_comments(data: &[u8]) -> Result<DocxCommentsView, String> {
    use docx_rs::*;

    let docx = read_docx(data).map_err(|e| format!("DOCX read error: {}", e))?;
    if docx.comments.inner().is_empty() {
        return Ok(DocxCommentsView {
            comments: Vec::new(),
            unanchored: 0,
        });
    }

    let total_paragraphs = docx
        .document
        .children
        .iter()
        .filter(|child| matches!(child, DocumentChild::Paragraph(_)))
        .count();
    let mut scan = CommentAnchorScan::default();
    let mut paragraph_index = 0usize;
    for child in &docx.document.children {
        match child {
            DocumentChild::Paragraph(paragraph) => {
                scan.scan_paragraph_children(&paragraph.children, paragraph_index);
                paragraph_index += 1;
            }
            // A body-level range starts before the next top-level paragraph.
            DocumentChild::CommentStart(start) => {
                let anchor = (paragraph_index < total_paragraphs).then_some(paragraph_index);
                scan.open(start.id, anchor);
            }
            DocumentChild::CommentEnd(_) => scan.close(),
            _ => {}
        }
    }

    let mut comments = Vec::with_capacity(docx.comments.inner().len());
    let mut unanchored = 0usize;
    for comment in docx.comments.inner() {
        let (paragraph_index, anchored_text) = scan
            .anchors
            .remove(&comment.id)
            .unwrap_or((None, String::new()));
        if paragraph_index.is_none() {
            unanchored += 1;
        }
        comments.push(DocxCommentEntry {
            id: comment.id,
            author: comment.author.clone(),
            date: comment.date.clone(),
            paragraph_index,
            anchored_text: cap_text_chars(&anchored_text, COMMENT_ANCHOR_MAX_CHARS),
            text: comment_body_text(comment),
        });
    }
    Ok(DocxCommentsView {
        comments,
        unanchored,
    })
}

// ============================================================================
// read_mode=info (round 6 r6-office4e: F-O6)
// ============================================================================

/// Core/extended document properties of an OOXML package (`read_mode=info`,
/// F-O6): the `docProps/core.xml` fields plus `category` from
/// `docProps/app.xml` (the same part/field mapping `set_properties` writes).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OfficePropertiesView {
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    pub comments: Option<String>,
    pub category: Option<String>,
    pub created: Option<String>,
    pub modified: Option<String>,
}

/// Reads the document properties of an OOXML package (docx/pptx/xlsx). A
/// missing part or field stays `None`; a blob that is not a readable ZIP
/// package is an error.
pub fn extract_office_properties(data: &[u8]) -> Result<OfficePropertiesView, String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(data))
        .map_err(|e| format!("Office package read error: {}", e))?;
    let mut view = OfficePropertiesView::default();

    if let Some(xml) = read_props_part(&mut archive, "docProps/core.xml")? {
        let root = XmlParser::parse_str(&xml)
            .map_err(|e| format!("docProps/core.xml parse error: {}", e))?;
        view.title = element_text(&root, "title");
        view.author = element_text(&root, "creator");
        view.subject = element_text(&root, "subject");
        view.keywords = element_text(&root, "keywords");
        view.comments = element_text(&root, "description");
        view.created = element_text(&root, "created");
        view.modified = element_text(&root, "modified");
    }
    if let Some(xml) = read_props_part(&mut archive, "docProps/app.xml")? {
        let root = XmlParser::parse_str(&xml)
            .map_err(|e| format!("docProps/app.xml parse error: {}", e))?;
        view.category = element_text(&root, "Category");
    }
    Ok(view)
}

/// One `docProps` part as UTF-8 text (`Ok(None)` when the part is absent).
fn read_props_part<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    part: &str,
) -> Result<Option<String>, String> {
    let mut file = match archive.by_name(part) {
        Ok(file) => file,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(format!("Office package part '{}' read error: {}", part, e)),
    };
    let mut text = String::new();
    file.read_to_string(&mut text)
        .map_err(|e| format!("Office package part '{}' decode error: {}", part, e))?;
    Ok(Some(text))
}

/// Text of the first direct child with local name `local` (namespace prefixes
/// are ignored); blank values become `None`.
fn element_text(root: &XmlElement, local: &str) -> Option<String> {
    let value = root.find(local)?.text_content();
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// 只遍历 shapes 一次：ppt-rs 0.2.25 的 `all_text()` 会把 title/body_text
/// 与 shapes 重复计入（上游 slide.rs:152-165），此处绕过以保证每段恰一次。
///
/// 返回值按 `ParsedSlide.shapes` 的顺序给出**每个形状**的文本（空文本也在
/// 其中，下标即形状序号）；调用方自行过滤空串。批 7 的 `read_mode=outline`
/// 以「第 k 个 `p:sp` 形状 ↔ 本向量下标 k」与 `p:spTree` 形状索引对齐
/// （§8.2：扩展本助手签名而非新增平行函数）。
pub(crate) fn slide_texts(slide: &ParsedSlide) -> Vec<String> {
    slide.shapes.iter().map(|shape| shape.text()).collect()
}

pub fn extract_pptx_text(data: &[u8]) -> Result<String, String> {
    use std::io::Write;

    let mut tmp_file = tempfile::Builder::new()
        .prefix("mcp_pptx_")
        .suffix(".pptx")
        .tempfile()
        .map_err(|e| format!("Failed to create temp file: {}", e))?;
    tmp_file
        .write_all(data)
        .map_err(|e| format!("Failed to write temp PPTX file: {}", e))?;

    let result = (|| -> Result<String, String> {
        use ppt_rs::oxml::presentation::PresentationReader;

        let path_str = tmp_file.path().to_string_lossy().to_string();
        let reader =
            PresentationReader::open(&path_str).map_err(|e| format!("PPTX open error: {}", e))?;

        let mut text = String::new();

        let slides = reader
            .get_all_slides()
            .map_err(|e| format!("PPTX slide read error: {}", e))?;

        for (i, slide) in slides.iter().enumerate() {
            text.push_str(&format!("## Slide {}\n\n", i + 1));

            let all_texts = slide_texts(slide);
            for t in &all_texts {
                let trimmed = t.trim();
                if !trimmed.is_empty() {
                    text.push_str(trimmed);
                    text.push('\n');
                }
            }

            if !slide.tables.is_empty() {
                for table in &slide.tables {
                    text.push('\n');
                    let rows = &table.rows;
                    if rows.is_empty() {
                        continue;
                    }
                    for (ri, row) in rows.iter().enumerate() {
                        text.push('|');
                        for cell in row {
                            text.push(' ');
                            text.push_str(&cell.text);
                            text.push_str(" |");
                        }
                        text.push('\n');
                        if ri == 0 {
                            text.push('|');
                            for _ in 0..row.len() {
                                text.push_str(" --- |");
                            }
                            text.push('\n');
                        }
                    }
                    text.push('\n');
                }
            }

            text.push('\n');
        }

        drop(reader); // Ensure file handle is released before temp cleanup
        Ok(text.trim().to_string())
    })();

    if let Err(e) = tmp_file.close() {
        tracing::warn!("Failed to clean up temp PPTX file: {}", e);
    }
    result
}

/// Renders a workbook as markdown tables, one section per sheet (the XLSX
/// `read_mode=text` face).
///
/// D1: a cell's `|` is escaped and its newlines become `<br>` (see
/// [`cell_to_markdown`]), and every table carries the GFM delimiter row — an
/// unescaped `|` gave the reader more columns than the sheet has, a newline
/// split the row, and the missing delimiter row meant strict readers did not
/// see a table at all.
pub fn extract_xlsx_text(data: &[u8], sheet_name: Option<&str>) -> Result<String, String> {
    use calamine::{open_workbook_auto_from_rs, Reader};
    use std::fmt::Write;

    let cursor = Cursor::new(data);
    let mut wb =
        open_workbook_auto_from_rs(cursor).map_err(|e| format!("XLSX/XLS parse error: {}", e))?;

    let sheet_names = wb.sheet_names();
    let mut text = String::new();

    let sheets_to_read: Vec<String> = if let Some(name) = sheet_name {
        if sheet_names.contains(&name.to_string()) {
            vec![name.to_string()]
        } else {
            return Err(format!(
                "Sheet '{}' not found. Available sheets: {}",
                name,
                sheet_names.join(", ")
            ));
        }
    } else {
        sheet_names
    };

    for name in sheets_to_read {
        let range = wb
            .worksheet_range(&name)
            .map_err(|e| format!("Sheet '{}' read error: {}", name, e))?;

        text.push_str(&format!("## {}\n\n", name));

        let rows_data = range.rows();
        // D1: the delimiter row GFM requires right after the header. Without it
        // the block is not a table for a strict reader, and the row count the
        // reader sees disagreed with the sheet.
        let mut header_written = false;
        for row in rows_data {
            let cells: Vec<String> = row.iter().map(cell_to_markdown).collect();

            if cells.iter().any(|c| !c.is_empty()) {
                writeln!(text, "| {} |", cells.join(" | ")).ok();
                if !header_written {
                    let delimiter = vec!["---"; cells.len()].join(" | ");
                    writeln!(text, "| {delimiter} |").ok();
                    header_written = true;
                }
            }
        }
        text.push('\n');
    }

    Ok(text.trim().to_string())
}

/// One markdown table cell of the XLSX text rendering: the cell's value with
/// the escaping a GFM table needs (D1) — `|` becomes `\|` and a newline inside
/// the cell becomes `<br>`, so neither breaks the row.
fn cell_to_markdown(cell: &calamine::Data) -> String {
    use calamine::Data;

    let value = match cell {
        Data::Empty => String::new(),
        Data::String(s) => s.clone(),
        Data::Float(f) => f.to_string(),
        Data::Int(i) => i.to_string(),
        Data::Bool(b) => b.to_string(),
        Data::Error(e) => e.to_string(),
        Data::DateTime(dt) => dt.to_string(),
        Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
    };
    if !value.contains(['|', '\n', '\r']) {
        return value;
    }
    let mut escaped = String::with_capacity(value.len() + 4);
    for ch in value.chars() {
        match ch {
            '|' => escaped.push_str("\\|"),
            '\n' => escaped.push_str("<br>"),
            '\r' => {}
            _ => escaped.push(ch),
        }
    }
    escaped
}

// ============================================================================
// PDF loading, document info and encrypted-PDF support (round 6, r6-pdf-a)
// ============================================================================

/// Failure of [`load_pdf`].
///
/// The encryption variants correspond to the fixed error texts of the PDF
/// feature plan (§2.5); the encryption texts pass through verbatim while parse
/// failures keep their historical `tool_err!` wrapping at the call sites.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PdfLoadError {
    /// The document is encrypted and needs a user password that was not given.
    PasswordRequired,
    /// A password was supplied but does not open the document.
    IncorrectPassword,
    /// `/Filter` names a non-standard security handler (public-key/certificate
    /// security is not supported).
    UnsupportedSecurityHandler,
    /// `/V` is outside the supported set {1,2,4,5}.
    UnsupportedVersion(i64),
    /// The trailer carries `/Encrypt` but it is not a usable dictionary.
    MalformedEncryptionDictionary,
    /// Any other failure (parse errors, broken xref, ...).
    Other(String),
}

impl PdfLoadError {
    /// Final user-facing text (the encryption texts are fixed by plan §2.5).
    pub fn message(&self) -> String {
        match self {
            Self::PasswordRequired => {
                "PDF is encrypted and requires a password; pass password=\"…\".".to_string()
            }
            Self::IncorrectPassword => "Incorrect password for encrypted PDF.".to_string(),
            Self::UnsupportedSecurityHandler => {
                "Unsupported encryption: the PDF uses a non-standard security handler \
                 (public-key/certificate security is not supported)."
                    .to_string()
            }
            Self::UnsupportedVersion(version) => {
                format!("Unsupported encryption version (V={}).", version)
            }
            Self::MalformedEncryptionDictionary => {
                "PDF has a malformed encryption dictionary.".to_string()
            }
            Self::Other(message) => message.clone(),
        }
    }

    /// `true` for the encryption-specific variants (their text is final).
    pub fn is_encryption(&self) -> bool {
        !matches!(self, Self::Other(_))
    }
}

/// Map a lopdf load error onto [`PdfLoadError`].
fn map_pdf_load_error(error: lopdf::Error) -> PdfLoadError {
    match error {
        lopdf::Error::InvalidPassword => PdfLoadError::IncorrectPassword,
        lopdf::Error::UnsupportedSecurityHandler(_) => PdfLoadError::UnsupportedSecurityHandler,
        other => PdfLoadError::Other(other.to_string()),
    }
}

/// Load a PDF, decrypting it when a password is needed (plan §2.5).
///
/// The load is two-stage (§2.5/Δ3): a reconnaissance load without a password
/// runs first so the `/Filter` and `/V` pre-checks execute before any password
/// branch — a single load-with-password would map "public-key PDF + password
/// given" onto `InvalidPassword` and make the fixed non-standard-handler text
/// unreachable. Only a document that turns out to need a password is loaded a
/// second time, with `password`.
pub fn load_pdf(data: &[u8], password: Option<&str>) -> Result<lopdf::Document, PdfLoadError> {
    use lopdf::{Document, LoadOptions, Object};

    let recon = Document::load_mem(data).map_err(map_pdf_load_error)?;
    if recon.was_encrypted() {
        // The empty user password opened the document: the reconnaissance
        // load is already decrypted and is the final document.
        return Ok(recon);
    }
    if recon.trailer.get(b"Encrypt").is_err() {
        return Ok(recon);
    }
    let encrypt = recon
        .get_encrypted()
        .map_err(|_| PdfLoadError::MalformedEncryptionDictionary)?;
    if let Ok(filter) = encrypt.get(b"Filter").and_then(Object::as_name) {
        if filter != b"Standard" {
            return Err(PdfLoadError::UnsupportedSecurityHandler);
        }
    }
    if let Ok(version) = encrypt.get(b"V").and_then(Object::as_i64) {
        if !matches!(version, 1 | 2 | 4 | 5) {
            return Err(PdfLoadError::UnsupportedVersion(version));
        }
    }
    let Some(password) = password else {
        return Err(PdfLoadError::PasswordRequired);
    };
    Document::load_mem_with_options(data, LoadOptions::with_password(password))
        .map_err(map_pdf_load_error)
}

/// Extract the text of every page with the password-aware loader.
pub fn extract_pdf_text_with_stats(
    data: &[u8],
    password: Option<&str>,
) -> Result<(String, usize), PdfLoadError> {
    let doc = load_pdf(data, password).map_err(|error| match error {
        // Keep the historical "PDF parse error: ..." wording of this path.
        PdfLoadError::Other(message) => {
            PdfLoadError::Other(format!("PDF parse error: {}", message))
        }
        other => other,
    })?;
    let pages: Vec<u32> = doc.get_pages().keys().copied().collect();
    let page_count = pages.len();
    let text = doc
        .extract_text(&pages)
        .map_err(|e| PdfLoadError::Other(format!("PDF text extraction error: {}", e)))?;

    Ok((text.trim().to_string(), page_count))
}

/// Extract the text of a single page (0-based `page_index`) with the
/// password-aware loader; the second element is the total page count.
///
/// fullfix RUN-2B (P3-1): `read` used to accept `page_index` and silently
/// return every page. The index is now honoured for `read_mode=text` on a PDF
/// and an out-of-range value is reported instead of being ignored.
pub fn extract_pdf_page_text(
    data: &[u8],
    password: Option<&str>,
    page_index: usize,
) -> Result<(String, usize), PdfLoadError> {
    let doc = load_pdf(data, password).map_err(|error| match error {
        // Keep the historical "PDF parse error: ..." wording of this path.
        PdfLoadError::Other(message) => {
            PdfLoadError::Other(format!("PDF parse error: {}", message))
        }
        other => other,
    })?;
    let mut pages: Vec<u32> = doc.get_pages().keys().copied().collect();
    pages.sort();
    let page_count = pages.len();
    let Some(page_number) = pages.get(page_index).copied() else {
        return Err(PdfLoadError::Other(format!(
            "page_index {} out of range (0-{})",
            page_index,
            page_count.saturating_sub(1)
        )));
    };
    let text = doc
        .extract_text(&[page_number])
        .map_err(|e| PdfLoadError::Other(format!("PDF text extraction error: {}", e)))?;
    Ok((text.trim().to_string(), page_count))
}

fn extract_pdf_text(data: &[u8]) -> Result<String, String> {    match extract_pdf_text_with_stats(data, None) {
        Ok((text, _)) => Ok(text),
        // Plan §2.5 (P3-4): the non-Office PDF text path (Grep) has no
        // password channel; encrypted PDFs keep their legacy silent-empty
        // result instead of surfacing the new encryption errors.
        Err(error) if error.is_encryption() => Ok(String::new()),
        Err(error) => Err(error.message()),
    }
}

/// Custom Info keys are reported through `custom`; the fixed Info names are
/// mapped onto the `properties` block of `read_mode=info` (plan §2.4).
const PDF_INFO_STANDARD_KEYS: [&[u8]; 8] = [
    b"Title",
    b"Author",
    b"Subject",
    b"Keywords",
    b"Creator",
    b"Producer",
    b"CreationDate",
    b"ModDate",
];

/// Maximum number of custom Info entries reported (plan §2.4).
pub const PDF_INFO_CUSTOM_LIMIT: usize = 50;

/// Character cap of one custom Info value (plan §2.4); longer values are
/// truncated and get a `…` suffix.
pub const PDF_INFO_VALUE_MAX_CHARS: usize = 512;

/// Document information of a PDF (`read_mode=info`, plan §2.4).
#[derive(Debug, Clone, Default)]
pub struct PdfInfoView {
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    pub creator: Option<String>,
    pub producer: Option<String>,
    pub creation_date: Option<String>,
    pub modification_date: Option<String>,
    pub custom: Vec<(String, String)>,
    pub custom_skipped: usize,
    pub page_count: usize,
    pub version: String,
    pub encrypted: bool,
}

/// Resolve the trailer `/Info` entry (direct dictionary or indirect object).
pub(crate) fn pdf_info_dictionary(doc: &lopdf::Document) -> Option<&lopdf::Dictionary> {
    match doc.trailer.get(b"Info").ok()? {
        lopdf::Object::Reference(id) => doc.get_dictionary(*id).ok(),
        lopdf::Object::Dictionary(dict) => Some(dict),
        _ => None,
    }
}

/// Text form of one Info value; non-text objects yield `None`.
pub(crate) fn pdf_info_text(object: &lopdf::Object) -> Option<String> {
    match object {
        lopdf::Object::String(_, _) => lopdf::decode_text_string(object).ok(),
        _ => None,
    }
}

/// Cap one custom value at [`PDF_INFO_VALUE_MAX_CHARS`], appending `…`.
fn truncate_pdf_info_value(value: &str) -> String {
    if value.chars().count() <= PDF_INFO_VALUE_MAX_CHARS {
        return value.to_string();
    }
    let mut truncated: String = value.chars().take(PDF_INFO_VALUE_MAX_CHARS).collect();
    truncated.push('…');
    truncated
}

/// Read the document information of a PDF (`read_mode=info`, plan §2.4).
pub fn extract_pdf_info(data: &[u8], password: Option<&str>) -> Result<PdfInfoView, PdfLoadError> {
    let doc = load_pdf(data, password)?;
    let mut view = PdfInfoView {
        page_count: doc.get_pages().len(),
        version: doc.version.clone(),
        encrypted: doc.was_encrypted() || doc.is_encrypted(),
        ..Default::default()
    };
    let Some(info) = pdf_info_dictionary(&doc) else {
        return Ok(view);
    };
    for (key, value) in info.iter() {
        let is_standard = PDF_INFO_STANDARD_KEYS.contains(&key.as_slice());
        let Some(text) = pdf_info_text(value) else {
            if !is_standard {
                view.custom_skipped += 1;
            }
            continue;
        };
        match key.as_slice() {
            b"Title" => view.title = Some(text),
            b"Author" => view.author = Some(text),
            b"Subject" => view.subject = Some(text),
            b"Keywords" => view.keywords = Some(text),
            b"Creator" => view.creator = Some(text),
            b"Producer" => view.producer = Some(text),
            b"CreationDate" => view.creation_date = Some(text),
            b"ModDate" => view.modification_date = Some(text),
            _ => {
                if view.custom.len() < PDF_INFO_CUSTOM_LIMIT {
                    view.custom.push((
                        String::from_utf8_lossy(key).into_owned(),
                        truncate_pdf_info_value(&text),
                    ));
                }
            }
        }
    }
    Ok(view)
}

pub fn extract_ipynb_text(data: &[u8]) -> Result<String, String> {
    use ipynb::Cell;
    use ipynb::Notebook;

    let notebook: Notebook =
        serde_json::from_slice(data).map_err(|e| format!("IPYNB parse error: {}", e))?;

    let mut text = String::new();

    for (i, cell) in notebook.cells.iter().enumerate() {
        match cell {
            Cell::Markdown(md) => {
                text.push_str(&format!("[Cell {}: Markdown]\n", i + 1));
                text.push_str(&md.source.join(""));
                text.push_str("\n\n");
            }
            Cell::Code(code) => {
                text.push_str(&format!(
                    "[Cell {}: Code - execution_count: {}]\n",
                    i + 1,
                    code.execution_count
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "not executed".to_string())
                ));
                text.push_str(&code.source.join(""));
                text.push('\n');

                if !code.outputs.is_empty() {
                    text.push_str("--- Outputs ---\n");
                    for output in &code.outputs {
                        use ipynb::Output;
                        match output {
                            Output::Stream(stream) => {
                                if let Some(ref txt) = stream.text {
                                    text.push_str(&txt.join(""));
                                }
                            }
                            Output::ExecuteResult(exec) => {
                                if let Some(ref data) = exec.data {
                                    if let Some(text_plain) =
                                        data.get("text/plain").and_then(|v| v.as_str())
                                    {
                                        text.push_str(text_plain);
                                    }
                                }
                            }
                            Output::DisplayData(disp) => {
                                if let Some(ref data) = disp.data {
                                    if let Some(text_plain) =
                                        data.get("text/plain").and_then(|v| v.as_str())
                                    {
                                        text.push_str(text_plain);
                                    }
                                }
                            }
                            Output::Error(err) => {
                                text.push_str(&format!("Error: {}: {}\n", err.ename, err.evalue));
                            }
                        }
                        text.push('\n');
                    }
                }
                text.push('\n');
            }
            Cell::Raw(raw) => {
                text.push_str(&format!("[Cell {}: Raw]\n", i + 1));
                text.push_str(&raw.source.join(""));
                text.push_str("\n\n");
            }
        }
    }

    Ok(text.trim().to_string())
}

pub fn extract_pptx_images_text_native(
    data: &[u8],
    out_dir: &std::path::Path,
) -> Result<Vec<SlideContent>, String> {
    let cursor = Cursor::new(data);
    let mut archive =
        zip::ZipArchive::new(cursor).map_err(|e| format!("Failed to open PPTX as ZIP: {}", e))?;

    let mut slide_files: Vec<String> = Vec::new();

    if let Ok(mut file) = archive.by_name("ppt/_rels/presentation.xml.rels") {
        let mut xml = String::new();
        file.read_to_string(&mut xml).ok();
        let rels = parse_relationship_targets(&xml, "slide");
        for target in &rels {
            // fix2-pptx2: only real slide parts count; a slideMaster target
            // here used to add a phantom empty slide to the output.
            if !is_slide_part_target(target) {
                continue;
            }
            let full_target = if target.starts_with("slides/") {
                format!("ppt/{}", target)
            } else {
                target.clone()
            };
            slide_files.push(full_target);
        }
    }

    if slide_files.is_empty() {
        return Err("PPTX contains no slides".to_string());
    }

    let mut tmp_file = tempfile::Builder::new()
        .prefix("mcp_pptx_native_")
        .suffix(".pptx")
        .tempfile()
        .map_err(|e| format!("Failed to create temp file for PPTX: {}", e))?;
    tmp_file
        .write_all(data)
        .map_err(|e| format!("Failed to write temp PPTX file: {}", e))?;
    let tmp_path = tmp_file.path().to_path_buf();

    use ppt_rs::oxml::presentation::PresentationReader;
    let path_str = tmp_path.to_string_lossy().to_string();
    let reader =
        PresentationReader::open(&path_str).map_err(|e| format!("PPTX open error: {}", e))?;
    let all_slides = reader
        .get_all_slides()
        .map_err(|e| format!("PPTX slide read error: {}", e))?;

    let mut slides_content: Vec<SlideContent> = Vec::new();

    for (slide_idx, _slide_file) in slide_files.iter().enumerate() {
        let slide_num = slide_idx + 1;
        let rels_path = format!("ppt/slides/_rels/slide{}.xml.rels", slide_num);

        let mut image_refs: Vec<String> = Vec::new();
        if let Ok(mut file) = archive.by_name(&rels_path) {
            let mut xml = String::new();
            file.read_to_string(&mut xml).ok();
            image_refs = parse_relationship_targets(&xml, "image");
        }

        let mut images: Vec<(String, u32, u32, u64)> = Vec::new();
        for img_ref in &image_refs {
            let img_path_in_zip = if img_ref.starts_with("../media/") {
                format!("ppt/{}", &img_ref[3..])
            } else if img_ref.starts_with("media/") {
                format!("ppt/{}", img_ref)
            } else if !img_ref.starts_with("ppt/") {
                let fname = std::path::Path::new(img_ref)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(img_ref);
                format!("ppt/media/{}", fname)
            } else {
                img_ref.clone()
            };

            if let Ok(mut file) = archive.by_name(&img_path_in_zip) {
                let mut img_data = Vec::new();
                if file.read_to_end(&mut img_data).is_ok() {
                    let hash_bytes = {
                        use sha2::{Digest, Sha256};
                        let mut h = Sha256::new();
                        h.update(&img_data);
                        h.finalize()
                    };
                    let hash_str = format!("{:x}", hash_bytes);
                    let ext = std::path::Path::new(&img_path_in_zip)
                        .extension()
                        .and_then(|e| e.to_str())
                        .filter(|e| !e.is_empty())
                        .unwrap_or_else(|| {
                            // Deduce real extension from magic bytes
                            detect_mime_from_bytes(&img_data)
                                .map(|mime| match mime {
                                    "image/png" => "png",
                                    "image/jpeg" => "jpg",
                                    "image/gif" => "gif",
                                    "image/bmp" => "bmp",
                                    "image/webp" => "webp",
                                    "image/tiff" => "tiff",
                                    _ => "png",
                                })
                                .unwrap_or("bin")
                        });
                    let filename = format!("pptx_s{:04}_{}.{}", slide_idx, &hash_str[..8], ext);
                    let filepath = out_dir.join(&filename);
                    std::fs::write(&filepath, &img_data)
                        .map_err(|e| format!("Failed to write image: {}", e))?;
                    let (w, h) = get_image_dimensions(&filepath).unwrap_or((0, 0));
                    let size = filepath.metadata().map(|m| m.len()).unwrap_or(0);
                    images.push((filepath.to_string_lossy().to_string(), w, h, size));
                }
            }
        }

        let text = if slide_idx < all_slides.len() {
            slide_to_text(&all_slides[slide_idx])
        } else {
            String::new()
        };

        slides_content.push(SlideContent {
            index: slide_idx,
            images,
            text,
        });
    }

    Ok(slides_content)
}

/// Match a relationship `Type` attribute against a relationship name.
///
/// OOXML `Type` values look like `<namespace>/relationships/<name>`. The old
/// `contains("relationships/slide")` check also matched `slideMaster`,
/// `slideLayout` and `slideUpdateInfo`; every deck's
/// presentation.xml.rels carries a slideMaster relationship, so the native
/// ppt_images channel counted one phantom extra slide (fix2-pptx2). The final
/// path segment must equal `type_name` exactly.
fn relationship_type_matches(typ: &str, type_name: &str) -> bool {
    match typ.rsplit_once('/') {
        Some((_, tail)) => tail == type_name,
        None => typ == type_name,
    }
}

/// Does a relationship target name a slide part (`.../slide<N>.xml`)?
///
/// Only the final path component is checked: producers emit `slides/slideN.xml`
/// (possibly with a `../` or absolute prefix), while non-slide part families
/// (`slideMaster`, `notesSlide`, ...) fail the numeric `slide<N>.xml` shape.
/// The native reader already builds `ppt/slides/_rels/slide{N}.xml.rels` from
/// the slide number, so it depends on this naming anyway.
fn is_slide_part_target(target: &str) -> bool {
    let file = target.rsplit('/').next().unwrap_or(target);
    let Some(stem) = file.strip_suffix(".xml") else {
        return false;
    };
    let Some(number) = stem.strip_prefix("slide") else {
        return false;
    };
    !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
}

/// Extract the `Target` values of relationships whose `Type` ends in
/// `/relationships/<target_type>` (exact name match, see
/// [`relationship_type_matches`]).
fn parse_relationship_targets(xml: &str, target_type: &str) -> Vec<String> {
    let rel_re = regex::Regex::new(r#"<Relationship\s+([^>]*?)\s*/?>"#).unwrap();
    let attr_re = regex::Regex::new(r#"(\w+)=["']([^"']*)["']"#).unwrap();
    let mut targets = Vec::new();

    for cap in rel_re.captures_iter(xml) {
        let attrs_str = cap.get(1).map(|m| m.as_str()).unwrap_or("");
        let mut target_val = None;
        let mut type_val = None;
        for attr_cap in attr_re.captures_iter(attrs_str) {
            let name = attr_cap.get(1).map(|m| m.as_str()).unwrap_or("");
            let value = attr_cap.get(2).map(|m| m.as_str()).unwrap_or("");
            match name {
                "Target" => target_val = Some(value),
                "Type" => type_val = Some(value),
                _ => {}
            }
        }
        if let (Some(target), Some(typ)) = (target_val, type_val) {
            if relationship_type_matches(typ, target_type) {
                targets.push(target.to_string());
            }
        }
    }
    targets
}

fn slide_to_text(slide: &ParsedSlide) -> String {
    let all_texts = slide_texts(slide);
    let mut text = String::new();
    for t in &all_texts {
        let trimmed = t.trim();
        if !trimmed.is_empty() {
            text.push_str(trimmed);
            text.push('\n');
        }
    }
    if !slide.tables.is_empty() {
        for table in &slide.tables {
            text.push('\n');
            let rows = &table.rows;
            if rows.is_empty() {
                continue;
            }
            let col_count = rows.iter().map(|r| r.len()).max().unwrap_or(0);
            for (ri, row) in rows.iter().enumerate() {
                text.push('|');
                for ci in 0..col_count {
                    text.push(' ');
                    text.push_str(if let Some(cell) = row.get(ci) {
                        &cell.text
                    } else {
                        ""
                    });
                    text.push_str(" |");
                }
                text.push('\n');
                if ri == 0 {
                    text.push('|');
                    for _ in 0..col_count {
                        text.push_str(" --- |");
                    }
                    text.push('\n');
                }
            }
            text.push('\n');
        }
    }
    text.trim().to_string()
}

/// Extract embedded images from PDF pages using pure Rust (lopdf).
/// Returns a list of (page_index, image_file_path, width, height, file_size).
/// This works without Poppler or LibreOffice, but only extracts images that are
/// embedded as Image XObjects (common in scanned PDFs and PDFs with embedded images).
pub fn extract_pdf_page_images_native(
    pdf_data: &[u8],
    fmt: &str,
    out_dir: &std::path::Path,
) -> Result<Vec<OfficePageImage>, String> {
    use lopdf::Document;
    use std::io::Cursor;

    let cursor = Cursor::new(pdf_data);
    let doc = Document::load_from(cursor).map_err(|e| format!("PDF parse error: {}", e))?;

    let pages = doc.get_pages();
    let mut results = Vec::new();

    for (page_num, page_id) in pages.iter() {
        let images = doc
            .get_page_images(*page_id)
            .map_err(|e| format!("Failed to get page images: {}", e))?;

        for (img_idx, img) in images.iter().enumerate() {
            let raw_data: Vec<u8> = match decode_pdf_image_data(img) {
                Ok(data) => data,
                Err(_) => continue,
            };

            if raw_data.is_empty() {
                continue;
            }

            let ext = if fmt == "jpg" || fmt == "jpeg" {
                "jpg"
            } else {
                "png"
            };
            let filename = format!("pdf_page_{:04}_img_{}.{}", page_num, img_idx, ext);
            let filepath = out_dir.join(&filename);

            // If we need PNG but got JPEG raw data, we need to convert
            let write_data = if fmt == "png" && is_jpeg_data(&raw_data) {
                match convert_jpeg_to_png_bytes(&raw_data) {
                    Ok(png) => png,
                    Err(_) => raw_data,
                }
            } else {
                raw_data
            };

            std::fs::write(&filepath, &write_data)
                .map_err(|e| format!("Failed to write image: {}", e))?;

            let metadata = std::fs::metadata(&filepath)
                .map_err(|e| format!("Failed to get metadata: {}", e))?;

            results.push((
                *page_num as usize,
                filepath.to_string_lossy().to_string(),
                img.width as u32,
                img.height as u32,
                metadata.len(),
            ));
        }
    }

    if results.is_empty() {
        return Err("PDF contains no embedded Image XObjects. \
             Use Poppler (pdftoppm) or LibreOffice for full page rendering."
            .to_string());
    }

    results.sort_by_key(|(i, _, _, _, _)| *i);
    Ok(results)
}

fn decode_pdf_image_data(img: &lopdf::xobject::PdfImage<'_>) -> Result<Vec<u8>, ()> {
    use std::io::Read;

    let mut data = img.content.to_vec();

    if let Some(ref filters) = img.filters {
        for filter in filters.iter().rev() {
            match filter.to_uppercase().as_str() {
                "FLATEDECODE" | "FL" => {
                    let mut decoder = flate2::read::ZlibDecoder::new(&data[..]);
                    let mut decoded = Vec::new();
                    decoder.read_to_end(&mut decoded).map_err(|_| ())?;
                    data = decoded;
                }
                "DCTDECODE" | "DCT" => {
                    return Ok(data);
                }
                "ASCII85DECODE" | "A85" => {
                    let decoded = decode_ascii85(&data).ok_or(())?;
                    data = decoded;
                }
                "ASCIIHEXDECODE" | "AHX" => {
                    let decoded = decode_ascii_hex(&data).ok_or(())?;
                    data = decoded;
                }
                "CCITTFAXDECODE" | "CCF" => {
                    // CCITT fax decode is complex; skip this image
                    return Err(());
                }
                _ => {}
            }
        }
    }

    Ok(data)
}

fn is_jpeg_data(data: &[u8]) -> bool {
    data.len() >= 2 && data[0] == 0xFF && data[1] == 0xD8
}

fn convert_jpeg_to_png_bytes(jpeg_data: &[u8]) -> Result<Vec<u8>, ()> {
    let img = image::load_from_memory(jpeg_data).map_err(|_| ())?;
    let mut buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Png)
        .map_err(|_| ())?;
    Ok(buf.into_inner())
}

fn decode_ascii85(data: &[u8]) -> Option<Vec<u8>> {
    let mut result = Vec::new();
    let mut group = [0u8; 5];
    let mut group_idx = 0;

    for &byte in data {
        if byte == b'~' {
            break; // End-of-data marker
        }
        if byte.is_ascii_whitespace() {
            continue;
        }
        if (b'!'..=b'u').contains(&byte) {
            group[group_idx] = byte;
            group_idx += 1;
            if group_idx == 5 {
                let mut value: u32 = 0;
                for &g in &group {
                    value = value
                        .checked_mul(85)
                        .and_then(|v| v.checked_add((g - b'!') as u32))?;
                }
                result.extend_from_slice(&value.to_be_bytes());
                group_idx = 0;
            }
        }
    }

    if group_idx > 0 {
        group[group_idx..].fill(b'u');
        let mut value: u32 = 0;
        for &g in &group {
            value = value
                .checked_mul(85)
                .and_then(|v| v.checked_add((g - b'!') as u32))?;
        }
        result.extend_from_slice(&value.to_be_bytes()[..group_idx.saturating_sub(1)]);
    }

    Some(result)
}

fn decode_ascii_hex(data: &[u8]) -> Option<Vec<u8>> {
    let mut result = Vec::new();
    let mut hi_nibble: Option<u8> = None;

    for &byte in data {
        if byte == b'>' {
            break;
        }
        if byte.is_ascii_whitespace() {
            continue;
        }
        let nibble = match byte {
            b'0'..=b'9' => byte - b'0',
            b'A'..=b'F' => byte - b'A' + 10,
            b'a'..=b'f' => byte - b'a' + 10,
            _ => continue,
        };
        if let Some(hi) = hi_nibble {
            result.push((hi << 4) | nibble);
            hi_nibble = None;
        } else {
            hi_nibble = Some(nibble);
        }
    }

    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ppt_rs::oxml::slide::{Paragraph, ParsedShape, TextRun};

    fn shape_with_texts(name: &str, texts: &[&str]) -> ParsedShape {
        let mut shape = ParsedShape::new(name);
        for text in texts {
            let mut para = Paragraph::new();
            para.runs.push(TextRun::new(text));
            shape.paragraphs.push(para);
        }
        shape
    }

    /// 上游 `all_text()` 对同一页的 title/body 形状重复计数（ppt-rs 0.2.25
    /// slide.rs:152-165），`slide_texts` 必须每段恰一次；本用例即为真回归断言。
    #[test]
    fn test_slide_texts_deduplicates_title_and_body_shapes() {
        let mut title = shape_with_texts("Title", &["Slide One"]);
        title.is_title = true;
        let mut body = shape_with_texts("Content", &["bullet A", "bullet B"]);
        body.is_body = true;
        let empty = ParsedShape::new("EmptyBox");

        // 复刻上游 SlideParser::parse：title/body 形状既进 shapes，又被镜像到
        // slide.title / slide.body_text（上游 slide.rs:189-199）。
        let mut slide = ParsedSlide::new();
        slide.title = Some(title.text());
        slide.body_text = vec!["bullet A".to_string(), "bullet B".to_string()];
        slide.shapes.push(title);
        slide.shapes.push(body);
        slide.shapes.push(empty);

        let texts = slide_texts(&slide);
        // 空形状也在结果中（下标=形状序号，供 outline 与形状索引对齐）。
        assert_eq!(
            texts,
            vec![
                "Slide One".to_string(),
                "bullet A\nbullet B".to_string(),
                String::new()
            ]
        );

        let joined = texts.join("\n");
        assert_eq!(joined.matches("Slide One").count(), 1, "got: {joined}");
        assert_eq!(joined.matches("bullet A").count(), 1, "got: {joined}");
        assert_eq!(joined.matches("bullet B").count(), 1, "got: {joined}");

        // 回归锚：修复前的证据即上游 all_text() 同页各段 2 次。若日后升级 crate
        // 令此断言失败，说明上游已修，可评估是否仍需本助手。
        let legacy = slide.all_text().join("\n");
        assert_eq!(legacy.matches("Slide One").count(), 2, "got: {legacy}");
        assert_eq!(legacy.matches("bullet A").count(), 2, "got: {legacy}");
    }

    /// 第二处调用点（native 图片通道的 `slide_to_text`）同判，且表格渲染不受影响。
    #[test]
    fn test_slide_to_text_deduplicates_and_keeps_tables() {
        let mut title = shape_with_texts("Title", &["Slide One"]);
        title.is_title = true;
        let body = shape_with_texts("Content", &["bullet A"]);

        let mut table = ppt_rs::oxml::slide::ParsedTable::new();
        table.rows.push(vec![
            ppt_rs::oxml::slide::ParsedTableCell {
                text: "h1".to_string(),
                row_span: 1,
                col_span: 1,
            },
            ppt_rs::oxml::slide::ParsedTableCell {
                text: "h2".to_string(),
                row_span: 1,
                col_span: 1,
            },
        ]);
        table.rows.push(vec![
            ppt_rs::oxml::slide::ParsedTableCell {
                text: "a".to_string(),
                row_span: 1,
                col_span: 1,
            },
            ppt_rs::oxml::slide::ParsedTableCell {
                text: "b".to_string(),
                row_span: 1,
                col_span: 1,
            },
        ]);

        let mut slide = ParsedSlide::new();
        slide.title = Some(title.text());
        slide.body_text = vec!["bullet A".to_string()];
        slide.shapes.push(title);
        slide.shapes.push(body);
        slide.tables.push(table);

        let text = slide_to_text(&slide);
        assert_eq!(text.matches("Slide One").count(), 1, "got: {text}");
        assert_eq!(text.matches("bullet A").count(), 1, "got: {text}");
        assert!(text.contains("| h1 | h2 |"), "got: {text}");
        assert!(text.contains("| --- | --- |"), "got: {text}");
        assert_eq!(text.matches("| a | b |").count(), 1, "got: {text}");
    }

    /// 无 title/body 命名的普通形状（如 demo.pptx）行为不变：shapes 即全部文本。
    #[test]
    fn test_slide_texts_matches_all_text_for_plain_shapes() {
        let mut slide = ParsedSlide::new();
        slide.shapes.push(shape_with_texts("TextBox 1", &["alpha"]));
        slide
            .shapes
            .push(shape_with_texts("TextBox 2", &["beta", "gamma"]));
        slide.shapes.push(ParsedShape::new("EmptyBox"));

        let non_empty: Vec<String> = slide_texts(&slide)
            .into_iter()
            .filter(|text| !text.is_empty())
            .collect();
        assert_eq!(non_empty, slide.all_text());
    }

    #[test]
    fn test_extract_text_unknown() {
        let result = extract_text_from_bytes(b"test", OfficeFormat::Unknown, None);
        assert!(result.is_err());
    }

    // ---- fix2-office 批 7: read_mode=outline (F-D10) ----

    #[test]
    fn test_contains_toc_instruction() {
        assert!(contains_toc_instruction(
            r#"<w:r><w:instrText>TOC \o "1-3"</w:instrText></w:r>"#
        ));
        assert!(contains_toc_instruction(
            r#"<w:instrText>TOC</w:instrText>"#
        ));
        assert!(!contains_toc_instruction(
            r#"<w:instrText>PAGEREF _Toc90425847 \h</w:instrText>"#
        ));
        assert!(!contains_toc_instruction("<w:t>plain text</w:t>"));
        assert!(!contains_toc_instruction(""));
    }

    #[test]
    fn test_extract_docx_outline_reports_indices_styles_counts() {
        use docx_rs::*;

        let table = Table::new(vec![TableRow::new(vec![
            TableCell::new().add_paragraph(Paragraph::new().add_run(Run::new().add_text("H1"))),
            TableCell::new().add_paragraph(Paragraph::new().add_run(Run::new().add_text("H2"))),
        ])]);
        let docx = Docx::new()
            .add_paragraph(
                Paragraph::new()
                    .style("Heading1")
                    .add_run(Run::new().add_text("Section")),
            )
            .add_paragraph(Paragraph::new().add_run(Run::new().add_text("body text")))
            .add_table(table);
        let mut output = Vec::new();
        docx.build()
            .pack(&mut Cursor::new(&mut output))
            .expect("pack docx");

        let outline = extract_docx_outline(&output).expect("outline");
        assert!(
            outline.contains("Paragraphs: 2 | Tables: 1 | Images: 0 | TOC field: no"),
            "got: {outline}"
        );
        // 段落索引按顶层段落计数，标题树给出样式 id（无样式定义也可识别）。
        assert!(
            outline.contains("- [p0] # \"Section\" (Heading1)"),
            "{outline}"
        );
        assert!(
            outline.contains("- [p1] (none) - \"body text\""),
            "{outline}"
        );
        assert!(
            outline.contains("- [t0] 1x2 - first row: \"H1 | H2\""),
            "{outline}"
        );
    }

    /// P0-A 修复前的产物：`pStyle` 引用 Heading* 但样式表未注册定义，此时
    /// style_id 直接匹配必须仍然生效（与 edit 面 `heading_level` 同判据）。
    #[test]
    fn test_extract_docx_outline_matches_unregistered_heading_style_ids() {
        use docx_rs::*;

        assert_eq!(
            outline_heading_level(&Paragraph::new().style("Heading3"), &HashMap::new()),
            Some(3)
        );
        assert_eq!(
            outline_heading_level(&Paragraph::new().style("Normal"), &HashMap::new()),
            None
        );
        assert_eq!(
            outline_heading_level(&Paragraph::new(), &HashMap::new()),
            None
        );
        let mut map = HashMap::new();
        map.insert("MyHeading".to_string(), 2usize);
        assert_eq!(
            outline_heading_level(&Paragraph::new().style("MyHeading"), &map),
            Some(2)
        );
    }

    #[test]
    fn test_extract_docx_outline_truncates_long_paragraph_lists() {
        use docx_rs::*;

        let mut docx = Docx::new();
        for index in 0..(OUTLINE_MAX_ENTRIES + 5) {
            docx = docx.add_paragraph(
                Paragraph::new().add_run(Run::new().add_text(format!("para {index}"))),
            );
        }
        let mut output = Vec::new();
        docx.build()
            .pack(&mut Cursor::new(&mut output))
            .expect("pack docx");

        let outline = extract_docx_outline(&output).expect("outline");
        assert!(
            outline.contains("5 more paragraph(s) omitted"),
            "got: {outline}"
        );
        // 截断后索引仍指向真实段落（最后一条在列表内可见）。
        assert!(outline.contains("[p199]"), "got: {outline}");
        assert!(!outline.contains("[p200]"), "got: {outline}");
    }

    /// fix2-pptx2（预存在缺陷）：旧判据 `Type` 含 `"relationships/slide"`，
    /// 同时命中 slideMaster / slideLayout / slideUpdateInfo——
    /// 每个 deck 的 presentation.xml.rels 都有 slideMaster 关系，native 通道
    /// 因此把 `slide_count` 多算 1 并输出一条空 `## Slide N+1`。
    #[test]
    fn test_parse_relationship_targets_matches_exact_type() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="slideMasters/slideMaster1.xml"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>
<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide1.xml"/>
<Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideUpdateInfo" Target="slides/slide1.xml"/>
<Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
<Relationship Id="rId6" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/image1.png"/>
</Relationships>"#;

        assert_eq!(
            parse_relationship_targets(xml, "slide"),
            vec!["slides/slide1.xml".to_string()]
        );
        assert_eq!(
            parse_relationship_targets(xml, "image"),
            vec!["../media/image1.png".to_string()]
        );
    }

    /// fix2-pptx2：slide target 只认 `slide<N>.xml` 形态（末段组件判据）。
    #[test]
    fn test_is_slide_part_target_only_matches_slide_parts() {
        assert!(is_slide_part_target("slides/slide1.xml"));
        assert!(is_slide_part_target("slides/slide12.xml"));
        assert!(is_slide_part_target("../slides/slide3.xml"));
        assert!(is_slide_part_target("/ppt/slides/slide4.xml"));
        assert!(!is_slide_part_target("slides/slide.xml"));
        assert!(!is_slide_part_target("slides/slide1.xml.bak"));
        assert!(!is_slide_part_target("slideMasters/slideMaster1.xml"));
        assert!(!is_slide_part_target("notesSlides/notesSlide1.xml"));
        assert!(!is_slide_part_target("slideLayouts/slideLayout1.xml"));
    }

    // ---- round 6 r6-office4e: read_mode=comments (F-O5) ----

    fn pack_docx(docx: docx_rs::Docx) -> Vec<u8> {
        let mut output = Vec::new();
        docx.build()
            .pack(&mut Cursor::new(&mut output))
            .expect("pack docx");
        output
    }

    /// 段落级锚点夹具（M-5 写法 1）：范围只盖住中间 run，`anchored_text`
    /// 必须是范围文本 "quick brown"（而非整段）。
    fn docx_with_paragraph_comment() -> Vec<u8> {
        use docx_rs::*;

        let comment = Comment::new(1)
            .author("Alice")
            .date("2026-01-02T03:04:05Z")
            .add_paragraph(Paragraph::new().add_run(Run::new().add_text("Body remark")));
        pack_docx(
            Docx::new().add_paragraph(
                Paragraph::new()
                    .add_run(Run::new().add_text("The "))
                    .add_comment_start(comment)
                    .add_run(Run::new().add_text("quick brown"))
                    .add_comment_end(1)
                    .add_run(Run::new().add_text(" fox")),
            ),
        )
    }

    #[test]
    fn test_extract_docx_comments_joins_paragraph_anchor() {
        let view = extract_docx_comments(&docx_with_paragraph_comment()).expect("comments");
        assert_eq!(view.unanchored, 0);
        assert_eq!(view.comments.len(), 1, "{view:?}");
        let comment = &view.comments[0];
        assert_eq!(comment.id, 1);
        assert_eq!(comment.author, "Alice");
        assert_eq!(comment.date, "2026-01-02T03:04:05Z");
        assert_eq!(comment.paragraph_index, Some(0));
        assert_eq!(comment.anchored_text, "quick brown");
        assert_eq!(comment.text, "Body remark");
    }

    /// 文档级锚点夹具（M-5 写法 2）：`w:commentRangeStart/End` 直接挂在
    /// `w:body` 下。docx-rs 的写入器只从段落/表格锚点收集批注体，因此夹具先按
    /// 段落锚点生成，再程序化改写 zip 把两个标记移到 body 层（无外部文件）。
    fn docx_with_body_level_comment_markers() -> Vec<u8> {
        let data = docx_with_paragraph_comment();
        let mut archive = zip::ZipArchive::new(Cursor::new(data)).expect("open docx");
        let mut document = String::new();
        Read::read_to_string(
            &mut archive
                .by_name("word/document.xml")
                .expect("word/document.xml"),
            &mut document,
        )
        .expect("read document.xml");
        let start = r#"<w:commentRangeStart w:id="1" />"#;
        let end = r#"<w:commentRangeEnd w:id="1" />"#;
        assert!(document.contains(start), "{document}");
        assert!(document.contains(end), "{document}");
        let stripped = document.replace(start, "").replace(end, "");
        let moved = stripped
            .replacen("<w:body>", &format!("<w:body>{start}"), 1)
            .replacen("</w:body>", &format!("{end}</w:body>"), 1);

        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).expect("zip entry");
            let name = entry.name().to_string();
            let options =
                zip::write::SimpleFileOptions::default().compression_method(entry.compression());
            writer
                .start_file(name.clone(), options)
                .expect("start file");
            if name == "word/document.xml" {
                writer
                    .write_all(moved.as_bytes())
                    .expect("write document.xml");
            } else {
                std::io::copy(&mut entry, &mut writer).expect("copy entry");
            }
        }
        writer.finish().expect("finish zip").into_inner()
    }

    #[test]
    fn test_extract_docx_comments_joins_body_level_anchor() {
        let view =
            extract_docx_comments(&docx_with_body_level_comment_markers()).expect("comments");
        assert_eq!(view.unanchored, 0);
        assert_eq!(view.comments.len(), 1, "{view:?}");
        let comment = &view.comments[0];
        assert_eq!(comment.author, "Alice");
        assert_eq!(comment.date, "2026-01-02T03:04:05Z");
        // 范围起点在第一个段落之前 ⇒ 锚定段落 = 该段（索引 0），范围文本 = 整段。
        assert_eq!(comment.paragraph_index, Some(0));
        assert_eq!(comment.anchored_text, "The quick brown fox");
        assert_eq!(comment.text, "Body remark");
    }

    #[test]
    fn test_extract_docx_comments_table_anchor_degrades_to_null() {
        use docx_rs::*;

        let comment = Comment::new(2)
            .author("Bob")
            .date("2026-02-03T00:00:00Z")
            .add_paragraph(Paragraph::new().add_run(Run::new().add_text("Cell remark")));
        let table = Table::new(vec![TableRow::new(vec![TableCell::new().add_paragraph(
            Paragraph::new()
                .add_comment_start(comment)
                .add_run(Run::new().add_text("cell text"))
                .add_comment_end(2),
        )])]);
        let data = pack_docx(
            Docx::new()
                .add_paragraph(Paragraph::new().add_run(Run::new().add_text("outside")))
                .add_table(table),
        );

        let view = extract_docx_comments(&data).expect("comments");
        assert_eq!(view.comments.len(), 1, "{view:?}");
        assert_eq!(view.unanchored, 1);
        let comment = &view.comments[0];
        assert_eq!(comment.author, "Bob");
        assert_eq!(comment.text, "Cell remark");
        // 表格内锚点按已声明边界退化：无顶层段落索引，不伪造。
        assert_eq!(comment.paragraph_index, None);
    }

    #[test]
    fn test_extract_docx_comments_without_comments_is_empty() {
        let data = pack_docx(docx_rs::Docx::new().add_paragraph(
            docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("plain")),
        ));
        let view = extract_docx_comments(&data).expect("comments");
        assert!(view.comments.is_empty());
        assert_eq!(view.unanchored, 0);
    }

    /// 长范围文本按 512 字符 + `…` 截断（与 PDF info custom 值同口径）。
    #[test]
    fn test_extract_docx_comments_caps_long_anchor_text() {
        use docx_rs::*;

        let long = "x".repeat(600);
        let comment = Comment::new(3)
            .author("Carol")
            .add_paragraph(Paragraph::new().add_run(Run::new().add_text("note")));
        let data = pack_docx(
            Docx::new().add_paragraph(
                Paragraph::new()
                    .add_comment_start(comment)
                    .add_run(Run::new().add_text(&long))
                    .add_comment_end(3),
            ),
        );

        let view = extract_docx_comments(&data).expect("comments");
        let anchor = view.comments[0].anchored_text.as_str();
        assert_eq!(anchor.chars().count(), 513, "512 chars + ellipsis");
        assert!(anchor.ends_with('…'), "{anchor}");
    }

    // ---- round 6 r6-office4e: read_mode=info (F-O6) ----

    /// `set_properties` 的写入值必须能被 `info` 逐字段读回（同一部件/字段映射）。
    #[test]
    fn test_extract_office_properties_reads_written_core_and_app_parts() {
        use crate::mcp::tools::office::edit_docx::{rewrite_document_properties, PropertyUpdates};
        use crate::mcp::tools::office::DocProperties;

        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("props.docx");
        std::fs::write(
            &path,
            pack_docx(docx_rs::Docx::new().add_paragraph(
                docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("text")),
            )),
        )
        .unwrap();

        let properties = DocProperties {
            title: Some("Title".to_string()),
            author: Some("Author".to_string()),
            subject: Some("Subject".to_string()),
            keywords: Some("k1,k2".to_string()),
            comments: Some("Comments".to_string()),
            category: Some("Category".to_string()),
            creator: None,
            producer: None,
            creation_date: None,
            modification_date: None,
        };
        rewrite_document_properties(
            &path,
            &PropertyUpdates {
                properties: &properties,
                timestamp: Some("2026-01-02T03:04:05Z"),
                creator_fallback: "",
            },
        )
        .expect("write properties");

        let data = std::fs::read(&path).unwrap();
        let view = extract_office_properties(&data).expect("properties");
        assert_eq!(view.title.as_deref(), Some("Title"));
        assert_eq!(view.author.as_deref(), Some("Author"));
        assert_eq!(view.subject.as_deref(), Some("Subject"));
        assert_eq!(view.keywords.as_deref(), Some("k1,k2"));
        assert_eq!(view.comments.as_deref(), Some("Comments"));
        assert_eq!(view.category.as_deref(), Some("Category"));
        assert_eq!(view.created.as_deref(), Some("2026-01-02T03:04:05Z"));
        assert_eq!(view.modified.as_deref(), Some("2026-01-02T03:04:05Z"));
    }

    #[test]
    fn test_extract_office_properties_rejects_non_package() {
        let err = extract_office_properties(b"not an OOXML package").unwrap_err();
        assert!(err.contains("Office package read error"), "{err}");
    }

    /// F4-D1: the XLSX text face escapes `|` and newlines inside a cell and
    /// writes the GFM delimiter row, so a cell holding `has|pipe` no longer
    /// shifts the columns and a multi-line cell no longer splits its row.
    #[test]
    fn test_f4_d1_xlsx_text_escapes_pipes_and_writes_the_delimiter_row() {
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet.set_name("Tricky").expect("sheet name");
        for (row, values) in [
            ["Col1", "Col2", "Col3"],
            ["plain", "has|pipe", "end"],
            ["multi\nline", "ok", "x"],
        ]
        .iter()
        .enumerate()
        {
            for (column, value) in values.iter().enumerate() {
                sheet
                    .write(row as u32, column as u16, *value)
                    .expect("write cell");
            }
        }
        let data = workbook.save_to_buffer().expect("workbook bytes");

        let text = extract_xlsx_text(&data, None).expect("xlsx text");
        assert!(text.contains("## Tricky"), "{text}");
        assert!(text.contains("| Col1 | Col2 | Col3 |"), "{text}");
        assert!(text.contains("| --- | --- | --- |"), "{text}");
        assert!(text.contains(r"| plain | has\|pipe | end |"), "{text}");
        assert!(text.contains("| multi<br>line | ok | x |"), "{text}");

        // Every table line is a three-column row: the escaped pipe is part of
        // its cell, not a column separator.
        let columns = |line: &str| {
            line.trim_matches(['|', ' '])
                .split(" | ")
                .filter(|cell| !cell.is_empty())
                .count()
        };
        let table_lines: Vec<&str> = text.lines().filter(|line| line.starts_with("| ")).collect();
        assert_eq!(table_lines.len(), 4, "{text}");
        for line in table_lines {
            assert_eq!(columns(line), 3, "{line}");
        }
    }
}

use crate::utils::image_utils::{detect_mime_from_bytes, get_image_dimensions};
use crate::utils::office_format::{is_old_format, OfficeFormat};
use crate::utils::office_render::OfficePageImage;
use ppt_rs::oxml::slide::ParsedSlide;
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

    render_document_children_markdown(&docx.document.children, &mut md, &heading_map, &image_map);

    Ok(md.trim().to_string())
}

fn render_document_children_markdown(
    children: &[docx_rs::DocumentChild],
    out: &mut String,
    heading_map: &HashMap<String, usize>,
    image_map: &HashMap<String, usize>,
) {
    for child in children {
        match child {
            docx_rs::DocumentChild::Paragraph(para) => {
                render_paragraph_markdown(para, out, heading_map, image_map);
            }
            docx_rs::DocumentChild::Table(table) => {
                render_table_markdown(table, out, image_map);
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
    heading_map: &HashMap<String, usize>,
    image_map: &HashMap<String, usize>,
) {
    let style_id = para
        .property
        .style
        .as_ref()
        .map(|s| s.val.clone())
        .unwrap_or_default();

    let heading_level = heading_map.get(&style_id).copied();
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
        let formatted = paragraph_formatted_text(para, image_map);
        out.push_str(&format!("{} {}\n\n", hashes, formatted.trim()));
    } else if is_numbered {
        let formatted = paragraph_formatted_text(para, image_map);
        if formatted.trim().is_empty() {
            return;
        }
        // Get the numbering level from the numbering property for indentation
        let num_level = para
            .property
            .numbering_property
            .as_ref()
            .and_then(|np| np.level.as_ref().map(|l| l.val))
            .unwrap_or(0);
        let indent_spaces = "    ".repeat(num_level.min(3));
        out.push_str(&format!("{}1. {}\n", indent_spaces, formatted.trim()));
    } else {
        let formatted = paragraph_formatted_text(para, image_map);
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

fn paragraph_formatted_text(
    para: &docx_rs::Paragraph,
    image_map: &HashMap<String, usize>,
) -> String {
    let mut result = String::new();
    for child in &para.children {
        match child {
            docx_rs::ParagraphChild::Run(run) => {
                result.push_str(&run_formatted_text(run, image_map));
            }
            docx_rs::ParagraphChild::Insert(ins) => {
                for ic in &ins.children {
                    if let docx_rs::InsertChild::Run(run) = ic {
                        result.push_str(&run_formatted_text(run, image_map));
                    }
                }
            }
            docx_rs::ParagraphChild::Hyperlink(hl) => {
                let mut link_text = String::new();
                let mut url = String::new();
                if let docx_rs::HyperlinkData::External { ref path, .. } = hl.link {
                    url = path.clone();
                }
                for hc in &hl.children {
                    if let docx_rs::ParagraphChild::Run(run) = hc {
                        link_text.push_str(&run_formatted_text(run, image_map));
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

fn run_formatted_text(run: &docx_rs::Run, image_map: &HashMap<String, usize>) -> String {
    let mut text = String::new();
    for child in &run.children {
        match child {
            docx_rs::RunChild::Text(t) => text.push_str(&t.text),
            docx_rs::RunChild::Drawing(d) => {
                if let Some(ref data) = d.data {
                    match data {
                        docx_rs::DrawingData::Pic(pic) => {
                            if let Some(img_idx) = image_map.get(&pic.id) {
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
    image_map: &HashMap<String, usize>,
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
                    cell_text.push_str(&paragraph_formatted_text(p, image_map));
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
struct OutlineParagraph {
    /// Index among top-level paragraphs — the same enumeration
    /// `format_options.target_ref.paragraph_index` addresses.
    index: usize,
    /// Style id (`Heading2`, `Normal`, ...; `(none)` when absent).
    style: String,
    /// Heading level 1..9 when the style id says so.
    heading: Option<usize>,
    text: String,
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
    let heading_map = docx.styles.create_heading_style_map();

    let mut paragraphs: Vec<OutlineParagraph> = Vec::new();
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
                paragraphs.push(OutlineParagraph {
                    index: paragraphs.len(),
                    style: style_id.unwrap_or("(none)").to_string(),
                    heading: outline_heading_level(para, &heading_map),
                    text: paragraph_raw_text(para),
                });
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
            outline_preview(&para.text)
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

pub fn extract_xlsx_text(data: &[u8], sheet_name: Option<&str>) -> Result<String, String> {
    use calamine::{open_workbook_auto_from_rs, Data, Reader};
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
        for row in rows_data {
            let cells: Vec<String> = row
                .iter()
                .map(|cell| match cell {
                    Data::Empty => String::new(),
                    Data::String(s) => s.clone(),
                    Data::Float(f) => f.to_string(),
                    Data::Int(i) => i.to_string(),
                    Data::Bool(b) => b.to_string(),
                    Data::Error(e) => e.to_string(),
                    Data::DateTime(dt) => dt.to_string(),
                    Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
                })
                .collect();

            if cells.iter().any(|c| !c.is_empty()) {
                writeln!(text, "| {} |", cells.join(" | ")).ok();
            }
        }
        text.push('\n');
    }

    Ok(text.trim().to_string())
}

pub fn extract_pdf_text_with_stats(data: &[u8]) -> Result<(String, usize), String> {
    use lopdf::Document;
    use std::io::Cursor;

    let cursor = Cursor::new(data);
    let doc = Document::load_from(cursor).map_err(|e| format!("PDF parse error: {}", e))?;

    let page_count = doc.get_pages().len();
    let pages: Vec<u32> = doc.get_pages().keys().copied().collect();
    let text = doc
        .extract_text(&pages)
        .map_err(|e| format!("PDF text extraction error: {}", e))?;

    Ok((text.trim().to_string(), page_count))
}

fn extract_pdf_text(data: &[u8]) -> Result<String, String> {
    extract_pdf_text_with_stats(data).map(|(text, _)| text)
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
}

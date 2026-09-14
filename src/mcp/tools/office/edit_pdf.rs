//! PDF editing operations (round 6, r6-pdf-a: plan §2.1/§2.3/§2.5/§2.6).
//!
//! Every operation now shares three preconditions (plan §2.5/§3.3-6):
//! load with the optional `password` (two-stage, [`load_pdf`]), run the
//! in-memory non-empty assertions, and only write after serialize + reload
//! self-check. A failing precondition leaves the original file byte for byte
//! unchanged.
use crate::mcp::tools::edit::FileEditResult;
use crate::mcp::tools::office::OfficeParams;
use crate::tool_err;
use crate::utils::file_utils::ensure_path_within_working_dir;
use crate::utils::office_extract::PdfLoadError;
use chrono::TimeZone;
use image::GenericImageView;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

/// Password-aware loader (plan §2.5); the implementation lives in
/// `utils::office_extract` so the read face shares it.
pub(crate) use crate::utils::office_extract::load_pdf;

/// Preview line appended when the encrypted input was decrypted: the output
/// file is not encrypted (plan §2.3/§2.5, F3 已定案).
pub(crate) const DECRYPTED_INPUT_NOTE: &str =
    "Password-protected input was decrypted; the output PDF is not encrypted.";

/// Error text of a failed [`load_pdf`] call: the fixed encryption texts pass
/// through verbatim, other failures keep the legacy `tool_err!` shape.
pub(crate) fn load_error_text(error: &PdfLoadError) -> String {
    if error.is_encryption() {
        error.message()
    } else {
        tool_err!("parse PDF", error.message())
    }
}

/// Failure result of a PDF edit operation.
pub(crate) fn pdf_error(display_path: &str, mode: &str, error: String) -> FileEditResult {
    FileEditResult {
        file: display_path.to_string(),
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

/// Success result of a PDF edit operation.
pub(crate) fn pdf_success(
    display_path: &str,
    mode: &str,
    preview: Vec<String>,
    replacements: Option<usize>,
    inserted_lines: Option<usize>,
    deleted_lines: Option<usize>,
    created: bool,
) -> FileEditResult {
    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some(mode.to_string()),
        replacements,
        lines: None,
        inserted_lines,
        deleted_lines,
        preview: Some(preview),
        total_lines: None,
        created: Some(created),
    }
}

/// Atomically write data to `path` via a temporary file in the same directory.
fn atomic_write(path: &Path, data: &[u8]) -> Result<(), std::io::Error> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(data)?;
    let temp_path = temp.into_temp_path();
    std::fs::rename(&temp_path, path)?;
    Ok(())
}

// ============================================================================
// pdf_insert_text: content stream construction (plan §2.6/§4.3 C1)
// ============================================================================

/// Default text position (PDF points; unchanged from the pre-r6 behaviour).
const DEFAULT_TEXT_X: f64 = 72.0;
/// Default text baseline (PDF points; unchanged from the pre-r6 behaviour).
const DEFAULT_TEXT_Y: f64 = 700.0;
/// Default font size (points; unchanged from the pre-r6 behaviour).
const DEFAULT_FONT_SIZE: f64 = 12.0;

/// One line of `pdf_insert_text`: WinAnsi literal bytes or Identity-H CIDs.
enum PdfTextLine {
    Literal(Vec<u8>),
    Hex(Vec<u8>),
}

impl PdfTextLine {
    /// Render as a `Tj` operand.
    fn operand(&self) -> String {
        match self {
            Self::Literal(bytes) => format!("({})", escape_literal_string(bytes)),
            Self::Hex(bytes) => {
                let hex: String = bytes.iter().map(|b| format!("{:02X}", b)).collect();
                format!("<{}>", hex)
            }
        }
    }
}

/// Parsed `color` parameter: an sRGB triple.
type PdfColor = Option<(u8, u8, u8)>;

/// Resolved font plan of `pdf_insert_text`: the `/Resources/Font` key, the
/// encoded payload per line and the embedded font's PostScript name (only when
/// a subset was embedded).
type PdfTextFontPlan = (Vec<u8>, Vec<PdfTextLine>, Option<String>);

/// Pick the font for `text` and register it on the page (plan §2.6/§4.3 C1+C2).
fn plan_insert_text_font(
    doc: &mut lopdf::Document,
    page_id: lopdf::ObjectId,
    text: &str,
    font_file: Option<&Path>,
) -> Result<PdfTextFontPlan, String> {
    if crate::utils::pdf_font::has_non_latin(text) {
        let (font_bytes, index) = match crate::utils::pdf_font::load_font(font_file) {
            Ok(font) => font,
            Err(message) => {
                // No `font_file` and no usable system font: report it with the
                // fixed per-character text of plan §2.7 instead of the raw
                // detection error.
                if font_file.is_none() {
                    return Err(crate::utils::pdf_font::missing_chars_error(
                        &crate::utils::pdf_font::unique_chars(text),
                    ));
                }
                return Err(message);
            }
        };
        let embed = crate::utils::pdf_font::embed_subset(doc, &font_bytes, index, text)?;
        let name = crate::utils::pdf_font::add_font_to_page(doc, page_id, &embed)?;
        let lines = text
            .split('\n')
            .map(|line| PdfTextLine::Hex(crate::utils::pdf_font::encode_glyph_ids(&embed, line)))
            .collect();
        Ok((name, lines, Some(embed.postscript_name.clone())))
    } else {
        let name = crate::utils::pdf_font::ensure_winansi_font(doc, page_id)?;
        let bytes = crate::utils::pdf_font::winansi_bytes(text)
            .ok_or_else(|| "Text contains characters outside WinAnsiEncoding.".to_string())?;
        let lines = bytes
            .split(|byte| *byte == b'\n')
            .map(|line| PdfTextLine::Literal(line.to_vec()))
            .collect();
        Ok((name, lines, None))
    }
}

/// Parse the `color` parameter: `RRGGBB` / `#RRGGBB` (plan §2.1 field rule).
fn parse_pdf_color(value: Option<&str>) -> Result<PdfColor, String> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let digits = value.strip_prefix('#').unwrap_or(value);
    let parse = |slice: &str| u8::from_str_radix(slice, 16).ok();
    if digits.len() != 6 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!(
            "Invalid color '{}': use \"RRGGBB\" or \"#RRGGBB\".",
            value
        ));
    }
    match (
        parse(&digits[0..2]),
        parse(&digits[2..4]),
        parse(&digits[4..6]),
    ) {
        (Some(r), Some(g), Some(b)) => Ok(Some((r, g, b))),
        _ => Err(format!(
            "Invalid color '{}': use \"RRGGBB\" or \"#RRGGBB\".",
            value
        )),
    }
}

/// Escape a PDF literal string: `\`, `(`, `)`, and non-printable/high bytes as
/// octal escapes (keeps the content stream ASCII-safe for the WinAnsi range).
fn escape_literal_string(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for byte in bytes {
        match byte {
            b'\\' => out.push_str("\\\\"),
            b'(' => out.push_str("\\("),
            b')' => out.push_str("\\)"),
            0x20..=0x7E => out.push(*byte as char),
            other => out.push_str(&format!("\\{:03o}", other)),
        }
    }
    out
}

/// Build the `BT`/`ET` text block (plan §2.6): one `Tj` per line, each further
/// line advanced downwards by 1.2 × font size.
fn build_insert_text_content(
    font_name: &[u8],
    font_size: f64,
    (x, y): (f64, f64),
    color: PdfColor,
    lines: &[PdfTextLine],
) -> String {
    let mut out = String::new();
    out.push_str("BT\n");
    out.push_str(&format!(
        "/{} {} Tf\n",
        String::from_utf8_lossy(font_name),
        format_number(font_size)
    ));
    if let Some((r, g, b)) = color {
        out.push_str(&format!(
            "{} {} {} rg\n",
            format_number(f64::from(r) / 255.0),
            format_number(f64::from(g) / 255.0),
            format_number(f64::from(b) / 255.0)
        ));
    }
    out.push_str(&format!("{} {} Td\n", format_number(x), format_number(y)));
    let line_advance = -1.2 * font_size;
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            out.push_str(&format!("0 {} Td\n", format_number(line_advance)));
        }
        out.push_str(&line.operand());
        out.push_str(" Tj\n");
    }
    out.push_str("ET");
    out
}

/// Compact number rendering for content streams (`12`, `72.5`).
fn format_number(value: f64) -> String {
    let rendered = format!("{:.4}", value);
    let trimmed = rendered.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Third stage of the PDF write precondition (plan §2.5/§3.3-6): serialize,
/// reload the bytes and compare the page count. `Err` means nothing may be
/// written.
fn serialize_verified(doc: &mut lopdf::Document, expected_pages: usize) -> Result<Vec<u8>, String> {
    let mut output = Vec::new();
    doc.save_to(&mut output)
        .map_err(|e| tool_err!("save PDF", e))?;
    let reloaded =
        lopdf::Document::load_mem(&output).map_err(|e| tool_err!("verify saved PDF", e))?;
    let pages = reloaded.get_pages().len();
    if pages != expected_pages {
        return Err(format!(
            "PDF write verification failed: expected {} page(s), the saved document has {}.",
            expected_pages, pages
        ));
    }
    Ok(output)
}

/// Save `doc` through [`serialize_verified`] and then `atomic_write`.
///
/// Used by every PDF write operation (in-place edits and the extraction
/// outputs) so a failed self-check never replaces the target.
pub(crate) fn write_pdf_checked(
    path: &Path,
    doc: &mut lopdf::Document,
    expected_pages: usize,
) -> Result<(), String> {
    let output = serialize_verified(doc, expected_pages)?;
    atomic_write(path, &output).map_err(|e| super::save_failure(path, &e))
}

/// Load the PDF of a write operation and run the first two preconditions of
/// plan §2.5/§3.3-6 (encryption handled by [`load_pdf`], non-empty document
/// assertion). On failure the caller wraps the returned text into its
/// `FileEditResult`.
pub(crate) fn open_pdf_for_edit(path: &Path, op: &OfficeParams) -> Result<lopdf::Document, String> {
    let data = std::fs::read(path).map_err(|e| tool_err!("read PDF", e))?;
    let doc = load_pdf(&data, op.password.as_deref()).map_err(|error| load_error_text(&error))?;
    // Defensive assertion (plan §2.3 step 1): a document that still needs a
    // password must never be edited — the in-memory objects would not match
    // the file and the write would silently damage it.
    if doc.is_encrypted() && !doc.was_encrypted() {
        return Err(PdfLoadError::PasswordRequired.message());
    }
    if doc.catalog().is_err() {
        return Err("PDF has no document catalog (the file is damaged).".to_string());
    }
    Ok(doc)
}

// ============================================================================
// Dispatch
// ============================================================================

pub(crate) fn edit_pdf_complex(
    canonical_path: &Path,
    op: &OfficeParams,
    mode: &str,
    working_dir: &Path,
) -> FileEditResult {
    let display_path =
        crate::utils::file_utils::strip_unc_prefix(&canonical_path.to_string_lossy());

    match mode {
        "pdf_delete_page" => edit_pdf_delete_page(canonical_path, &display_path, op),
        "pdf_insert_image" => edit_pdf_insert_image(canonical_path, &display_path, op, working_dir),
        "pdf_insert_text" => edit_pdf_insert_text(canonical_path, &display_path, op, working_dir),
        "pdf_replace_text" => edit_pdf_replace_text(canonical_path, &display_path, op),
        "pdf_merge" => edit_pdf_merge(canonical_path, &display_path, op, working_dir),
        "pdf_rotate_page" => super::pdf_pages::pdf_rotate_page(canonical_path, &display_path, op),
        "pdf_insert_page" => super::pdf_pages::pdf_insert_page(canonical_path, &display_path, op),
        "pdf_move_page" => super::pdf_pages::pdf_move_page(canonical_path, &display_path, op),
        "pdf_extract_pages" => {
            super::pdf_pages::pdf_extract_pages(canonical_path, &display_path, op, working_dir)
        }
        _ => pdf_error(
            &display_path,
            mode,
            format!("Unknown PDF edit mode: {}", mode),
        ),
    }
}

fn edit_pdf_delete_page(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    const MODE: &str = "pdf_delete_page";
    // The multi-page form (`page_indices`) is an extension of this operation
    // (plan §2.2) and lives with the other page-tree operations.
    if op.page_indices.is_some() {
        return super::pdf_pages::pdf_delete_pages(path, display_path, op);
    }

    let page_idx = op.page_index.unwrap_or(0);
    let mut doc = match open_pdf_for_edit(path, op) {
        Ok(doc) => doc,
        Err(message) => return pdf_error(display_path, MODE, message),
    };
    let was_encrypted = doc.was_encrypted();

    let pages = doc.get_pages();
    let page_count = pages.len();
    if page_idx >= page_count {
        return pdf_error(
            display_path,
            MODE,
            format!(
                "page_index {} out of range (0-{})",
                page_idx,
                page_count.saturating_sub(1)
            ),
        );
    }
    let pages_before = page_count;
    // P2-3: a PDF must keep at least one page. Deleting the only page used to
    // succeed and produced a zero-page document that readers reject.
    if page_count <= 1 {
        return pdf_error(
            display_path,
            MODE,
            format!(
                "Refusing to delete the only page of the PDF ({} page before); at least one page must remain.",
                page_count
            ),
        );
    }
    let mut page_nums_sorted: Vec<u32> = pages.keys().copied().collect();
    page_nums_sorted.sort();
    let page_nums: Vec<u32> = vec![page_nums_sorted[page_idx]];
    doc.delete_pages(&page_nums);

    if let Err(e) = write_pdf_checked(path, &mut doc, page_count - 1) {
        return pdf_error(display_path, MODE, e);
    }

    let mut preview = vec![format!(
        "Deleted page {} from PDF ({} pages before).",
        page_idx + 1,
        pages_before
    )];
    if was_encrypted {
        preview.push(DECRYPTED_INPUT_NOTE.to_string());
    }
    pdf_success(
        display_path,
        MODE,
        preview,
        Some(0),
        Some(0),
        Some(1),
        false,
    )
}

fn edit_pdf_insert_image(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
    working_dir: &Path,
) -> FileEditResult {
    const MODE: &str = "pdf_insert_image";
    let image_path_str = match op.image_path.as_deref() {
        Some(p) => p,
        None => {
            return pdf_error(
                display_path,
                MODE,
                "image_path is required for pdf_insert_image".to_string(),
            )
        }
    };

    let image_path = match ensure_path_within_working_dir(Path::new(image_path_str), working_dir) {
        Ok(p) => p,
        Err(e) => return pdf_error(display_path, MODE, e),
    };

    if !image_path.exists() || !image_path.is_file() {
        return pdf_error(
            display_path,
            MODE,
            format!("Image file '{}' does not exist", image_path_str),
        );
    }

    let page_idx = op.page_index.unwrap_or(0);
    let mut doc = match open_pdf_for_edit(path, op) {
        Ok(doc) => doc,
        Err(message) => return pdf_error(display_path, MODE, message),
    };
    let was_encrypted = doc.was_encrypted();

    let pages = doc.get_pages();
    let mut page_ids: Vec<u32> = pages.keys().copied().collect();
    page_ids.sort();
    if page_idx >= page_ids.len() {
        return pdf_error(
            display_path,
            MODE,
            format!(
                "Page index {} out of range (0-{})",
                page_idx,
                page_ids.len().saturating_sub(1)
            ),
        );
    }

    let page_id = match pages.get(&page_ids[page_idx]) {
        Some(id) => *id,
        None => {
            return pdf_error(
                display_path,
                MODE,
                format!("Page ID {} not found in PDF", page_ids[page_idx]),
            )
        }
    };

    let (page_width, page_height) = match get_page_media_box(&doc, page_id) {
        Ok(size) => size,
        Err(e) => return pdf_error(display_path, MODE, e),
    };

    let (img_width, img_height) = match image::open(&image_path) {
        Ok(img) => img.dimensions(),
        Err(e) => return pdf_error(display_path, MODE, tool_err!("read image", e)),
    };

    let img_object = match lopdf::xobject::image(&image_path) {
        Ok(obj) => obj,
        Err(e) => return pdf_error(display_path, MODE, tool_err!("create PDF image object", e)),
    };

    let margin = 36.0f32;
    let max_width = page_width - 2.0 * margin;
    let max_height = page_height - 2.0 * margin;
    let img_ratio = img_width as f32 / img_height as f32;
    let page_ratio = max_width / max_height;
    let (draw_width, draw_height) = if img_ratio > page_ratio {
        (max_width, max_width / img_ratio)
    } else {
        (max_height * img_ratio, max_height)
    };
    let pos_x = margin + (max_width - draw_width) / 2.0;
    let pos_y = margin + (max_height - draw_height) / 2.0;

    if let Err(e) = doc.insert_image(
        page_id,
        img_object,
        (pos_x, pos_y),
        (draw_width, draw_height),
    ) {
        return pdf_error(display_path, MODE, tool_err!("insert image", e));
    }

    let page_count = page_ids.len();
    if let Err(e) = write_pdf_checked(path, &mut doc, page_count) {
        return pdf_error(display_path, MODE, e);
    }

    let mut preview = vec![format!(
        "Inserted image into page {} of PDF (size: {:.1} x {:.1} pts).",
        page_idx + 1,
        draw_width,
        draw_height
    )];
    if was_encrypted {
        preview.push(DECRYPTED_INPUT_NOTE.to_string());
    }
    pdf_success(
        display_path,
        MODE,
        preview,
        Some(0),
        Some(1),
        Some(0),
        false,
    )
}

fn edit_pdf_insert_text(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
    working_dir: &Path,
) -> FileEditResult {
    const MODE: &str = "pdf_insert_text";
    let text = match op.new_string.as_deref() {
        Some(t) => t,
        None => return pdf_error(display_path, MODE, "new_string is required".to_string()),
    };
    // P3 (修正轮): normalize CRLF / lone CR to LF so the line split produces one
    // `Tj` per line and a stray `\r` never reaches the encoder (it would become
    // a `.notdef` CID in the embedded-font path).
    let normalized;
    let text = if text.contains('\r') {
        normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        normalized.as_str()
    } else {
        text
    };

    // --- field validation (before the file is even opened) -------------------
    let position_x = op.position_x.unwrap_or(DEFAULT_TEXT_X);
    let position_y = op.position_y.unwrap_or(DEFAULT_TEXT_Y);
    if !position_x.is_finite() || !position_y.is_finite() {
        return pdf_error(
            display_path,
            MODE,
            "'position_x'/'position_y' must be finite numbers.".to_string(),
        );
    }
    let font_size = op.font_size.unwrap_or(DEFAULT_FONT_SIZE);
    if !font_size.is_finite() || font_size <= 0.0 {
        return pdf_error(
            display_path,
            MODE,
            format!("'font_size' must be a positive number (got {}).", font_size),
        );
    }
    let color = match parse_pdf_color(op.color.as_deref()) {
        Ok(color) => color,
        Err(message) => return pdf_error(display_path, MODE, message),
    };
    let font_file = match op.font_file.as_deref() {
        Some(candidate) if !candidate.trim().is_empty() => {
            match ensure_path_within_working_dir(Path::new(candidate), working_dir) {
                Ok(path) => Some(path),
                Err(_) => {
                    return pdf_error(
                        display_path,
                        MODE,
                        format!(
                            "font_file '{}' is restricted to the working directory.",
                            candidate
                        ),
                    )
                }
            }
        }
        _ => None,
    };

    // --- load (plan §2.5 three-stage precondition) --------------------------
    let page_idx = op.page_index.unwrap_or(0);
    let mut doc = match open_pdf_for_edit(path, op) {
        Ok(doc) => doc,
        Err(message) => return pdf_error(display_path, MODE, message),
    };
    let was_encrypted = doc.was_encrypted();

    let pages = doc.get_pages();
    let mut page_nums: Vec<u32> = pages.keys().copied().collect();
    page_nums.sort();
    if page_idx >= page_nums.len() {
        return pdf_error(
            display_path,
            MODE,
            format!("Page index {} out of range", page_idx),
        );
    }

    // `page_nums` are 1-based page numbers — the content stream must go to the
    // page OBJECT they name (an earlier revision passed the page number as an
    // object id, so the text landed on whichever object carried that number).
    let page_id = pages[&page_nums[page_idx]];
    drop(pages);

    // --- font selection (plan §2.6/§4.3 C1+C2) ------------------------------
    // WinAnsi text reuses the page's simple font (registering base-14 Helvetica
    // when there is none); anything outside WinAnsi embeds a TrueType subset.
    let (font_name, encoded_lines, embedded_name) =
        match plan_insert_text_font(&mut doc, page_id, text, font_file.as_deref()) {
            Ok(plan) => plan,
            Err(message) => return pdf_error(display_path, MODE, message),
        };

    let content = build_insert_text_content(
        &font_name,
        font_size,
        (position_x, position_y),
        color,
        &encoded_lines,
    );

    if let Err(e) = doc.add_page_contents(page_id, content.into_bytes()) {
        return pdf_error(display_path, MODE, tool_err!("add text content", e));
    }

    let page_count = page_nums.len();
    if let Err(e) = write_pdf_checked(path, &mut doc, page_count) {
        return pdf_error(display_path, MODE, e);
    }

    let mut preview = vec![format!(
        "Inserted text into page {} of PDF at ({}, {})",
        page_idx + 1,
        position_x,
        position_y
    )];
    if let Some(ps_name) = embedded_name {
        preview[0].push_str(&format!(" using embedded font '{}'", ps_name));
    }
    if was_encrypted {
        preview.push(DECRYPTED_INPUT_NOTE.to_string());
    }
    pdf_success(
        display_path,
        MODE,
        preview,
        Some(0),
        Some(1),
        Some(0),
        false,
    )
}

fn edit_pdf_replace_text(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    const MODE: &str = "pdf_replace_text";
    let find_text = match op.old_string.as_deref() {
        Some(t) if !t.is_empty() => t,
        _ => {
            return pdf_error(
                display_path,
                MODE,
                "old_string is required for pdf_replace_text".to_string(),
            )
        }
    };

    let replace_with = op.new_string.as_deref().unwrap_or("");

    let mut doc = match open_pdf_for_edit(path, op) {
        Ok(doc) => doc,
        Err(message) => return pdf_error(display_path, MODE, message),
    };
    let was_encrypted = doc.was_encrypted();

    let pages = doc.get_pages();
    let mut page_nums: Vec<u32> = pages.keys().copied().collect();
    page_nums.sort();
    let page_idx = op.page_index.unwrap_or(0);
    if page_idx >= page_nums.len() {
        return pdf_error(
            display_path,
            MODE,
            format!(
                "page_index {} out of range (0-{})",
                page_idx,
                page_nums.len().saturating_sub(1)
            ),
        );
    }
    // `replace_partial_text` addresses the page by its 1-based page number.
    let page_number = page_nums[page_idx];
    // C3 round-trip pre-check (plan §2.6/§4.3): lopdf encodes the replacement
    // with the page font's encoding and silently drops characters it cannot
    // represent. Refuse the whole call instead of corrupting the text.
    let page_id = pages[&page_number];
    // P2-4 (RUN-2B): when the page font cannot encode the replacement (a subset
    // CID font only maps the glyphs the document already uses), rewrite the
    // matching runs with a supplementary font instead of refusing the call.
    let mut fallback: Option<(usize, String)> = None;
    if let Err(precheck_message) = validate_replace_encoding(&doc, page_id, find_text, replace_with)
    {
        match replace_text_with_fallback_font(&mut doc, page_id, find_text, replace_with) {
            Ok((count, font_label)) if count > 0 => {
                fallback = Some((
                    count,
                    format!(
                        "The page font could not encode the replacement; {} occurrence(s) were rewritten with '{}'.",
                        count, font_label
                    ),
                ));
            }
            Ok(_) => return pdf_error(display_path, MODE, precheck_message),
            Err(fallback_error) => {
                return pdf_error(
                    display_path,
                    MODE,
                    format!(
                        "{} No fallback font could be used either: {}",
                        precheck_message, fallback_error
                    ),
                )
            }
        }
    }
    let replaced = match &fallback {
        Some((count, _)) => Ok(*count),
        None => doc.replace_partial_text(page_number, find_text, replace_with, None),
    };
    match replaced {
        Ok(count) => {
            let page_count = page_nums.len();
            if let Err(e) = write_pdf_checked(path, &mut doc, page_count) {
                return pdf_error(display_path, MODE, e);
            }
            let mut preview = vec![format!(
                "Replaced {} occurrence(s) of '{}' -> '{}' in PDF page {}.",
                count, find_text, replace_with, page_number
            )];
            if let Some((_, note)) = &fallback {
                preview.push(note.clone());
            }
            if was_encrypted {
                preview.push(DECRYPTED_INPUT_NOTE.to_string());
            }
            pdf_success(display_path, MODE, preview, Some(count), None, None, false)
        }
        Err(e) => pdf_error(display_path, MODE, tool_err!("replace text", e)),
    }
}

/// C3 round-trip pre-check (plan §2.6/§4.3): walk the page content exactly like
/// `lopdf::Document::replace_partial_text` does (tracking the `Tf` encoding and
/// looking at `Tj`/`TJ` payloads that contain `find_text`), then verify that
/// `decode(encode(x)) == x` for the resulting text. Any character the encoding
/// would drop aborts the operation before the document is touched.
fn validate_replace_encoding(
    doc: &lopdf::Document,
    page_id: lopdf::ObjectId,
    find_text: &str,
    replace_with: &str,
) -> Result<(), String> {
    let fonts = doc
        .get_page_fonts(page_id)
        .map_err(|e| tool_err!("read page fonts", e))?;
    let encodings: BTreeMap<Vec<u8>, lopdf::Encoding<'_>> = fonts
        .into_iter()
        .filter_map(|(name, font)| {
            font.get_font_encoding(doc)
                .ok()
                .map(|encoding| (name, encoding))
        })
        .collect();
    let content_data = doc
        .get_page_content(page_id)
        .map_err(|e| tool_err!("read page content", e))?;
    let content = lopdf::content::Content::decode(&content_data)
        .map_err(|e| tool_err!("decode page content", e))?;

    let mut current: Option<&lopdf::Encoding<'_>> = None;
    let mut unencodable: Vec<char> = Vec::new();
    for operation in &content.operations {
        match operation.operator.as_ref() {
            "Tf" => {
                current = operation
                    .operands
                    .first()
                    .and_then(|operand| operand.as_name().ok())
                    .and_then(|name| encodings.get(name));
            }
            "Tj" | "TJ" => {
                let Some(encoding) = current else { continue };
                for operand in &operation.operands {
                    collect_unencodable(
                        encoding,
                        operand,
                        find_text,
                        replace_with,
                        &mut unencodable,
                    );
                }
            }
            _ => {}
        }
    }

    if unencodable.is_empty() {
        return Ok(());
    }
    Err(format!(
        "The replacement text cannot be encoded with the page font's encoding; {} character(s) \
         would be dropped: {}. The file was left unchanged.",
        unencodable.len(),
        crate::utils::pdf_font::format_char_list(&unencodable)
    ))
}

/// Collect the characters of `operand` that would not survive
/// `decode(encode(x)) == x` with `encoding` (mirrors lopdf's per-operation
/// replacement, including the `TJ` array form).
fn collect_unencodable(
    encoding: &lopdf::Encoding<'_>,
    operand: &lopdf::Object,
    find_text: &str,
    replace_with: &str,
    out: &mut Vec<char>,
) {
    match operand {
        lopdf::Object::String(bytes, _) => {
            let Ok(decoded) = lopdf::Document::decode_text(encoding, bytes) else {
                return;
            };
            if !decoded.contains(find_text) {
                return;
            }
            let new_text = decoded.replace(find_text, replace_with);
            let encoded = lopdf::Document::encode_text(encoding, &new_text);
            if decoded_text(encoding, &encoded).as_deref() == Some(new_text.as_str()) {
                return;
            }
            let mut located = false;
            for c in new_text.chars() {
                if out.contains(&c) {
                    continue;
                }
                let single = c.to_string();
                let encoded = lopdf::Document::encode_text(encoding, &single);
                if decoded_text(encoding, &encoded).as_deref() != Some(single.as_str()) {
                    out.push(c);
                    located = true;
                }
            }
            if !located {
                // 无法按字符定位（例如编码器把两个字符折叠到同一码位）：整串列出。
                for c in new_text.chars() {
                    if !out.contains(&c) {
                        out.push(c);
                    }
                }
            }
        }
        lopdf::Object::Array(items) => {
            for item in items {
                collect_unencodable(encoding, item, find_text, replace_with, out);
            }
        }
        _ => {}
    }
}

/// `decode(encode(text))` helper for the C3 pre-check (errors → `None`).
fn decoded_text(encoding: &lopdf::Encoding<'_>, bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    lopdf::Document::decode_text(encoding, bytes).ok()
}

// ============================================================================
// P2-4: supplementary-font fallback for pdf_replace_text
// ============================================================================

/// Encoded replacement text of the P2-4 fallback font.
enum FallbackPayload {
    /// Single-byte text (base-14 Helvetica / `WinAnsiEncoding`).
    Literal(Vec<u8>),
    /// Identity-H CIDs of an embedded TrueType subset.
    Cid(Vec<u8>),
}

impl FallbackPayload {
    fn object(&self) -> lopdf::Object {
        match self {
            Self::Literal(bytes) => {
                lopdf::Object::String(bytes.clone(), lopdf::StringFormat::Literal)
            }
            Self::Cid(bytes) => lopdf::Object::String(bytes.clone(), lopdf::StringFormat::Hexadecimal),
        }
    }
}

/// `Tf` operation switching to `font` at `size`.
fn font_switch(font: &[u8], size: f64) -> lopdf::content::Operation {
    lopdf::content::Operation::new(
        "Tf",
        vec![
            lopdf::Object::Name(font.to_vec()),
            lopdf::Object::Real(size as f32),
        ],
    )
}

/// String format that round-trips the bytes of `encoding` (CID fonts need the
/// hex form: their two-byte codes are not printable ASCII).
fn string_format_for(encoding: &lopdf::Encoding<'_>) -> lopdf::StringFormat {
    if matches!(encoding, lopdf::Encoding::UnicodeMapEncoding(_)) {
        lopdf::StringFormat::Hexadecimal
    } else {
        lopdf::StringFormat::Literal
    }
}

/// Rewrite every text run of `operations` that contains `find_text`, replacing
/// it with `payload` set in `new_font` (P2-4).
///
/// The runs before/after the match keep the page font; each replacement is
/// bracketed by `Tf` switches. A `TJ` array cannot carry a font switch, so the
/// array is split into one `TJ` per segment and the replacement is written as a
/// `Tj` in between (kerning inside the split runs is preserved per segment).
///
/// Every operation of the input is emitted **exactly once**: a matching run is
/// emitted by `rewrite_operation`, a non-matching one is passed through here
/// (N-1 — the two paths are mutually exclusive).
fn rewrite_text_runs(
    operations: Vec<lopdf::content::Operation>,
    encodings: &BTreeMap<Vec<u8>, lopdf::Encoding<'_>>,
    find_text: &str,
    payload: &FallbackPayload,
    new_font: &[u8],
) -> Result<(Vec<lopdf::content::Operation>, usize), String> {
    let mut out: Vec<lopdf::content::Operation> = Vec::with_capacity(operations.len());
    let mut current_font: Option<(Vec<u8>, f64)> = None;
    let mut count = 0usize;

    for operation in operations {
        match operation.operator.as_ref() {
            "Tf" => {
                let name = operation
                    .operands
                    .first()
                    .and_then(|operand| operand.as_name().ok())
                    .map(<[u8]>::to_vec);
                let size = operation
                    .operands
                    .get(1)
                    .and_then(|operand| operand.as_float().ok())
                    .unwrap_or(12.0);
                if let Some(name) = name {
                    current_font = Some((name, f64::from(size)));
                }
                out.push(operation);
            }
            "Tj" | "TJ" => {
                let (Some((old_font, size)), Some(encoding)) = (
                    current_font.as_ref(),
                    current_font
                        .as_ref()
                        .and_then(|(name, _)| encodings.get(name)),
                ) else {
                    out.push(operation);
                    continue;
                };
                if old_font == new_font {
                    // The page font could not encode the replacement and the
                    // supplementary font is that very font, so there is nothing
                    // to switch to. Only a run that really carries the needle
                    // aborts the call (N-5/F: a run that merely happens to use
                    // the supplementary font used to abort it).
                    let (_, hits) = rewrite_operation(
                        &operation,
                        encoding,
                        find_text,
                        payload,
                        (old_font, *size),
                        new_font,
                    )?;
                    if hits == 0 {
                        out.push(operation);
                        continue;
                    }
                    return Err(
                        "the supplementary font is already the font of the matched run".to_string(),
                    );
                }
                let (rewritten, hits) = rewrite_operation(
                    &operation,
                    encoding,
                    find_text,
                    payload,
                    (old_font, *size),
                    new_font,
                )?;
                if hits == 0 {
                    // N-1: no match in this run — `rewrite_operation` emitted
                    // nothing, so the original operation is the only copy.
                    out.push(operation);
                } else {
                    out.extend(rewritten);
                    count += hits;
                }
            }
            _ => out.push(operation),
        }
    }
    Ok((out, count))
}

/// Rewrite one `Tj`/`TJ` operation into a fresh operation list; the hit count is
/// the number of `find_text` occurrences (same accounting as
/// `Document::replace_partial_text`).
///
/// `hits == 0` returns an empty list (the accumulator is never flushed): the
/// caller re-emits the original operation as the single copy of the run, so a
/// run without a match can never be written twice (N-1).
fn rewrite_operation(
    operation: &lopdf::content::Operation,
    encoding: &lopdf::Encoding<'_>,
    find_text: &str,
    payload: &FallbackPayload,
    old_font: (&[u8], f64),
    new_font: &[u8],
) -> Result<(Vec<lopdf::content::Operation>, usize), String> {
    let operator = operation.operator.as_str();
    let mut hits = 0usize;
    let mut out: Vec<lopdf::content::Operation> = Vec::new();
    let mut pending: Vec<lopdf::Object> = Vec::new();
    let mut pending_array: Vec<lopdf::Object> = Vec::new();
    let is_array = operator == "TJ";

    // Flush the accumulator as one text-showing operation.
    let flush = |out: &mut Vec<lopdf::content::Operation>,
                 pending: &mut Vec<lopdf::Object>,
                 pending_array: &mut Vec<lopdf::Object>| {
        if is_array {
            if !pending_array.is_empty() {
                out.push(lopdf::content::Operation::new(
                    "TJ",
                    vec![lopdf::Object::Array(std::mem::take(pending_array))],
                ));
            }
        } else if !pending.is_empty() {
            out.push(lopdf::content::Operation::new(
                "Tj",
                std::mem::take(pending),
            ));
        }
    };
    let push = |pending: &mut Vec<lopdf::Object>,
                pending_array: &mut Vec<lopdf::Object>,
                object: lopdf::Object| {
        if is_array {
            pending_array.push(object);
        } else {
            pending.push(object);
        }
    };

    let items: Vec<lopdf::Object> = if is_array {
        // A `TJ` operand is the array itself; any other operand is copied as-is.
        operation
            .operands
            .iter()
            .flat_map(|operand| match operand.as_array() {
                Ok(array) => array.clone(),
                Err(_) => vec![operand.clone()],
            })
            .collect()
    } else {
        operation.operands.clone()
    };

    for item in items {
        let lopdf::Object::String(bytes, _) = &item else {
            push(&mut pending, &mut pending_array, item);
            continue;
        };
        let decoded =
            lopdf::Document::decode_text(encoding, bytes).map_err(|e| e.to_string())?;
        if !decoded.contains(find_text) {
            push(&mut pending, &mut pending_array, item);
            continue;
        }
        hits += decoded.matches(find_text).count();
        let parts: Vec<&str> = decoded.split(find_text).collect();
        for (index, part) in parts.iter().enumerate() {
            if index > 0 {
                flush(&mut out, &mut pending, &mut pending_array);
                out.push(font_switch(new_font, old_font.1));
                out.push(lopdf::content::Operation::new("Tj", vec![payload.object()]));
                out.push(font_switch(old_font.0, old_font.1));
            }
            if !part.is_empty() {
                let encoded = lopdf::Document::encode_text(encoding, part);
                if encoded.is_empty() {
                    return Err(format!(
                        "the run text '{}' cannot be re-encoded with the page font",
                        part
                    ));
                }
                push(
                    &mut pending,
                    &mut pending_array,
                    lopdf::Object::String(encoded, string_format_for(encoding)),
                );
            }
        }
    }
    if hits > 0 {
        flush(&mut out, &mut pending, &mut pending_array);
    }
    Ok((out, hits))
}

/// P2-4 fallback of `pdf_replace_text`: replace `find_text` with `replace_with`
/// even when the page font cannot encode it, by rewriting the matching runs
/// with a supplementary font.
///
/// WinAnsi replacement text uses a WinAnsi-capable simple font of the page —
/// an existing resource when one is reusable, otherwise a freshly registered
/// base-14 Helvetica (`ensure_winansi_font`); anything else embeds a subset of
/// the system CJK font through the same `pdf_font` machinery that
/// `pdf_insert_text` uses (plan §2.8/§3.2). The text is correct but renders in
/// the supplementary font — reported by its real name in the preview (N-2).
fn replace_text_with_fallback_font(
    doc: &mut lopdf::Document,
    page_id: lopdf::ObjectId,
    find_text: &str,
    replace_with: &str,
) -> Result<(usize, String), String> {
    let (font_name, payload, font_label) =
        if crate::utils::pdf_font::has_non_latin(replace_with) {
            let (font_bytes, index) = crate::utils::pdf_font::load_font(None)?;
            let embed =
                crate::utils::pdf_font::embed_subset(doc, &font_bytes, index, replace_with)?;
            let name = crate::utils::pdf_font::add_font_to_page(doc, page_id, &embed)?;
            let label = embed.postscript_name.clone();
            (
                name,
                FallbackPayload::Cid(crate::utils::pdf_font::encode_glyph_ids(
                    &embed,
                    replace_with,
                )),
                label,
            )
        } else {
            let name = crate::utils::pdf_font::ensure_winansi_font(doc, page_id)?;
            let bytes = crate::utils::pdf_font::winansi_bytes(replace_with).ok_or_else(|| {
                "the replacement text contains characters outside WinAnsiEncoding".to_string()
            })?;
            // N-2: name the font that actually renders the replacement (the
            // reused resource may be Courier, not the Helvetica the preview
            // used to claim).
            let label = crate::utils::pdf_font::font_display_name(doc, page_id, &name);
            (name, FallbackPayload::Literal(bytes), label)
        };

    let (new_content, count) = {
        let fonts = doc
            .get_page_fonts(page_id)
            .map_err(|e| tool_err!("read page fonts", e))?;
        let encodings: BTreeMap<Vec<u8>, lopdf::Encoding<'_>> = fonts
            .into_iter()
            .filter_map(|(name, font)| {
                font.get_font_encoding(doc)
                    .ok()
                    .map(|encoding| (name, encoding))
            })
            .collect();
        let content_data = doc
            .get_page_content(page_id)
            .map_err(|e| tool_err!("read page content", e))?;
        let content = lopdf::content::Content::decode(&content_data)
            .map_err(|e| tool_err!("decode page content", e))?;
        let (operations, count) = rewrite_text_runs(
            content.operations,
            &encodings,
            find_text,
            &payload,
            &font_name,
        )?;
        let encoded = lopdf::content::Content { operations }
            .encode()
            .map_err(|e| tool_err!("encode page content", e))?;
        (encoded, count)
    };

    if count == 0 {
        return Err("no matching text run of the page could be rewritten".to_string());
    }
    doc.change_page_content(page_id, new_content)
        .map_err(|e| tool_err!("write page content", e))?;
    Ok((count, font_label))
}

/// Page accounting of one `pdf_merge` call (P1-3 preview/assertions).
struct MergeSummary {
    /// Pages the base document (`path`) contributed.
    base_pages: usize,
    /// Pages appended from `merge_paths`.
    appended_pages: usize,
    /// True when the base document was password-protected (its output is not).
    base_was_encrypted: bool,
}

impl MergeSummary {
    fn total_pages(&self) -> usize {
        self.base_pages + self.appended_pages
    }
}

fn edit_pdf_merge(
    canonical_path: &Path,
    display_path: &str,
    op: &OfficeParams,
    working_dir: &Path,
) -> FileEditResult {
    const MODE: &str = "pdf_merge";
    let merge_paths = match op.merge_paths.as_ref() {
        Some(paths) if !paths.is_empty() => paths,
        _ => {
            return pdf_error(
                display_path,
                MODE,
                "merge_paths is required for pdf_merge; 'path' is the base document whose pages are kept."
                    .to_string(),
            )
        }
    };

    // P1-3: `path` is the BASE document — its pages stay and the sources are
    // appended after them. The base therefore has to exist.
    if !canonical_path.is_file() {
        return pdf_error(
            display_path,
            MODE,
            format!(
                "Merge base '{}' does not exist; pdf_merge keeps the pages of 'path' and appends \
                 merge_paths after them. Use operation=\"create\" for a new document.",
                display_path
            ),
        );
    }

    let mut validated_paths = Vec::new();
    for path_str in merge_paths {
        let path = Path::new(path_str);
        match ensure_path_within_working_dir(path, working_dir) {
            Ok(p) => {
                if !p.exists() || !p.is_file() {
                    return pdf_error(
                        display_path,
                        MODE,
                        format!("Merge file '{}' does not exist", path_str),
                    );
                }
                if p == canonical_path {
                    return pdf_error(
                        display_path,
                        MODE,
                        format!(
                            "Merge source '{}' is the merge base itself; list only the documents to append.",
                            path_str
                        ),
                    );
                }
                validated_paths.push(p);
            }
            Err(e) => return pdf_error(display_path, MODE, e),
        }
    }

    match merge_pdfs(canonical_path, &validated_paths, op.password.as_deref()) {
        Ok(summary) => {
            let mut preview = vec![format!(
                "Merged {} PDF(s) into '{}' ({} page(s): {} kept from the base + {} appended).",
                validated_paths.len(),
                display_path,
                summary.total_pages(),
                summary.base_pages,
                summary.appended_pages
            )];
            if summary.base_was_encrypted {
                preview.push(DECRYPTED_INPUT_NOTE.to_string());
            }
            pdf_success(display_path, MODE, preview, Some(0), Some(0), Some(0), true)
        }
        Err(e) => pdf_error(display_path, MODE, e),
    }
}

/// Merge `input_paths` **after** the pages of `base_path` (P1-3).
///
/// The base document keeps its pages (the previous implementation replaced
/// them with the sources, silently dropping them); every source is loaded,
/// renumbered and appended in the given order. The result is written through
/// the shared three-stage precondition (serialize + reload self-check, then
/// an atomic replace), so a failure leaves the target byte for byte unchanged.
fn merge_pdfs(
    base_path: &Path,
    input_paths: &[std::path::PathBuf],
    password: Option<&str>,
) -> Result<MergeSummary, String> {
    let base_data = std::fs::read(base_path).map_err(|e| tool_err!("read merge base PDF", e))?;
    let base = load_pdf(&base_data, password).map_err(|error| load_error_text(&error))?;
    if base.is_encrypted() && !base.was_encrypted() {
        return Err(PdfLoadError::PasswordRequired.message());
    }
    let base_was_encrypted = base.was_encrypted();
    let base_pages = base.get_pages().len();

    let mut sources: Vec<lopdf::Document> = Vec::new();
    for path in input_paths {
        let doc = lopdf::Document::load(path)
            .map_err(|e| tool_err!(format!("load PDF '{}'", path.display()), e))?;

        // Encrypted sources are rejected (plan §2.5): one `password` serves
        // the single base document, so a multi-source password is ambiguous.
        if doc.was_encrypted() || doc.is_encrypted() {
            return Err(format!(
                "Encrypted merge source '{}' is not supported; decrypt it first.",
                path.display()
            ));
        }
        sources.push(doc);
    }

    let mut document = lopdf::Document::with_version("1.5");
    let mut max_id = 1u32;
    let mut documents_pages = std::collections::BTreeMap::new();
    let mut documents_objects = std::collections::BTreeMap::new();

    for mut doc in std::iter::once(base).chain(sources) {
        doc.renumber_objects_with(max_id);
        max_id = doc.max_id + 1;

        let pages = doc.get_pages();
        for object_id in pages.into_values() {
            if let Ok(obj) = doc.get_object(object_id) {
                documents_pages.insert(object_id, obj.clone());
            }
        }

        documents_objects.extend(doc.objects);
    }

    let mut catalog_object: Option<(lopdf::ObjectId, lopdf::Object)> = None;
    let mut pages_object: Option<(lopdf::ObjectId, lopdf::Object)> = None;

    for (object_id, object) in documents_objects.into_iter() {
        match object.type_name().unwrap_or(b"") {
            b"Catalog" => {
                catalog_object = Some((
                    catalog_object.map(|(id, _)| id).unwrap_or(object_id),
                    object,
                ));
            }
            b"Pages" => {
                if let Ok(dictionary) = object.as_dict() {
                    let mut dictionary = dictionary.clone();
                    if let Some((_, ref object)) = pages_object {
                        if let Ok(old_dictionary) = object.as_dict() {
                            dictionary.extend(old_dictionary);
                        }
                    }
                    pages_object = Some((
                        pages_object.map(|(id, _)| id).unwrap_or(object_id),
                        lopdf::Object::Dictionary(dictionary),
                    ));
                }
            }
            b"Page" | b"Outlines" | b"Outline" => {}
            _ => {
                document.objects.insert(object_id, object);
            }
        }
    }

    let (catalog_id, catalog_object) =
        catalog_object.ok_or("No Catalog object found in merged documents")?;
    let (pages_id, pages_object) =
        pages_object.ok_or("No Pages object found in merged documents")?;

    let merged_page_count = documents_pages.len();

    for (object_id, object) in documents_pages.iter() {
        if let Ok(dictionary) = object.as_dict() {
            let mut dictionary = dictionary.clone();
            dictionary.set("Parent", pages_id);
            document
                .objects
                .insert(*object_id, lopdf::Object::Dictionary(dictionary));
        }
    }

    if let Ok(dictionary) = pages_object.as_dict() {
        let mut dictionary = dictionary.clone();
        dictionary.set("Count", documents_pages.len() as u32);
        dictionary.set(
            "Kids",
            documents_pages
                .into_keys()
                .map(lopdf::Object::Reference)
                .collect::<Vec<_>>(),
        );
        document
            .objects
            .insert(pages_id, lopdf::Object::Dictionary(dictionary));
    }

    if let Ok(dictionary) = catalog_object.as_dict() {
        let mut dictionary = dictionary.clone();
        dictionary.set("Pages", pages_id);
        dictionary.remove(b"Outlines");
        document
            .objects
            .insert(catalog_id, lopdf::Object::Dictionary(dictionary));
    }

    document.trailer.set("Root", catalog_id);
    document.max_id = document.objects.len() as u32;
    document.renumber_objects();
    document.compress();

    // Same three-stage precondition as every other write (plan §2.5): the
    // merged document is only written after the reload self-check, and the
    // target is replaced atomically (temp file + rename) — the base document
    // is never truncated in place.
    let output = serialize_verified(&mut document, merged_page_count)?;
    atomic_write(base_path, &output).map_err(|e| super::save_failure(base_path, &e))?;

    Ok(MergeSummary {
        base_pages,
        appended_pages: merged_page_count.saturating_sub(base_pages),
        base_was_encrypted,
    })
}

/// Page size in points, read from `/MediaBox` (the page's own entry or the
/// nearest ancestor's — it is an inheritable page attribute).
///
/// fullfix RUN-2B (P1-1): the corners are read with `Object::as_float`, which
/// accepts `Integer` as well as `Real`. The previous `as_f32` only accepted
/// `Real`, so every document whose `/MediaBox` holds whole-point numbers
/// (pdfrs output, the pypdf re-save of the acceptance run, this crate's own
/// fixtures) failed `pdf_insert_image` with
/// `object has wrong type; expected type Real but found type Integer`.
/// An indirect box is dereferenced, and a degenerate box falls back to A4.
fn get_page_media_box(
    doc: &lopdf::Document,
    page_id: lopdf::ObjectId,
) -> Result<(f32, f32), String> {
    let mut current = Some(page_id);
    let mut depth = 0usize;
    while let Some(id) = current {
        if depth > 64 {
            break;
        }
        depth += 1;
        let Ok(page) = doc.get_dictionary(id) else {
            break;
        };
        if let Ok(media_box) = page.get(b"MediaBox") {
            let resolved = match media_box.as_reference() {
                Ok(reference) => doc.get_object(reference).unwrap_or(media_box),
                Err(_) => media_box,
            };
            if let Ok(arr) = resolved.as_array() {
                if arr.len() >= 4 {
                    let (Ok(x2), Ok(y2)) = (arr[2].as_float(), arr[3].as_float()) else {
                        return Err(
                            "Invalid /MediaBox: the width and height must be numbers.".to_string()
                        );
                    };
                    if x2.is_finite() && y2.is_finite() && x2 > 0.0 && y2 > 0.0 {
                        return Ok((x2, y2));
                    }
                }
            }
        }
        current = page
            .get(b"Parent")
            .ok()
            .and_then(|parent| parent.as_reference().ok());
    }
    // Fallback to A4 size
    Ok((595.0, 842.0))
}

// ============================================================================
// set_properties on a PDF (plan §2.3)
// ============================================================================

/// `operation=set_properties` for PDF files: the provided `DocProperties`
/// fields are written into the Info dictionary; missing keys keep their
/// current value and the rest of the file is only re-serialized.
pub(crate) fn edit_pdf_properties(
    canonical_path: &Path,
    display_path: &str,
    op: &OfficeParams,
) -> FileEditResult {
    const MODE: &str = "set_properties";
    let Some(properties) = op.properties.as_ref() else {
        return pdf_error(
            display_path,
            MODE,
            "'properties' with at least one non-empty field is required for operation=\"set_properties\"."
                .to_string(),
        );
    };

    // ① load + non-empty assertion.
    let mut doc = match open_pdf_for_edit(canonical_path, op) {
        Ok(doc) => doc,
        Err(message) => return pdf_error(display_path, MODE, message),
    };
    let was_encrypted = doc.was_encrypted();
    let page_count = doc.get_pages().len();
    if page_count == 0 {
        return pdf_error(
            display_path,
            MODE,
            "PDF has no pages. Use operation=\"create\" to create a PDF first.".to_string(),
        );
    }

    // ② in-memory validation: everything below returns before any change.
    for (name, value) in [
        ("comments", properties.comments.as_deref()),
        ("category", properties.category.as_deref()),
    ] {
        if value.is_some_and(|value| !value.trim().is_empty()) {
            return pdf_error(
                display_path,
                MODE,
                format!(
                    "properties.{} is not supported for PDF (Info has no {} field).",
                    name, name
                ),
            );
        }
    }
    let mut normalized_dates: Vec<(&str, Option<String>)> = Vec::new();
    for (name, value) in [
        ("creation_date", properties.creation_date.as_deref()),
        ("modification_date", properties.modification_date.as_deref()),
    ] {
        let normalized = match value {
            Some(value) if !value.trim().is_empty() => match normalize_pdf_date(value) {
                Ok(date) => Some(date),
                Err(e) => return pdf_error(display_path, MODE, e),
            },
            _ => None,
        };
        normalized_dates.push((name, normalized));
    }

    // ③ apply the Info changes (only the provided fields).
    let mut updated: Vec<&str> = Vec::new();
    {
        let info = match pdf_info_dictionary_mut(&mut doc) {
            Ok(info) => info,
            Err(e) => return pdf_error(display_path, MODE, e),
        };
        let text_fields = [
            ("title", b"Title".as_slice(), properties.title.as_deref()),
            ("author", b"Author".as_slice(), properties.author.as_deref()),
            (
                "subject",
                b"Subject".as_slice(),
                properties.subject.as_deref(),
            ),
            (
                "keywords",
                b"Keywords".as_slice(),
                properties.keywords.as_deref(),
            ),
            (
                "creator",
                b"Creator".as_slice(),
                properties.creator.as_deref(),
            ),
            (
                "producer",
                b"Producer".as_slice(),
                properties.producer.as_deref(),
            ),
        ];
        for (name, key, value) in text_fields {
            let Some(value) = value.filter(|value| !value.trim().is_empty()) else {
                continue;
            };
            info.set(key, lopdf::text_string(value));
            updated.push(name);
        }
        for (name, key) in [
            ("creation_date", b"CreationDate".as_slice()),
            ("modification_date", b"ModDate".as_slice()),
        ] {
            let normalized = normalized_dates
                .iter()
                .find(|(date_name, _)| *date_name == name)
                .and_then(|(_, value)| value.clone());
            if let Some(value) = normalized {
                info.set(key, lopdf::text_string(&value));
                updated.push(name);
            }
        }
    }
    if updated.is_empty() {
        return pdf_error(
            display_path,
            MODE,
            "No document property was updated (all provided fields were blank).".to_string(),
        );
    }

    // ④ serialize + reload self-check, ⑤ atomic write.
    if let Err(e) = write_pdf_checked(canonical_path, &mut doc, page_count) {
        return pdf_error(display_path, MODE, e);
    }

    let mut preview = vec![format!("Updated PDF properties: {}.", updated.join(", "))];
    if was_encrypted {
        preview.push(DECRYPTED_INPUT_NOTE.to_string());
    }
    pdf_success(
        display_path,
        MODE,
        preview,
        Some(updated.len()),
        None,
        None,
        false,
    )
}

/// Mutable access to the trailer `/Info` dictionary: an indirect object is
/// followed, a direct dictionary is used as-is, and a missing or malformed
/// entry is replaced by a fresh indirect dictionary (plan §2.3 step 3).
fn pdf_info_dictionary_mut(doc: &mut lopdf::Document) -> Result<&mut lopdf::Dictionary, String> {
    let indirect = match doc.trailer.get(b"Info") {
        Ok(lopdf::Object::Reference(id)) if doc.get_dictionary(*id).is_ok() => Some(*id),
        Ok(lopdf::Object::Dictionary(_)) => None,
        Ok(_) | Err(_) => {
            let id = doc.add_object(lopdf::Object::Dictionary(lopdf::Dictionary::new()));
            doc.trailer.set("Info", lopdf::Object::Reference(id));
            Some(id)
        }
    };
    match indirect {
        Some(id) => doc
            .get_object_mut(id)
            .and_then(|object| object.as_dict_mut())
            .map_err(|e| e.to_string()),
        None => doc
            .trailer
            .get_mut(b"Info")
            .and_then(|object| object.as_dict_mut())
            .map_err(|e| e.to_string()),
    }
}

/// Normalize a `DocProperties` date (plan §2.3): `YYYY-MM-DD`,
/// `YYYY-MM-DD HH:MM[:SS]` or an existing `D:...` string, normalized to
/// `D:YYYYMMDDHHmmSS±HH'mm'` (the local timezone offset).
pub(crate) fn normalize_pdf_date(value: &str) -> Result<String, String> {
    let value = value.trim();
    let invalid = || {
        format!(
            "Invalid date '{}': use YYYY-MM-DD[ HH:MM[:SS]] or a PDF date string (D:…).",
            value
        )
    };
    if let Some(rest) = value.strip_prefix("D:") {
        // Coarse validation of a PDF date string: at least a four-digit year.
        if rest.chars().take_while(|c| c.is_ascii_digit()).count() >= 4 {
            return Ok(value.to_string());
        }
        return Err(invalid());
    }
    let naive = if let Ok(datetime) =
        chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S")
    {
        Some(datetime)
    } else if let Ok(datetime) = chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M") {
        Some(datetime)
    } else {
        chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
            .ok()
            .and_then(|date| date.and_hms_opt(0, 0, 0))
    };
    let Some(naive) = naive else {
        return Err(invalid());
    };
    let offset_seconds = chrono::Local
        .from_local_datetime(&naive)
        .earliest()
        .map(|datetime| datetime.offset().local_minus_utc())
        .unwrap_or_else(|| chrono::Local::now().offset().local_minus_utc());
    let sign = if offset_seconds < 0 { '-' } else { '+' };
    let offset_seconds = offset_seconds.abs();
    Ok(format!(
        "D:{}{}{:02}'{:02}'",
        naive.format("%Y%m%d%H%M%S"),
        sign,
        offset_seconds / 3600,
        (offset_seconds % 3600) / 60
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tools::office::test_fixtures::{
        office_params, write_encrypted_test_pdf, write_test_pdf,
    };

    fn params(operation: &str, path: &Path) -> OfficeParams {
        let mut params = office_params(operation, path);
        params.file_type = Some("pdf".to_string());
        params
    }

    fn properties(json: &str) -> crate::mcp::tools::office::DocProperties {
        serde_json::from_str(json).expect("properties JSON")
    }

    /// Independent expectation of the local offset suffix (`±HH'mm'`) the
    /// implementation must produce for a `YYYY-MM-DD HH:MM:SS` date.
    fn local_suffix(date: &str) -> String {
        use chrono::TimeZone;
        let naive =
            chrono::NaiveDateTime::parse_from_str(date, "%Y-%m-%d %H:%M:%S").expect("naive date");
        let offset = chrono::Local
            .from_local_datetime(&naive)
            .earliest()
            .expect("local time")
            .offset()
            .local_minus_utc();
        let sign = if offset < 0 { '-' } else { '+' };
        let offset = offset.abs();
        format!("{}{:02}'{:02}'", sign, offset / 3600, (offset % 3600) / 60)
    }

    /// P2-2 (r6-pdf-a review): `set_properties` on a PDF only changes the Info
    /// dictionary — page count, page text and every other object stay identical
    /// (plan §4.1 A4 acceptance item 2).
    #[tokio::test]
    async fn test_pdf_set_properties_leaves_other_objects_unchanged() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("fidelity.pdf");
        write_test_pdf(&path, &["first page", "second page"]);

        let before = lopdf::Document::load(&path).expect("load fixture");
        let before_pages: Vec<u32> = {
            let mut pages: Vec<u32> = before.get_pages().keys().copied().collect();
            pages.sort();
            pages
        };
        let before_texts: Vec<String> = before_pages
            .iter()
            .map(|page| before.extract_text(&[*page]).unwrap_or_default())
            .collect();
        let before_objects = before.objects.clone();
        let before_info_id = before
            .trailer
            .get(b"Info")
            .ok()
            .and_then(|o| o.as_reference().ok());

        let mut op = params("set_properties", &path);
        op.properties = Some(properties(r#"{"title":"Fidelity"}"#));
        let result = edit_pdf_properties(&path, &path.to_string_lossy(), &op);
        assert!(result.success, "{:?}", result.error);

        let after = lopdf::Document::load(&path).expect("load result");
        let after_pages: Vec<u32> = {
            let mut pages: Vec<u32> = after.get_pages().keys().copied().collect();
            pages.sort();
            pages
        };
        assert_eq!(after_pages, before_pages, "page tree must not change");
        let after_texts: Vec<String> = after_pages
            .iter()
            .map(|page| after.extract_text(&[*page]).unwrap_or_default())
            .collect();
        assert_eq!(after_texts, before_texts, "page text must not change");

        // Every object that existed before is byte-identical afterwards; the
        // only additions are the Info dictionary and the XRef stream that
        // `save_to` writes.
        let after_info_id = after
            .trailer
            .get(b"Info")
            .ok()
            .and_then(|o| o.as_reference().ok());
        let is_xref = |object: &lopdf::Object| {
            object
                .as_stream()
                .ok()
                .and_then(|stream| stream.dict.get(b"Type").ok())
                .and_then(|ty| ty.as_name().ok())
                .is_some_and(|name| name == b"XRef")
        };
        let mut before_rest = before_objects;
        let mut after_rest = after.objects.clone();
        if let Some(id) = before_info_id {
            before_rest.remove(&id);
        }
        if let Some(id) = after_info_id {
            after_rest.remove(&id);
        }
        before_rest.retain(|_, object| !is_xref(object));
        after_rest.retain(|_, object| !is_xref(object));
        assert_eq!(
            before_rest.len(),
            after_rest.len(),
            "object count must not change outside the Info dictionary"
        );
        for (id, object) in &before_rest {
            assert_eq!(
                after_rest.get(id),
                Some(object),
                "object {id:?} changed outside the Info dictionary"
            );
        }
        // The Info entry itself is the only thing that grew.
        let info =
            crate::utils::office_extract::extract_pdf_info(&std::fs::read(&path).unwrap(), None)
                .expect("read back info");
        assert_eq!(info.title.as_deref(), Some("Fidelity"));
    }

    /// `set_properties` on a PDF: all fields + Chinese values are read back
    /// through `read_mode=info` (plan §6.1).
    #[tokio::test]
    async fn test_pdf_set_properties_all_fields_and_chinese() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("props.pdf");
        write_test_pdf(&path, &["body"]);

        let mut op = params("set_properties", &path);
        op.properties = Some(properties(
            r#"{"title":"中文标题","author":"张三","subject":"s","keywords":"k1,k2","creator":"c","producer":"p"}"#,
        ));
        let result = edit_pdf_properties(&path, &path.to_string_lossy(), &op);
        assert!(result.success, "unexpected error: {:?}", result.error);
        let preview = result.preview.unwrap_or_default().join(" ");
        assert!(preview.contains("Updated PDF properties:"), "{preview}");
        assert!(preview.contains("creator"), "{preview}");
        assert!(!preview.contains("not encrypted"), "{preview}");

        // Read back through the info read face.
        let data = std::fs::read(&path).unwrap();
        let info = crate::utils::office_extract::extract_pdf_info(&data, None).unwrap();
        assert_eq!(info.title.as_deref(), Some("中文标题"));
        assert_eq!(info.author.as_deref(), Some("张三"));
        assert_eq!(info.subject.as_deref(), Some("s"));
        assert_eq!(info.keywords.as_deref(), Some("k1,k2"));
        assert_eq!(info.creator.as_deref(), Some("c"));
        assert_eq!(info.producer.as_deref(), Some("p"));
        assert!(!info.encrypted);
    }

    /// Only the provided keys change; a later call keeps the other values
    /// (plan §2.3 step 3).
    #[tokio::test]
    async fn test_pdf_set_properties_keeps_unprovided_keys() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("props.pdf");
        write_test_pdf(&path, &["body"]);

        let mut op = params("set_properties", &path);
        op.properties = Some(properties(r#"{"title":"Title A"}"#));
        assert!(edit_pdf_properties(&path, &path.to_string_lossy(), &op).success);

        let mut op = params("set_properties", &path);
        op.properties = Some(properties(r#"{"author":"Author B"}"#));
        let result = edit_pdf_properties(&path, &path.to_string_lossy(), &op);
        assert!(result.success, "{:?}", result.error);

        let data = std::fs::read(&path).unwrap();
        let info = crate::utils::office_extract::extract_pdf_info(&data, None).unwrap();
        assert_eq!(info.title.as_deref(), Some("Title A"));
        assert_eq!(info.author.as_deref(), Some("Author B"));
    }

    /// Date forms (plan §2.3): `YYYY-MM-DD`, `YYYY-MM-DD HH:MM[:SS]` and a
    /// `D:...` passthrough.
    #[tokio::test]
    async fn test_pdf_set_properties_dates() {
        assert_eq!(
            normalize_pdf_date("2026-09-12").unwrap(),
            format!("D:20260912000000{}", local_suffix("2026-09-12 00:00:00"))
        );
        assert_eq!(
            normalize_pdf_date("2026-09-12 08:05").unwrap(),
            format!("D:20260912080500{}", local_suffix("2026-09-12 08:05:00"))
        );
        assert_eq!(
            normalize_pdf_date("2026-09-12 08:05:06").unwrap(),
            format!("D:20260912080506{}", local_suffix("2026-09-12 08:05:06"))
        );
        assert_eq!(
            normalize_pdf_date("D:20260101000000Z").unwrap(),
            "D:20260101000000Z"
        );
        let err = normalize_pdf_date("2026/09/12").unwrap_err();
        assert!(err.contains("Invalid date '2026/09/12'"), "{err}");

        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("dates.pdf");
        write_test_pdf(&path, &["body"]);
        let mut op = params("set_properties", &path);
        op.properties = Some(properties(
            r#"{"creation_date":"2026-09-12 08:05:06","modification_date":"2026-09-13"}"#,
        ));
        let result = edit_pdf_properties(&path, &path.to_string_lossy(), &op);
        assert!(result.success, "{:?}", result.error);

        let data = std::fs::read(&path).unwrap();
        let info = crate::utils::office_extract::extract_pdf_info(&data, None).unwrap();
        let expected_creation = format!("D:20260912080506{}", local_suffix("2026-09-12 08:05:06"));
        let expected_modification =
            format!("D:20260913000000{}", local_suffix("2026-09-13 00:00:00"));
        assert_eq!(
            info.creation_date.as_deref(),
            Some(expected_creation.as_str())
        );
        assert_eq!(
            info.modification_date.as_deref(),
            Some(expected_modification.as_str())
        );
    }

    /// Invalid input and fields without an Info counterpart leave the file
    /// byte for byte unchanged (plan §6.1 写前置三段式).
    #[tokio::test]
    async fn test_pdf_set_properties_rejections_leave_file_unchanged() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("reject.pdf");
        write_test_pdf(&path, &["body"]);
        let before = std::fs::read(&path).unwrap();

        let mut op = params("set_properties", &path);
        op.properties = Some(properties(r#"{"comments":"not in PDF"}"#));
        let result = edit_pdf_properties(&path, &path.to_string_lossy(), &op);
        assert!(!result.success);
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or("")
                .contains("properties.comments is not supported for PDF"),
            "{:?}",
            result.error
        );

        let mut op = params("set_properties", &path);
        op.properties = Some(properties(r#"{"creation_date":"12.09.2026"}"#));
        let result = edit_pdf_properties(&path, &path.to_string_lossy(), &op);
        assert!(!result.success);
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or("")
                .contains("Invalid date '12.09.2026'"),
            "{:?}",
            result.error
        );

        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    /// Encrypted PDFs (plan §2.3): no password / wrong password reject
    /// without touching the file, the right password writes an unencrypted
    /// output and says so in the preview.
    #[tokio::test]
    async fn test_pdf_set_properties_encrypted_inputs() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("enc.pdf");
        write_encrypted_test_pdf(&path, &["secret body"], "user-secret", "owner-secret");
        let before = std::fs::read(&path).unwrap();

        let mut op = params("set_properties", &path);
        op.properties = Some(properties(r#"{"title":"T"}"#));
        let result = edit_pdf_properties(&path, &path.to_string_lossy(), &op);
        assert!(!result.success);
        let error = result.error.unwrap_or_default();
        assert!(
            error.contains("PDF is encrypted and requires a password"),
            "{error}"
        );
        assert!(!error.contains("user-secret"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), before);

        let mut op = params("set_properties", &path);
        op.properties = Some(properties(r#"{"title":"T"}"#));
        op.password = Some("wrong-secret".to_string());
        let result = edit_pdf_properties(&path, &path.to_string_lossy(), &op);
        assert!(!result.success);
        let error = result.error.unwrap_or_default();
        assert!(error.contains("Incorrect password"), "{error}");
        assert!(!error.contains("wrong-secret"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), before);

        let mut op = params("set_properties", &path);
        op.properties = Some(properties(r#"{"title":"T"}"#));
        op.password = Some("user-secret".to_string());
        let result = edit_pdf_properties(&path, &path.to_string_lossy(), &op);
        assert!(result.success, "{:?}", result.error);
        let preview = result.preview.unwrap_or_default().join(" ");
        assert!(
            preview.contains("Password-protected input was decrypted"),
            "{preview}"
        );
        assert!(!preview.contains("user-secret"), "{preview}");

        // The output is not encrypted.
        let data = std::fs::read(&path).unwrap();
        let doc = lopdf::Document::load_mem(&data).unwrap();
        assert!(!doc.is_encrypted() && !doc.was_encrypted());
        let info = crate::utils::office_extract::extract_pdf_info(&data, None).unwrap();
        assert_eq!(info.title.as_deref(), Some("T"));
        assert!(!info.encrypted);
    }

    /// An empty user password needs no `password` parameter; the output is
    /// still decrypted and the preview says so (plan §2.3).
    #[tokio::test]
    async fn test_pdf_set_properties_empty_user_password() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("empty-pwd.pdf");
        write_encrypted_test_pdf(&path, &["body"], "", "owner-secret");

        let mut op = params("set_properties", &path);
        op.properties = Some(properties(r#"{"title":"T"}"#));
        let result = edit_pdf_properties(&path, &path.to_string_lossy(), &op);
        assert!(result.success, "{:?}", result.error);
        let preview = result.preview.unwrap_or_default().join(" ");
        assert!(
            preview.contains("Password-protected input was decrypted"),
            "{preview}"
        );
        let data = std::fs::read(&path).unwrap();
        let doc = lopdf::Document::load_mem(&data).unwrap();
        assert!(!doc.is_encrypted());
    }

    /// `pdf_merge` rejects encrypted sources (plan §2.5).
    #[tokio::test]
    async fn test_pdf_merge_rejects_encrypted_source() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let plain = temp_dir.path().join("plain.pdf");
        let encrypted = temp_dir.path().join("enc.pdf");
        let merged = temp_dir.path().join("merged.pdf");
        write_test_pdf(&plain, &["A"]);
        write_encrypted_test_pdf(&encrypted, &["B"], "user-secret", "owner-secret");

        // P1-3: `path` is the base document, so it exists before the merge.
        write_test_pdf(&merged, &["base"]);
        let before = std::fs::read(&merged).unwrap();

        let mut op = params("pdf_merge", &merged);
        op.merge_paths = Some(vec![
            plain.to_string_lossy().to_string(),
            encrypted.to_string_lossy().to_string(),
        ]);
        let result = edit_pdf_complex(&merged, &op, "pdf_merge", temp_dir.path());
        assert!(!result.success);
        let error = result.error.unwrap_or_default();
        assert!(
            error.contains("Encrypted merge source") && error.contains("decrypt it first"),
            "{error}"
        );
        assert_eq!(
            std::fs::read(&merged).unwrap(),
            before,
            "a rejected merge must leave the base untouched"
        );
    }

    /// `pdf_insert_text` threads the password and writes an unencrypted,
    /// self-checked output (plan §2.6 行为变更条目).
    #[tokio::test]
    async fn test_pdf_insert_text_encrypted_input() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("text.pdf");
        write_encrypted_test_pdf(&path, &["body"], "user-secret", "owner-secret");

        let mut op = params("pdf_insert_text", &path);
        op.new_string = Some("HELLO".to_string());
        op.password = Some("user-secret".to_string());
        let result = edit_pdf_complex(&path, &op, "pdf_insert_text", temp_dir.path());
        assert!(result.success, "{:?}", result.error);
        let joined = result.preview.unwrap_or_default().join(" ").to_string();
        assert!(joined.contains("Inserted text into page 1"), "{joined}");
        assert!(joined.contains("not encrypted"), "{joined}");

        let data = std::fs::read(&path).unwrap();
        let (text, _) = crate::utils::office_extract::extract_pdf_text_with_stats(&data, None)
            .expect("decrypted output reads back");
        assert!(text.contains("HELLO"), "got: {text}");
    }

    /// `pdf_replace_text` targets the addressed page object and its write
    /// passes the same precondition chain (readback regression guard).
    #[tokio::test]
    async fn test_pdf_replace_text_roundtrip() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("replace.pdf");
        write_test_pdf(&path, &["alpha beta", "second page"]);

        let mut op = params("pdf_replace_text", &path);
        op.old_string = Some("alpha".to_string());
        op.new_string = Some("gamma".to_string());
        op.page_index = Some(0);
        let result = edit_pdf_complex(&path, &op, "pdf_replace_text", temp_dir.path());
        assert!(result.success, "{:?}", result.error);
        assert_eq!(result.replacements, Some(1));
        let preview = result.preview.unwrap_or_default().join(" ");
        assert!(preview.contains("in PDF page 1."), "{preview}");

        let data = std::fs::read(&path).unwrap();
        let (text, _) = crate::utils::office_extract::extract_pdf_text_with_stats(&data, None)
            .expect("output reads back");
        assert!(text.contains("gamma beta"), "got: {text}");
        assert!(!text.contains("alpha"), "got: {text}");
        assert!(text.contains("second page"), "got: {text}");
    }

    /// A one-page fixture whose `/Resources` is an **indirect object** holding a
    /// font and an image XObject (review P1-1: the shape that used to be lost).
    ///
    /// Returns `(resources_id, font_id, image_id)`.
    fn write_indirect_resources_pdf(
        path: &Path,
    ) -> (lopdf::ObjectId, lopdf::ObjectId, lopdf::ObjectId) {
        let mut doc = lopdf::Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let content_id = doc.add_object(lopdf::Stream::new(
            lopdf::Dictionary::new(),
            b"BT /F1 12 Tf 72 760 Td (original text) Tj ET".to_vec(),
        ));

        let mut font = lopdf::Dictionary::new();
        font.set("Type", "Font");
        font.set("Subtype", "Type1");
        font.set("BaseFont", "Helvetica");
        font.set("Encoding", "WinAnsiEncoding");
        let font_id = doc.add_object(lopdf::Object::Dictionary(font));

        let mut image = lopdf::Dictionary::new();
        image.set("Type", "XObject");
        image.set("Subtype", "Image");
        image.set("Width", 2i64);
        image.set("Height", 2i64);
        image.set("ColorSpace", "DeviceGray");
        image.set("BitsPerComponent", 8i64);
        let image_id = doc.add_object(lopdf::Object::Stream(lopdf::Stream::new(
            image,
            vec![0u8, 85, 170, 255],
        )));

        let mut fonts = lopdf::Dictionary::new();
        fonts.set("F1", font_id);
        let mut xobjects = lopdf::Dictionary::new();
        xobjects.set("Im1", image_id);
        let mut resources = lopdf::Dictionary::new();
        resources.set("Font", lopdf::Object::Dictionary(fonts));
        resources.set("XObject", lopdf::Object::Dictionary(xobjects));
        let resources_id = doc.add_object(lopdf::Object::Dictionary(resources));

        let mut page = lopdf::Dictionary::new();
        page.set("Type", "Page");
        page.set("Parent", pages_id);
        page.set(
            "MediaBox",
            vec![
                lopdf::Object::Integer(0),
                lopdf::Object::Integer(0),
                lopdf::Object::Integer(595),
                lopdf::Object::Integer(842),
            ],
        );
        // The whole point of the fixture: an indirect `/Resources`.
        page.set("Resources", resources_id);
        page.set("Contents", content_id);
        let page_id = doc.add_object(lopdf::Object::Dictionary(page));

        let mut pages = lopdf::Dictionary::new();
        pages.set("Type", "Pages");
        pages.set("Kids", vec![lopdf::Object::Reference(page_id)]);
        pages.set("Count", 1i64);
        doc.objects
            .insert(pages_id, lopdf::Object::Dictionary(pages));
        let mut catalog = lopdf::Dictionary::new();
        catalog.set("Type", "Catalog");
        catalog.set("Pages", pages_id);
        let catalog_id = doc.add_object(lopdf::Object::Dictionary(catalog));
        doc.trailer.set("Root", catalog_id);
        doc.save(path).unwrap();
        (resources_id, font_id, image_id)
    }

    /// P1-1 regression (review r6-pdf-cd): inserting text into a page whose
    /// `/Resources` is an indirect object must dereference + merge — the page's
    /// existing font and image XObject must stay reachable.
    #[tokio::test]
    async fn test_pdf_insert_text_keeps_indirect_resources_and_xobjects() {
        let temp_dir = tempfile::TempDir::new().unwrap();

        // --- Latin insert reuses /F1 and must not touch the resource shape ----
        let path = temp_dir.path().join("indirect.pdf");
        let (resources_id, font_id, image_id) = write_indirect_resources_pdf(&path);
        let mut op = params("pdf_insert_text", &path);
        op.new_string = Some("ADDED".to_string());
        let result = edit_pdf_complex(&path, &op, "pdf_insert_text", temp_dir.path());
        assert!(result.success, "{:?}", result.error);

        let doc = lopdf::Document::load(&path).unwrap();
        let page_id = doc.get_pages()[&1];
        let page = doc.get_dictionary(page_id).unwrap();
        assert!(
            matches!(page.get(b"Resources"), Ok(lopdf::Object::Reference(id)) if *id == resources_id),
            "the /Resources reference must be preserved: {:?}",
            page.get(b"Resources")
        );
        let resources = doc.get_dictionary(resources_id).expect("resources kept");
        let fonts = resources
            .get(b"Font")
            .and_then(lopdf::Object::as_dict)
            .expect("font dict kept");
        assert!(
            matches!(fonts.get(b"F1"), Ok(lopdf::Object::Reference(id)) if *id == font_id),
            "F1 must still point at the original font: {:?}",
            fonts.get(b"F1")
        );
        let xobjects = resources
            .get(b"XObject")
            .and_then(lopdf::Object::as_dict)
            .expect("XObject dict kept");
        assert!(
            matches!(xobjects.get(b"Im1"), Ok(lopdf::Object::Reference(id)) if *id == image_id),
            "Im1 must still point at the image: {:?}",
            xobjects.get(b"Im1")
        );
        let (text, _) = crate::utils::office_extract::extract_pdf_text_with_stats(
            &std::fs::read(&path).unwrap(),
            None,
        )
        .expect("read back");
        assert!(text.contains("original text"), "got: {text}");
        assert!(text.contains("ADDED"), "got: {text}");

        // --- CJK insert adds a key to the same dict (no replacement) ---------
        let Some(font) = crate::utils::pdf_font::detect_system_font()
            .ok()
            .map(|(font, _)| font)
        else {
            return;
        };
        let font_in_dir = temp_dir.path().join("cjk-font.ttf");
        if std::fs::copy(&font, &font_in_dir).is_err() {
            return;
        }
        let mut op = params("pdf_insert_text", &path);
        op.new_string = Some("中文插入".to_string());
        op.font_file = Some(font_in_dir.to_string_lossy().to_string());
        let result = edit_pdf_complex(&path, &op, "pdf_insert_text", temp_dir.path());
        assert!(result.success, "{:?}", result.error);

        let doc = lopdf::Document::load(&path).unwrap();
        let page = doc.get_dictionary(doc.get_pages()[&1]).unwrap();
        assert!(
            matches!(page.get(b"Resources"), Ok(lopdf::Object::Reference(id)) if *id == resources_id),
            "the /Resources reference must survive the embedded-font insert"
        );
        let resources = doc.get_dictionary(resources_id).expect("resources kept");
        let fonts = resources
            .get(b"Font")
            .and_then(lopdf::Object::as_dict)
            .expect("font dict kept");
        assert!(
            matches!(fonts.get(b"F1"), Ok(lopdf::Object::Reference(id)) if *id == font_id),
            "the original F1 must survive: {:?}",
            fonts.get(b"F1")
        );
        assert!(
            fonts.get(b"Fpdf1").is_ok(),
            "the embedded font must be merged into the existing dict: {:?}",
            fonts
                .iter()
                .map(|(name, _)| String::from_utf8_lossy(name).to_string())
                .collect::<Vec<_>>()
        );
        assert!(
            resources.get(b"XObject").is_ok(),
            "the image XObject must survive"
        );
        let (text, _) = crate::utils::office_extract::extract_pdf_text_with_stats(
            &std::fs::read(&path).unwrap(),
            None,
        )
        .expect("read back");
        assert!(text.contains("original text"), "got: {text}");
        assert!(text.contains("中文插入"), "got: {text}");
    }

    /// A one-page fixture whose `/Resources` is inline but whose `/Font` entry is
    /// an **indirect reference** (review P1-1 item 3).
    ///
    /// Returns `(page_id, font_dict_id)`.
    fn write_indirect_font_dict_pdf(path: &Path) -> (lopdf::ObjectId, lopdf::ObjectId) {
        let mut doc = lopdf::Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let content_id = doc.add_object(lopdf::Stream::new(
            lopdf::Dictionary::new(),
            b"BT /F1 12 Tf 72 760 Td (original text) Tj ET".to_vec(),
        ));

        let mut font = lopdf::Dictionary::new();
        font.set("Type", "Font");
        font.set("Subtype", "Type1");
        font.set("BaseFont", "Helvetica");
        font.set("Encoding", "WinAnsiEncoding");
        let font_id = doc.add_object(lopdf::Object::Dictionary(font));

        let mut fonts = lopdf::Dictionary::new();
        fonts.set("F1", font_id);
        let font_dict_id = doc.add_object(lopdf::Object::Dictionary(fonts));

        let mut resources = lopdf::Dictionary::new();
        resources.set("Font", font_dict_id);

        let mut page = lopdf::Dictionary::new();
        page.set("Type", "Page");
        page.set("Parent", pages_id);
        page.set(
            "MediaBox",
            vec![
                lopdf::Object::Integer(0),
                lopdf::Object::Integer(0),
                lopdf::Object::Integer(595),
                lopdf::Object::Integer(842),
            ],
        );
        page.set("Resources", lopdf::Object::Dictionary(resources));
        page.set("Contents", content_id);
        let page_id = doc.add_object(lopdf::Object::Dictionary(page));

        let mut pages = lopdf::Dictionary::new();
        pages.set("Type", "Pages");
        pages.set("Kids", vec![lopdf::Object::Reference(page_id)]);
        pages.set("Count", 1i64);
        doc.objects
            .insert(pages_id, lopdf::Object::Dictionary(pages));
        let mut catalog = lopdf::Dictionary::new();
        catalog.set("Type", "Catalog");
        catalog.set("Pages", pages_id);
        let catalog_id = doc.add_object(lopdf::Object::Dictionary(catalog));
        doc.trailer.set("Root", catalog_id);
        doc.save(path).unwrap();
        (page_id, font_dict_id)
    }

    /// P1-1 item 3: an **indirect `/Font` dictionary** must be dereferenced and
    /// merged into — the existing `/F1` entry survives.
    #[tokio::test]
    async fn test_pdf_insert_text_keeps_indirect_font_dict() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("indirect-font.pdf");
        let (page_id, font_dict_id) = write_indirect_font_dict_pdf(&path);

        let mut op = params("pdf_insert_text", &path);
        op.new_string = Some("ADDED".to_string());
        let result = edit_pdf_complex(&path, &op, "pdf_insert_text", temp_dir.path());
        assert!(result.success, "{:?}", result.error);

        let doc = lopdf::Document::load(&path).unwrap();
        let page = doc.get_dictionary(page_id).unwrap();
        let resources = page
            .get(b"Resources")
            .and_then(lopdf::Object::as_dict)
            .expect("inline resources kept");
        assert!(
            matches!(resources.get(b"Font"), Ok(lopdf::Object::Reference(id)) if *id == font_dict_id),
            "the /Font reference must be preserved: {:?}",
            resources.get(b"Font")
        );
        let fonts = doc.get_dictionary(font_dict_id).expect("font dict kept");
        assert!(
            fonts.get(b"F1").is_ok(),
            "the original F1 entry must survive: {:?}",
            fonts.get(b"F1")
        );
        let (text, _) = crate::utils::office_extract::extract_pdf_text_with_stats(
            &std::fs::read(&path).unwrap(),
            None,
        )
        .expect("read back");
        assert!(text.contains("original text"), "got: {text}");
        assert!(text.contains("ADDED"), "got: {text}");
    }

    /// A one-page fixture with **no page-level `/Resources`** whose `/Pages`
    /// ancestor carries an **indirect** `/Resources` object (R3②: exercises the
    /// dereferencing branch of `inherited_resources`).
    #[tokio::test]
    async fn test_pdf_insert_text_materializes_inherited_indirect_resources() {
        let mut doc = lopdf::Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let content_id = doc.add_object(lopdf::Stream::new(
            lopdf::Dictionary::new(),
            b"BT /F1 12 Tf 72 760 Td (inherited text) Tj ET".to_vec(),
        ));
        let mut font = lopdf::Dictionary::new();
        font.set("Type", "Font");
        font.set("Subtype", "Type1");
        font.set("BaseFont", "Helvetica");
        font.set("Encoding", "WinAnsiEncoding");
        let font_id = doc.add_object(lopdf::Object::Dictionary(font));
        let mut fonts = lopdf::Dictionary::new();
        fonts.set("F1", font_id);
        let mut resources = lopdf::Dictionary::new();
        resources.set("Font", lopdf::Object::Dictionary(fonts));
        let resources_id = doc.add_object(lopdf::Object::Dictionary(resources));

        let mut page = lopdf::Dictionary::new();
        page.set("Type", "Page");
        page.set("Parent", pages_id);
        page.set(
            "MediaBox",
            vec![
                lopdf::Object::Integer(0),
                lopdf::Object::Integer(0),
                lopdf::Object::Integer(595),
                lopdf::Object::Integer(842),
            ],
        );
        page.set("Contents", content_id);
        let page_id = doc.add_object(lopdf::Object::Dictionary(page));

        let mut pages = lopdf::Dictionary::new();
        pages.set("Type", "Pages");
        pages.set("Kids", vec![lopdf::Object::Reference(page_id)]);
        pages.set("Count", 1i64);
        // The inheritable resource dictionary is an indirect object.
        pages.set("Resources", resources_id);
        doc.objects
            .insert(pages_id, lopdf::Object::Dictionary(pages));
        let mut catalog = lopdf::Dictionary::new();
        catalog.set("Type", "Catalog");
        catalog.set("Pages", pages_id);
        let catalog_id = doc.add_object(lopdf::Object::Dictionary(catalog));
        doc.trailer.set("Root", catalog_id);

        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("inherited.pdf");
        doc.save(&path).unwrap();

        let mut op = params("pdf_insert_text", &path);
        op.new_string = Some("ADDED".to_string());
        let result = edit_pdf_complex(&path, &op, "pdf_insert_text", temp_dir.path());
        assert!(result.success, "{:?}", result.error);

        let doc = lopdf::Document::load(&path).unwrap();
        let page = doc.get_dictionary(doc.get_pages()[&1]).unwrap();
        let resources = page
            .get(b"Resources")
            .and_then(lopdf::Object::as_dict)
            .expect("the inherited resources must be materialized on the page");
        let fonts = resources
            .get(b"Font")
            .and_then(lopdf::Object::as_dict)
            .expect("the inherited font dictionary must be preserved");
        assert!(
            matches!(fonts.get(b"F1"), Ok(lopdf::Object::Reference(id)) if *id == font_id),
            "the inherited F1 must be reused: {:?}",
            fonts.get(b"F1")
        );
        let (text, _) = crate::utils::office_extract::extract_pdf_text_with_stats(
            &std::fs::read(&path).unwrap(),
            None,
        )
        .expect("read back");
        assert!(text.contains("inherited text"), "got: {text}");
        assert!(text.contains("ADDED"), "got: {text}");
    }

    /// The content stream of a page (decoded) — used to probe the placement,
    /// font-size and colour operators (plan §4.3 C1 acceptance).
    fn page_content(doc: &lopdf::Document) -> String {
        let mut pages: Vec<u32> = doc.get_pages().keys().copied().collect();
        pages.sort();
        let data = doc.get_page_content(doc.get_pages()[&pages[0]]).unwrap();
        String::from_utf8_lossy(&data).to_string()
    }

    /// A one-page fixture whose page carries no `/Resources` at all (the
    /// "bare page" case of plan §4.3 C1).
    fn write_fontless_pdf(path: &Path) {
        let mut doc = lopdf::Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let content_id = doc.add_object(lopdf::Stream::new(
            lopdf::Dictionary::new(),
            b"BT /F1 12 Tf 72 700 Td (bare) Tj ET".to_vec(),
        ));
        let mut page = lopdf::Dictionary::new();
        page.set("Type", "Page");
        page.set("Parent", pages_id);
        page.set(
            "MediaBox",
            vec![
                lopdf::Object::Integer(0),
                lopdf::Object::Integer(0),
                lopdf::Object::Integer(595),
                lopdf::Object::Integer(842),
            ],
        );
        page.set("Contents", content_id);
        let page_id = doc.add_object(lopdf::Object::Dictionary(page));
        let mut pages = lopdf::Dictionary::new();
        pages.set("Type", "Pages");
        pages.set("Kids", vec![lopdf::Object::Reference(page_id)]);
        pages.set("Count", 1i64);
        doc.objects
            .insert(pages_id, lopdf::Object::Dictionary(pages));
        let mut catalog = lopdf::Dictionary::new();
        catalog.set("Type", "Catalog");
        catalog.set("Pages", pages_id);
        let catalog_id = doc.add_object(lopdf::Object::Dictionary(catalog));
        doc.trailer.set("Root", catalog_id);
        doc.save(path).unwrap();
    }

    /// C1: the parameters land in the content stream (`Tf`/`Td`/`rg`), multi-line
    /// text advances by 1.2 × font size, and the readback still works.
    #[tokio::test]
    async fn test_pdf_insert_text_placement_size_color_and_multiline() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("place.pdf");
        write_test_pdf(&path, &["body"]);

        let mut op = params("pdf_insert_text", &path);
        op.new_string = Some("Line one\nLine two".to_string());
        op.position_x = Some(100.0);
        op.position_y = Some(500.0);
        op.font_size = Some(10.0);
        op.color = Some("#FF0000".to_string());
        let result = edit_pdf_complex(&path, &op, "pdf_insert_text", temp_dir.path());
        assert!(result.success, "{:?}", result.error);
        let preview = result.preview.unwrap_or_default().join(" ");
        assert!(preview.contains("at (100, 500)"), "{preview}");

        let doc = lopdf::Document::load(&path).unwrap();
        let content = page_content(&doc);
        assert!(content.contains("/F1 10 Tf"), "{content}");
        assert!(content.contains("1 0 0 rg"), "{content}");
        assert!(content.contains("100 500 Td"), "{content}");
        assert!(content.contains("(Line one) Tj"), "{content}");
        assert!(content.contains("(Line two) Tj"), "{content}");
        assert!(content.contains("0 -12 Td"), "{content}"); // 1.2 × 10

        let data = std::fs::read(&path).unwrap();
        let (text, _) = crate::utils::office_extract::extract_pdf_text_with_stats(&data, None)
            .expect("output reads back");
        assert!(text.contains("Line one"), "got: {text}");
        assert!(text.contains("Line two"), "got: {text}");
    }

    /// C1: an invalid colour and a non-positive font size are rejected without
    /// touching the file (§2.1 field rule / §2.7).
    #[tokio::test]
    async fn test_pdf_insert_text_rejects_bad_color_and_size() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("bad.pdf");
        write_test_pdf(&path, &["body"]);
        let before = std::fs::read(&path).unwrap();

        let mut op = params("pdf_insert_text", &path);
        op.new_string = Some("text".to_string());
        op.color = Some("red".to_string());
        let result = edit_pdf_complex(&path, &op, "pdf_insert_text", temp_dir.path());
        assert!(!result.success);
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or("")
                .contains("Invalid color 'red': use \"RRGGBB\" or \"#RRGGBB\"."),
            "{:?}",
            result.error
        );

        let mut op = params("pdf_insert_text", &path);
        op.new_string = Some("text".to_string());
        op.font_size = Some(0.0);
        let result = edit_pdf_complex(&path, &op, "pdf_insert_text", temp_dir.path());
        assert!(!result.success);
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or("")
                .contains("'font_size' must be a positive number"),
            "{:?}",
            result.error
        );

        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    /// C1: a page without any font resource gets base-14 Helvetica registered
    /// (`/F1`) so the inserted text is addressable.
    #[tokio::test]
    async fn test_pdf_insert_text_registers_font_on_bare_page() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("bare.pdf");
        write_fontless_pdf(&path);

        let mut op = params("pdf_insert_text", &path);
        op.new_string = Some("HELLO".to_string());
        let result = edit_pdf_complex(&path, &op, "pdf_insert_text", temp_dir.path());
        assert!(result.success, "{:?}", result.error);

        let doc = lopdf::Document::load(&path).unwrap();
        let content = page_content(&doc);
        assert!(content.contains("/F1 12 Tf"), "{content}");
        let data = std::fs::read(&path).unwrap();
        let (text, _) = crate::utils::office_extract::extract_pdf_text_with_stats(&data, None)
            .expect("output reads back");
        assert!(text.contains("HELLO"), "got: {text}");
    }

    /// P3 (修正轮): CRLF input is normalized to LF, so no `\r` lands in the
    /// content stream (Latin path) or in the CID payload (embedded path).
    #[tokio::test]
    async fn test_pdf_insert_text_normalizes_crlf() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("crlf.pdf");
        write_test_pdf(&path, &["body"]);

        let mut op = params("pdf_insert_text", &path);
        op.new_string = Some("first\r\nsecond\rthird".to_string());
        let result = edit_pdf_complex(&path, &op, "pdf_insert_text", temp_dir.path());
        assert!(result.success, "{:?}", result.error);

        let doc = lopdf::Document::load(&path).unwrap();
        let content = page_content(&doc);
        assert!(content.contains("(first) Tj"), "{content}");
        assert!(content.contains("(second) Tj"), "{content}");
        assert!(content.contains("(third) Tj"), "{content}");
        assert!(
            !content.contains("\\015"),
            "no carriage return in the stream: {content}"
        );
    }

    /// C2 spike (plan §4.3): single Chinese character → whole string, embedded
    /// subset font, round-trip through our own reader; missing glyphs fail
    /// loudly instead of writing `.notdef`.
    #[tokio::test]
    async fn test_pdf_insert_text_chinese_embedded_subset_roundtrip() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let Some(font) = first_available_cjk_font() else {
            // R2: no CJK font on this machine — the loud-failure path is the
            // documented behaviour, so the test asserts exactly that.
            let path = temp_dir.path().join("nocjk.pdf");
            write_test_pdf(&path, &["body"]);
            let mut op = params("pdf_insert_text", &path);
            op.new_string = Some("中文".to_string());
            let result = edit_pdf_complex(&path, &op, "pdf_insert_text", temp_dir.path());
            assert!(!result.success);
            return;
        };

        // The `font_file` parameter is restricted to the working directory, so
        // the spike copies the detected system font next to the test documents.
        let font_in_dir = temp_dir.path().join("spike-font.ttf");
        if std::fs::copy(&font, &font_in_dir).is_err() {
            return;
        }
        let font_arg = font_in_dir.to_string_lossy().to_string();

        // --- spike step 1: one character --------------------------------------
        let path = temp_dir.path().join("cjk.pdf");
        write_test_pdf(&path, &["body"]);
        let base_len = std::fs::read(&path).unwrap().len();
        let mut op = params("pdf_insert_text", &path);
        op.new_string = Some("中".to_string());
        op.font_file = Some(font_arg.clone());
        let result = edit_pdf_complex(&path, &op, "pdf_insert_text", temp_dir.path());
        assert!(result.success, "{:?}", result.error);
        let preview = result.preview.unwrap_or_default().join(" ");
        assert!(preview.contains("using embedded font"), "{preview}");
        let one_len = std::fs::read(&path).unwrap().len();
        let data = std::fs::read(&path).unwrap();
        let (text, _) = crate::utils::office_extract::extract_pdf_text_with_stats(&data, None)
            .expect("output reads back");
        assert!(text.contains('中'), "single char readback: {text}");

        // --- spike step 2: a mixed whole string -------------------------------
        let mixed = "中文PDF插入测试 Mixed Latin 123";
        let path = temp_dir.path().join("mixed.pdf");
        write_test_pdf(&path, &["body"]);
        let mut op = params("pdf_insert_text", &path);
        op.new_string = Some(mixed.to_string());
        op.font_size = Some(14.0);
        op.font_file = Some(font_arg.clone());
        let result = edit_pdf_complex(&path, &op, "pdf_insert_text", temp_dir.path());
        assert!(result.success, "{:?}", result.error);
        let data = std::fs::read(&path).unwrap();
        let (text, _) = crate::utils::office_extract::extract_pdf_text_with_stats(&data, None)
            .expect("output reads back");
        assert!(text.contains(mixed), "mixed readback: {text}");

        // --- size deltas for 1/10/100 characters (plan R11) -------------------
        let mut sizes = Vec::new();
        for count in [1usize, 10, 100] {
            let path = temp_dir.path().join(format!("size-{count}.pdf"));
            write_test_pdf(&path, &["body"]);
            let base = std::fs::read(&path).unwrap().len();
            let text: String = "中".repeat(count);
            let mut op = params("pdf_insert_text", &path);
            op.new_string = Some(text);
            op.font_file = Some(font_arg.clone());
            let result = edit_pdf_complex(&path, &op, "pdf_insert_text", temp_dir.path());
            assert!(result.success, "{:?}", result.error);
            let after = std::fs::read(&path).unwrap().len();
            sizes.push((count, after - base));
        }
        // 子集字体只随"用到的字形数"增长：0 字形增量已停、100 字仍很小。
        assert!(sizes[0].1 > 0 && sizes[0].1 < 20_000, "{sizes:?}");
        assert!(sizes[2].1 < 30_000, "{sizes:?}");
        eprintln!(
            "C2 spike sizes: base={} one-char-delta={} sizes={:?}",
            base_len,
            one_len - base_len,
            sizes
        );
    }

    /// The missing-glyph path: a character the font has no glyph for aborts the
    /// insert instead of writing `.notdef` (plan §3.2).
    #[tokio::test]
    async fn test_pdf_insert_text_missing_glyph_fails_loudly() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("missing.pdf");
        write_test_pdf(&path, &["body"]);
        let before = std::fs::read(&path).unwrap();

        let mut op = params("pdf_insert_text", &path);
        op.new_string = Some("中\u{10FFFF}".to_string());
        let result = edit_pdf_complex(&path, &op, "pdf_insert_text", temp_dir.path());
        assert!(!result.success);
        let error = result.error.unwrap_or_default();
        assert!(
            error.contains("No usable font for character(s)") || error.contains("No CJK font"),
            "{error}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    /// `font_file` is restricted to the working directory (§2.1 scope rule).
    #[tokio::test]
    async fn test_pdf_insert_text_font_file_is_restricted() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let working_dir = temp_dir.path().join("sandbox");
        std::fs::create_dir_all(&working_dir).unwrap();
        let path = working_dir.join("restricted.pdf");
        write_test_pdf(&path, &["body"]);
        let outside_font = temp_dir.path().join("outside-font.ttf");
        std::fs::write(&outside_font, b"not a font").unwrap();

        let mut op = params("pdf_insert_text", &path);
        op.new_string = Some("中文".to_string());
        op.font_file = Some(outside_font.to_string_lossy().to_string());
        let result = edit_pdf_complex(&path, &op, "pdf_insert_text", &working_dir);
        assert!(!result.success);
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or("")
                .contains("is restricted to the working directory"),
            "{:?}",
            result.error
        );
    }

    /// C3 + P2-4: a replacement the page encoding cannot represent is now
    /// written with a supplementary font; when even that is impossible the call
    /// aborts with the offending characters listed and the file is
    /// byte-for-byte unchanged.
    #[tokio::test]
    async fn test_pdf_replace_text_unencodable_uses_the_fallback_or_aborts() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("replace-cjk.pdf");
        write_test_pdf(&path, &["alpha beta"]);

        // P2-4: CJK replacement text embeds a system-font subset when one is
        // available; otherwise the loud abort below is the documented outcome.
        let mut op = params("pdf_replace_text", &path);
        op.old_string = Some("alpha".to_string());
        op.new_string = Some("中文".to_string());
        op.page_index = Some(0);
        let result = edit_pdf_complex(&path, &op, "pdf_replace_text", temp_dir.path());
        if first_available_cjk_font().is_some() {
            assert!(result.success, "{:?}", result.error);
            let data = std::fs::read(&path).unwrap();
            let (text, _) =
                crate::utils::office_extract::extract_pdf_text_with_stats(&data, None).unwrap();
            assert!(text.contains("中文"), "read back: {text}");
            assert!(!text.contains("alpha"), "read back: {text}");
        } else {
            assert!(!result.success);
            let error = result.error.unwrap_or_default();
            assert!(error.contains("'中'") && error.contains("'文'"), "{error}");
        }

        // A replacement that neither WinAnsi nor the embedded subset can render
        // aborts loudly and leaves the file alone (C3 guarantee).
        let path = temp_dir.path().join("replace-impossible.pdf");
        write_test_pdf(&path, &["alpha beta"]);
        let before = std::fs::read(&path).unwrap();
        let mut op = params("pdf_replace_text", &path);
        op.old_string = Some("alpha".to_string());
        op.new_string = Some("中\u{10FFFF}".to_string());
        op.page_index = Some(0);
        let result = edit_pdf_complex(&path, &op, "pdf_replace_text", temp_dir.path());
        assert!(!result.success);
        let error = result.error.unwrap_or_default();
        assert!(error.contains("The file was left unchanged"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), before);

        // A WinAnsi-encodable replacement still goes through the plain path.
        let mut op = params("pdf_replace_text", &path);
        op.old_string = Some("alpha".to_string());
        op.new_string = Some("naïve".to_string());
        op.page_index = Some(0);
        let result = edit_pdf_complex(&path, &op, "pdf_replace_text", temp_dir.path());
        assert!(result.success, "{:?}", result.error);
    }

    // ========================================================================
    // fullfix RUN-2B regression tests (P1-1 / P1-3 / P2-3 / P2-4)
    // ========================================================================

    fn load(path: &Path) -> lopdf::Document {
        lopdf::Document::load(path).expect("load PDF")
    }

    /// Text of every page in document order.
    fn all_texts(doc: &lopdf::Document) -> Vec<String> {
        let mut page_numbers: Vec<u32> = doc.get_pages().keys().copied().collect();
        page_numbers.sort();
        page_numbers
            .iter()
            .map(|page| doc.extract_text(&[*page]).unwrap_or_default().trim().to_string())
            .collect()
    }

    /// A tiny PNG written by the `image` crate (P1-1 fixture).
    fn write_test_png(path: &Path, width: u32, height: u32) {
        let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            width,
            height,
            image::Rgb([200, 30, 30]),
        ));
        image.save(path).expect("save test PNG");
    }

    fn is_image_xobject(object: &lopdf::Object) -> bool {
        object
            .as_stream()
            .ok()
            .and_then(|stream| stream.dict.get(b"Subtype").ok())
            .and_then(|subtype| subtype.as_name().ok())
            .is_some_and(|name| name == b"Image")
    }

    /// P1-1: the acceptance run failed every `pdf_insert_image` with
    /// `object has wrong type; expected type Real but found type Integer`
    /// because `/MediaBox` corners were read with `as_f32`. Integer boxes (the
    /// shape every plain writer emits, including this fixture and pdfrs) must
    /// work, and the page must gain a real image XObject.
    #[test]
    fn p1_1_insert_image_accepts_an_integer_media_box() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("image.pdf");
        write_test_pdf(&path, &["body"]);
        let png = temp_dir.path().join("dot.png");
        write_test_png(&png, 12, 12);

        // The fixture stores the box as integers — assert the regression cause.
        let fixture = load(&path);
        let page_id = *fixture.get_pages().values().next().unwrap();
        let media_box = fixture
            .get_dictionary(page_id)
            .unwrap()
            .get(b"MediaBox")
            .unwrap()
            .as_array()
            .unwrap()
            .clone();
        assert!(matches!(media_box[2], lopdf::Object::Integer(_)), "{media_box:?}");

        let mut op = params("pdf_insert_image", &path);
        op.image_path = Some(png.to_string_lossy().to_string());
        op.page_index = Some(0);
        let result = edit_pdf_complex(&path, &op, "pdf_insert_image", temp_dir.path());
        assert!(result.success, "{:?}", result.error);

        let doc = load(&path);
        assert_eq!(doc.get_pages().len(), 1, "the page count must not change");
        let images: Vec<&lopdf::Object> = doc
            .objects
            .values()
            .filter(|object| is_image_xobject(object))
            .collect();
        assert_eq!(images.len(), 1, "the image XObject must exist");
        let width = images[0]
            .as_stream()
            .unwrap()
            .dict
            .get(b"Width")
            .and_then(lopdf::Object::as_i64)
            .unwrap();
        assert_eq!(width, 12);
        let page_id = *doc.get_pages().values().next().unwrap();
        let content = String::from_utf8_lossy(&doc.get_page_content(page_id).unwrap()).to_string();
        assert!(content.contains(" Do"), "the content must draw the image: {content}");
        // The fixture is 595x842 with a 36pt margin, so the drawn image is
        // 523x523: the matrix proves the INTEGER /MediaBox was actually read.
        assert!(
            content.contains("523 0 0 523"),
            "the drawing matrix must use a page-sized box: {content}"
        );
    }

    /// P1-3: `path` is the base document — its pages stay and `merge_paths` are
    /// appended (2 + 1 = 3 pages, base first). The previous implementation
    /// replaced the target file with the sources only.
    #[test]
    fn p1_3_merge_appends_sources_after_the_base_document() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let base = temp_dir.path().join("base.pdf");
        let one = temp_dir.path().join("one.pdf");
        let two = temp_dir.path().join("two.pdf");
        write_test_pdf(&base, &["A", "B"]);
        write_test_pdf(&one, &["C"]);
        write_test_pdf(&two, &["D"]);

        let mut op = params("pdf_merge", &base);
        op.merge_paths = Some(vec![one.to_string_lossy().to_string()]);
        let result = edit_pdf_complex(&base, &op, "pdf_merge", temp_dir.path());
        assert!(result.success, "{:?}", result.error);
        let doc = load(&base);
        assert_eq!(doc.get_pages().len(), 3, "base pages must be kept");
        assert_eq!(all_texts(&doc), vec!["A", "B", "C"]);
        let preview = result.preview.unwrap_or_default().join(" ");
        assert!(preview.contains("2 kept from the base + 1 appended"), "{preview}");

        // Two sources are appended in the order they are given.
        let mut op = params("pdf_merge", &base);
        op.merge_paths = Some(vec![
            two.to_string_lossy().to_string(),
            one.to_string_lossy().to_string(),
        ]);
        let result = edit_pdf_complex(&base, &op, "pdf_merge", temp_dir.path());
        assert!(result.success, "{:?}", result.error);
        let doc = load(&base);
        assert_eq!(all_texts(&doc), vec!["A", "B", "C", "D", "C"]);

        // A missing base is refused loudly instead of silently creating a file.
        let missing = temp_dir.path().join("missing.pdf");
        let mut op = params("pdf_merge", &missing);
        op.merge_paths = Some(vec![one.to_string_lossy().to_string()]);
        let result = edit_pdf_complex(&missing, &op, "pdf_merge", temp_dir.path());
        assert!(!result.success);
        assert!(
            result.error.unwrap_or_default().contains("Merge base"),
            "the missing base must be named"
        );
        assert!(!missing.exists(), "no file may be created for a missing base");
    }

    /// P2-3: deleting the only page (single form or the whole set in the
    /// multi-page form) leaves a zero-page PDF; it is refused with the original
    /// file byte-for-byte unchanged.
    #[test]
    fn p2_3_deleting_every_page_is_refused() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let single = temp_dir.path().join("single.pdf");
        write_test_pdf(&single, &["only"]);
        let before = std::fs::read(&single).unwrap();

        let mut op = params("pdf_delete_page", &single);
        op.page_index = Some(0);
        let result = edit_pdf_complex(&single, &op, "pdf_delete_page", temp_dir.path());
        assert!(!result.success);
        assert!(
            result
                .error
                .unwrap_or_default()
                .contains("Refusing to delete the only page"),
            "the last page must be protected"
        );
        assert_eq!(std::fs::read(&single).unwrap(), before);

        let pair = temp_dir.path().join("pair.pdf");
        write_test_pdf(&pair, &["x", "y"]);
        let before = std::fs::read(&pair).unwrap();
        let mut op = params("pdf_delete_page", &pair);
        op.page_indices = Some(vec![0, 1]);
        let result = edit_pdf_complex(&pair, &op, "pdf_delete_page", temp_dir.path());
        assert!(!result.success);
        assert!(
            result
                .error
                .unwrap_or_default()
                .contains("Refusing to delete every page"),
            "deleting all pages must be refused"
        );
        assert_eq!(std::fs::read(&pair).unwrap(), before);
        assert_eq!(load(&pair).get_pages().len(), 2);
    }

    /// A page whose text runs are set in an embedded TrueType subset covering
    /// exactly `runs` — the shape of a pdfrs-created document (a subset only
    /// maps the glyphs already used, so a replacement needing new glyphs takes
    /// the P2-4 fallback). Built with the crate's own font machinery.
    ///
    /// `extra_winansi` registers one more simple font resource
    /// `(resource_name, base_font)` on the page (the N-2 reuse case).
    /// `None` = no usable system font on this machine.
    fn write_subset_runs_fixture(
        path: &Path,
        runs: &[&str],
        extra_winansi: Option<(&str, &str)>,
    ) -> Option<String> {
        let (font_bytes, index) = crate::utils::pdf_font::load_font(None).ok()?;

        let mut doc = lopdf::Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let mut page = lopdf::Dictionary::new();
        page.set("Type", "Page");
        page.set("Parent", pages_id);
        page.set(
            "MediaBox",
            lopdf::Object::Array(vec![
                lopdf::Object::Integer(0),
                lopdf::Object::Integer(0),
                lopdf::Object::Integer(612),
                lopdf::Object::Integer(792),
            ]),
        );
        page.set("Resources", lopdf::Object::Dictionary(lopdf::Dictionary::new()));
        let page_id = doc.add_object(lopdf::Object::Dictionary(page));

        let coverage = runs.join(" ");
        let embed = crate::utils::pdf_font::embed_subset(&mut doc, &font_bytes, index, &coverage)
            .expect("embed the fixture subset");
        let name = crate::utils::pdf_font::add_font_to_page(&mut doc, page_id, &embed)
            .expect("register the fixture font");

        if let Some((resource, base_font)) = extra_winansi {
            let mut font = lopdf::Dictionary::new();
            font.set("Type", "Font");
            font.set("Subtype", "Type1");
            font.set("BaseFont", base_font);
            font.set("Encoding", "WinAnsiEncoding");
            let font_id = doc.add_object(lopdf::Object::Dictionary(font));
            doc.get_dictionary_mut(page_id)
                .expect("page dict")
                .get_mut(b"Resources")
                .ok()
                .and_then(|object| object.as_dict_mut().ok())
                .expect("page resources")
                .get_mut(b"Font")
                .ok()
                .and_then(|object| object.as_dict_mut().ok())
                .expect("page fonts")
                .set(resource.as_bytes().to_vec(), font_id);
        }

        let mut content = String::from("BT\n");
        for (index, run) in runs.iter().enumerate() {
            let payload: String = crate::utils::pdf_font::encode_glyph_ids(&embed, run)
                .iter()
                .map(|byte| format!("{:02X}", byte))
                .collect();
            let move_to = if index == 0 { "72 700 Td" } else { "0 -20 Td" };
            content.push_str(&format!(
                "{} /{} 12 Tf <{}> Tj\n",
                move_to,
                String::from_utf8_lossy(&name),
                payload
            ));
        }
        content.push_str("ET");
        let content_id = doc.add_object(lopdf::Stream::new(
            lopdf::Dictionary::new(),
            content.into_bytes(),
        ));
        doc.get_dictionary_mut(page_id)
            .expect("page dict")
            .set("Contents", content_id);

        let mut pages = lopdf::Dictionary::new();
        pages.set("Type", "Pages");
        pages.set(
            "Kids",
            lopdf::Object::Array(vec![lopdf::Object::Reference(page_id)]),
        );
        pages.set("Count", 1i64);
        doc.objects
            .insert(pages_id, lopdf::Object::Dictionary(pages));

        let mut catalog = lopdf::Dictionary::new();
        catalog.set("Type", "Catalog");
        catalog.set("Pages", pages_id);
        let catalog_id = doc.add_object(lopdf::Object::Dictionary(catalog));
        doc.trailer.set("Root", catalog_id);
        doc.save(path).unwrap();
        Some(embed.postscript_name.clone())
    }

    /// The single-run fixture of the P2-4 tests.
    fn write_subset_font_fixture(path: &Path) -> Option<String> {
        write_subset_runs_fixture(path, &["hello world"], None)
    }

    /// P2-4: the page font cannot encode `HELLO WORLD` (its subset only maps
    /// the glyphs already used), so the matching run is rewritten with a
    /// supplementary font instead of refusing the call — and the rest of the
    /// page keeps the original font.
    #[test]
    fn p2_4_replace_text_uses_a_supplementary_font() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("subset.pdf");
        if write_subset_font_fixture(&path).is_none() {
            // No system font to subset: the fallback has to fail loudly and
            // leave the file untouched.
            let path = temp_dir.path().join("nofont.pdf");
            write_test_pdf(&path, &["hello world"]);
            let before = std::fs::read(&path).unwrap();
            let mut op = params("pdf_replace_text", &path);
            op.old_string = Some("hello world".to_string());
            op.new_string = Some("你好".to_string());
            let result = edit_pdf_complex(&path, &op, "pdf_replace_text", temp_dir.path());
            assert!(!result.success);
            assert_eq!(std::fs::read(&path).unwrap(), before);
            return;
        }
        let before = std::fs::read(&path).unwrap();
        assert!(
            all_texts(&load(&path))[0].contains("hello world"),
            "fixture text"
        );

        let mut op = params("pdf_replace_text", &path);
        op.old_string = Some("hello world".to_string());
        op.new_string = Some("HELLO WORLD".to_string());
        op.page_index = Some(0);
        let result = edit_pdf_complex(&path, &op, "pdf_replace_text", temp_dir.path());
        assert!(result.success, "{:?}", result.error);
        assert!(result.preview.clone().unwrap_or_default().join(" ").contains("supplementary")
            || result
                .preview
                .clone()
                .unwrap_or_default()
                .join(" ")
                .contains("rewritten with"));

        let doc = load(&path);
        assert_ne!(std::fs::read(&path).unwrap(), before);
        let text = all_texts(&doc)[0].clone();
        assert!(text.contains("HELLO WORLD"), "read back: {text}");
        assert!(!text.contains("hello world"), "read back: {text}");

        // Two fonts on the page: the subset and the supplementary WinAnsi font.
        let page_id = *doc.get_pages().values().next().unwrap();
        let fonts = doc.get_page_fonts(page_id).unwrap();
        assert_eq!(fonts.len(), 2, "the page must carry both fonts");
        // The original run's font is switched back to after the replacement.
        let content = String::from_utf8_lossy(&doc.get_page_content(page_id).unwrap()).to_string();
        assert!(content.contains("/F1 12 Tf"), "{content}");
        assert!(content.matches(" Tf").count() >= 3, "{content}");
    }

    /// The first detected system CJK font (used to drive the C2 spike).
    fn first_available_cjk_font() -> Option<std::path::PathBuf> {
        crate::utils::pdf_font::detect_system_font()
            .ok()
            .map(|(path, _)| path)
    }

    // ========================================================================
    // fullfix RUN-5 regression tests (N-1 / N-2)
    // ========================================================================

    /// N-1: `rewrite_text_runs` used to emit a run without a match twice — once
    /// by the accumulator flush at the end of `rewrite_operation` and once by
    /// the caller pushing the original operation. The function contract pins
    /// the count instead: only the matched operation is rewritten, every other
    /// operation is returned by the caller exactly once.
    #[test]
    fn n_1_unmatched_runs_are_emitted_once() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("runs.pdf");
        if write_subset_runs_fixture(&path, &["Hello", "hello world", "1"], None).is_none() {
            return; // no usable system font: the fixture cannot be built
        }

        let doc = load(&path);
        let page_id = *doc.get_pages().values().next().unwrap();
        let fonts = doc.get_page_fonts(page_id).unwrap();
        let encodings: BTreeMap<Vec<u8>, lopdf::Encoding<'_>> = fonts
            .into_iter()
            .filter_map(|(name, font)| {
                font.get_font_encoding(&doc)
                    .ok()
                    .map(|encoding| (name, encoding))
            })
            .collect();
        let content =
            lopdf::content::Content::decode(&doc.get_page_content(page_id).unwrap()).unwrap();
        let shown = |operations: &[lopdf::content::Operation]| {
            operations
                .iter()
                .filter(|operation| operation.operator == "Tj")
                .count()
        };
        assert_eq!(shown(&content.operations), 3, "fixture: one Tj per run");

        let (operations, hits) = rewrite_text_runs(
            content.operations,
            &encodings,
            "hello world",
            &FallbackPayload::Literal(b"HELLO WORLD".to_vec()),
            b"F1",
        )
        .expect("rewrite the runs");
        assert_eq!(hits, 1, "only the body run carries the match");
        assert_eq!(
            shown(&operations),
            3,
            "the two unmatched runs must be passed through once each"
        );
        let encoded = lopdf::content::Content { operations }.encode().unwrap();
        let encoded = String::from_utf8_lossy(&encoded).to_string();
        assert_eq!(encoded.matches("(HELLO WORLD) Tj").count(), 1, "{encoded}");
    }

    /// F (RUN-5 leftover ②): the `old_font == new_font` guard used to abort on
    /// *any* run whose font equals the supplementary font, even one without the
    /// needle (a misleading "already the font of the matched run" for a call
    /// that had no match at all). Only a matching run aborts now.
    #[test]
    fn f_supplementary_font_run_without_a_match_is_passed_through() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("runs.pdf");
        let _keep = match write_subset_runs_fixture(&path, &["Hello", "hello world", "1"], None) {
            Some(fixture) => fixture,
            None => return, // no usable system font: the fixture cannot be built
        };

        let doc = load(&path);
        let page_id = *doc.get_pages().values().next().unwrap();
        let encodings: BTreeMap<Vec<u8>, lopdf::Encoding<'_>> = doc
            .get_page_fonts(page_id)
            .unwrap()
            .into_iter()
            .filter_map(|(name, font)| {
                font.get_font_encoding(&doc)
                    .ok()
                    .map(|encoding| (name, encoding))
            })
            .collect();
        let content =
            lopdf::content::Content::decode(&doc.get_page_content(page_id).unwrap()).unwrap();
        let payload = FallbackPayload::Literal(b"HELLO WORLD".to_vec());
        // The font the fixture's runs actually use (a subset font the page
        // cannot re-encode "HELLO WORLD" with) — the supplementary font of a
        // fallback that has nothing left to switch to.
        let run_font = content
            .operations
            .iter()
            .find(|operation| operation.operator == "Tf")
            .and_then(|operation| operation.operands.first())
            .and_then(|operand| operand.as_name().ok())
            .map(<[u8]>::to_vec)
            .expect("fixture: the runs switch font");

        // No run carries the needle while every run uses the supplementary
        // font: the call succeeds and every run is passed through untouched.
        let (operations, hits) = rewrite_text_runs(
            content.operations.clone(),
            &encodings,
            "needle-that-is-nowhere",
            &payload,
            &run_font,
        )
        .expect("a call without a match must not abort");
        assert_eq!(hits, 0);
        assert_eq!(operations.len(), content.operations.len());

        // A run that really carries the needle still aborts loudly (the page
        // font is the supplementary font, so there is nothing to switch to).
        let error =
            rewrite_text_runs(content.operations, &encodings, "hello world", &payload, &run_font)
                .expect_err("a matched run in the supplementary font still fails");
        assert!(
            error.contains("already the font of the matched run"),
            "{error}"
        );
    }

    /// N-1 end-to-end: the acceptance run saw `HelloHello` / `11` because every
    /// unmatched run of the page was written twice. With a title run and a
    /// footer run around the matched body run, the rewritten content stream and
    /// the read-back text must each carry one copy of every run.
    #[test]
    fn n_1_fallback_rewrites_each_run_once() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("runs.pdf");
        if write_subset_runs_fixture(&path, &["Hello", "hello world", "1"], None).is_none() {
            return; // no usable system font: the fixture cannot be built
        }
        let fixture_text = all_texts(&load(&path))[0].clone();
        assert!(fixture_text.contains("Hello"), "{fixture_text}");
        assert!(fixture_text.contains("hello world"), "{fixture_text}");

        let mut op = params("pdf_replace_text", &path);
        op.old_string = Some("hello world".to_string());
        op.new_string = Some("HELLO WORLD".to_string());
        op.page_index = Some(0);
        let result = edit_pdf_complex(&path, &op, "pdf_replace_text", temp_dir.path());
        assert!(result.success, "{:?}", result.error);
        let preview = result.preview.clone().unwrap_or_default().join(" ");
        assert!(preview.contains("Replaced 1 occurrence(s)"), "{preview}");

        let doc = load(&path);
        let page_id = *doc.get_pages().values().next().unwrap();
        let content = String::from_utf8_lossy(&doc.get_page_content(page_id).unwrap()).to_string();
        assert_eq!(
            content.split_whitespace().filter(|token| *token == "Tj").count(),
            3,
            "one Tj per run in the rewritten stream:\n{content}"
        );

        let text = all_texts(&doc)[0].clone();
        assert_eq!(text.matches("Hello").count(), 1, "title duplicated: {text}");
        assert_eq!(text.matches("HELLO WORLD").count(), 1, "{text}");
        assert_eq!(text.matches('1').count(), 1, "footer duplicated: {text}");
        assert!(!text.contains("hello world"), "{text}");
    }

    /// N-1 (CJK branch): the non-Latin fallback goes through the same
    /// `rewrite_text_runs`, so `hello world -> 你好世界` duplicated the
    /// unmatched runs too (acceptance M11c).
    #[test]
    fn n_1_cjk_fallback_rewrites_each_run_once() {
        if first_available_cjk_font().is_none() {
            return; // no system CJK font: the CJK fallback cannot run here
        }
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("runs-cjk.pdf");
        if write_subset_runs_fixture(&path, &["Hello", "hello world", "1"], None).is_none() {
            return; // no usable system font: the fixture cannot be built
        }

        let mut op = params("pdf_replace_text", &path);
        op.old_string = Some("hello world".to_string());
        op.new_string = Some("你好世界".to_string());
        op.page_index = Some(0);
        let result = edit_pdf_complex(&path, &op, "pdf_replace_text", temp_dir.path());
        assert!(result.success, "{:?}", result.error);
        let preview = result.preview.clone().unwrap_or_default().join(" ");
        assert!(preview.contains("Replaced 1 occurrence(s)"), "{preview}");

        let doc = load(&path);
        let page_id = *doc.get_pages().values().next().unwrap();
        let content = String::from_utf8_lossy(&doc.get_page_content(page_id).unwrap()).to_string();
        assert_eq!(
            content.split_whitespace().filter(|token| *token == "Tj").count(),
            3,
            "one Tj per run in the rewritten stream:\n{content}"
        );

        let text = all_texts(&doc)[0].clone();
        assert_eq!(text.matches("Hello").count(), 1, "title duplicated: {text}");
        assert_eq!(text.matches("你好世界").count(), 1, "{text}");
        assert_eq!(text.matches('1').count(), 1, "footer duplicated: {text}");
    }

    /// N-2: the fallback preview named a fixed `Helvetica` even when the
    /// replacement went into a reused WinAnsi font resource (`Courier` here).
    /// It must report the font that really renders the text.
    #[test]
    fn n_2_fallback_preview_names_the_reused_font() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("reuse.pdf");
        if write_subset_runs_fixture(&path, &["hello world"], Some(("Courier", "Courier"))).is_none()
        {
            return; // no usable system font: the fixture cannot be built
        }

        let mut op = params("pdf_replace_text", &path);
        op.old_string = Some("hello world".to_string());
        op.new_string = Some("HELLO WORLD".to_string());
        op.page_index = Some(0);
        let result = edit_pdf_complex(&path, &op, "pdf_replace_text", temp_dir.path());
        assert!(result.success, "{:?}", result.error);
        let preview = result.preview.clone().unwrap_or_default().join(" ");
        assert!(preview.contains("rewritten with 'Courier'"), "{preview}");
        assert!(!preview.contains("Helvetica"), "{preview}");

        let doc = load(&path);
        let page_id = *doc.get_pages().values().next().unwrap();
        let content = String::from_utf8_lossy(&doc.get_page_content(page_id).unwrap()).to_string();
        assert!(content.contains("/Courier 12 Tf"), "{content}");
        assert!(!content.contains("/F1 12 Tf"), "{content}");
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct OfficeDocStats {
    pub pages: Option<usize>,
    pub words: Option<usize>,
    pub characters: Option<usize>,
    pub images: Option<usize>,
    pub sheets: Option<usize>,
}

pub fn get_office_document_stats(data: &[u8], ext: &str) -> OfficeDocStats {
    match ext.to_lowercase().as_str() {
        "docx" => OfficeDocStats {
            pages: None,
            words: Some(count_docx_words(data)),
            characters: Some(count_docx_chars(data)),
            images: Some(count_docx_images(data)),
            sheets: None,
        },
        "pptx" => {
            let (chars, imgs, slides) = count_pptx_stats(data);
            OfficeDocStats {
                pages: Some(slides),
                words: None,
                characters: Some(chars),
                images: Some(imgs),
                sheets: None,
            }
        }
        "xlsx" | "xls" => {
            let (chars, sheets) = count_xlsx_chars(data).unwrap_or((0, 0));
            OfficeDocStats {
                pages: None,
                words: None,
                characters: Some(chars),
                images: None,
                sheets: Some(sheets),
            }
        }
        "pdf" => {
            let (pages, images) = count_pdf_stats(data);
            OfficeDocStats {
                pages: Some(pages),
                words: None,
                characters: None,
                images: Some(images),
                sheets: None,
            }
        }
        "ipynb" => OfficeDocStats {
            pages: None,
            words: None,
            characters: Some(
                crate::utils::office_extract::extract_ipynb_text(data)
                    .map(|t| t.len())
                    .unwrap_or(0),
            ),
            images: None,
            sheets: None,
        },
        _ => OfficeDocStats {
            pages: None,
            words: None,
            characters: None,
            images: None,
            sheets: None,
        },
    }
}

pub fn count_docx_chars(data: &[u8]) -> usize {
    match crate::utils::office_extract::extract_docx_text(data) {
        Ok(text) => text.chars().count(),
        Err(_) => 0,
    }
}

/// D14: the word count of a DOCX.
///
/// `docProps/app.xml` is optional in OOXML and the generator writes it empty
/// (`<Properties/>`), so `Words`/`Pages` there are never populated for
/// tool-produced documents. The count is therefore taken from the extracted
/// text — the same source [`count_docx_chars`] uses — and a token only counts
/// when it carries an alphanumeric character, so markdown markers (`##`, `-`,
/// `---`, table pipes) do not inflate it. A CJK run without spaces counts as
/// one token, exactly like the whitespace tokenisation it is.
pub fn count_docx_words(data: &[u8]) -> usize {
    match crate::utils::office_extract::extract_docx_text(data) {
        Ok(text) => text
            .split_whitespace()
            .filter(|token| token.chars().any(char::is_alphanumeric))
            .count(),
        Err(_) => 0,
    }
}

pub fn count_docx_images(data: &[u8]) -> usize {
    use docx_rs::*;

    match read_docx(data) {
        Ok(docx) => docx.images.len(),
        Err(_) => 0,
    }
}

pub fn count_pptx_chars(data: &[u8]) -> (usize, usize, usize) {
    match crate::utils::office_extract::extract_pptx_text(data) {
        Ok(text) => {
            let chars = text.chars().count();
            let slide_count = text.matches("## Slide").count();
            (chars, 0, slide_count)
        }
        Err(_) => (0, 0, 0),
    }
}

pub fn count_pptx_stats(data: &[u8]) -> (usize, usize, usize) {
    let (chars, _, slides) = count_pptx_chars(data);
    let images = count_pptx_images(data);
    (chars, images, slides)
}

fn count_pptx_images(data: &[u8]) -> usize {
    let cursor = std::io::Cursor::new(data);
    let mut archive = match zip::ZipArchive::new(cursor) {
        Ok(a) => a,
        Err(_) => return 0,
    };

    let mut count = 0;
    for i in 0..archive.len() {
        if let Ok(file) = archive.by_index(i) {
            let name = file.name();
            // D15: media files only. Counting `ppt/slides/_rels/` too made the
            // number meaningless (11 for a single-picture deck) and disagreed
            // with `read_mode=images`; directory entries are not images either.
            if file.is_dir() {
                continue;
            }
            if name.starts_with("ppt/media/") {
                count += 1;
            }
        }
    }
    count
}

pub fn count_xlsx_chars(data: &[u8]) -> Result<(usize, usize), String> {
    let text = crate::utils::office_extract::extract_xlsx_text(data, None)?;
    let chars = text.chars().count();
    let sheets = text.matches("## ").count();
    Ok((chars, sheets))
}

fn count_pdf_stats(data: &[u8]) -> (usize, usize) {
    let pages = count_pdf_pages(data);
    let images = count_pdf_images(data);
    (pages, images)
}

fn count_pdf_pages(data: &[u8]) -> usize {
    use lopdf::Document;
    use std::io::Cursor;

    let cursor = Cursor::new(data);
    match Document::load_from(cursor) {
        Ok(doc) => doc.get_pages().len(),
        Err(_) => 0,
    }
}

fn count_pdf_images(data: &[u8]) -> usize {
    use lopdf::Document;
    use std::io::Cursor;

    let cursor = Cursor::new(data);
    let doc = match Document::load_from(cursor) {
        Ok(d) => d,
        Err(_) => return 0,
    };

    let pages = doc.get_pages();
    let mut total = 0;
    for page_id in pages.values() {
        if let Ok(images) = doc.get_page_images(*page_id) {
            total += images.len();
        }
    }
    total
}

pub fn count_xlsx_sheets(data: &[u8]) -> Result<usize, String> {
    use calamine::{open_workbook_auto_from_rs, Reader};

    let cursor = std::io::Cursor::new(data);
    let wb = open_workbook_auto_from_rs(cursor).map_err(|e| format!("XLSX parse error: {}", e))?;
    Ok(wb.sheet_names().len())
}

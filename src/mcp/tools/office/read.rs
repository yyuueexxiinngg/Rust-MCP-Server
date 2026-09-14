use crate::mcp::tools::office::OfficeParams;
use crate::mcp::tools::read::{err_result, text_result, ReadResult};
use crate::tool_err;
use crate::utils::file_utils::{
    check_file_size, format_file_size, get_file_extension, resolve_read_path, strip_unc_prefix,
};
use crate::utils::image_utils::{
    detect_mime_from_bytes, normalize_to_provider_mime, MEDIA_IMAGE_MAX_BYTES,
};
use crate::utils::office_converter as converter;
use crate::utils::office_extract::{
    extract_docx_comments, extract_docx_outline, extract_docx_paragraphs,
    extract_office_properties, outline_preview, slide_texts, OfficePropertiesView,
    OutlineParagraph, OUTLINE_MAX_ENTRIES,
};
use crate::utils::office_utils::{
    extract_docx_images, extract_docx_markdown, extract_docx_with_images, extract_pdf_info,
    extract_pdf_page_text, extract_pdf_text_with_stats, extract_text_from_bytes, OfficeFormat,
};
use crate::utils::pdfium::PdfRenderMethod;
use crate::utils::temp::TempImageDir;
use base64::Engine;
use ppt_rs::oxml::slide::SlideParser;
use ppt_rs::oxml::xmlchemy::{XmlElement, XmlParser};
use std::path::Path;
use std::sync::OnceLock;

use super::{pptx_content, pptx_package};

pub(crate) const MAX_OFFICE_UNCOMPRESSED_SIZE: u64 = 500 * 1024 * 1024; // 500 MB

pub(crate) fn check_office_uncompressed_size(
    path: &Path,
    max_uncompressed: u64,
) -> Result<(), String> {
    let file = std::fs::File::open(path)
        .map_err(|e| tool_err!("open file for uncompressed size check", e))?;
    let archive = zip::read::ZipArchive::new(file).map_err(|e| tool_err!("read ZIP archive", e))?;
    if let Some(total) = archive.decompressed_size() {
        if total > u128::from(max_uncompressed) {
            return Err(format!(
                "Office file uncompressed size ({}) exceeds maximum allowed ({}). \
                 The file may contain a ZIP bomb or extremely large content.",
                crate::utils::file_utils::format_file_size(total as u64),
                crate::utils::file_utils::format_file_size(max_uncompressed)
            ));
        }
    }
    Ok(())
}

/// Build the MCP content for one rendered page/slide image, degrading to a
/// text notice when the image exceeds the single-image delivery limit.
fn rendered_image_content(
    label: &str,
    data: &[u8],
    mime: &str,
    dpi: u32,
) -> rmcp::model::ContentBlock {
    if data.len() as u64 > MEDIA_IMAGE_MAX_BYTES {
        rmcp::model::ContentBlock::text(format!(
            "[{} rendered too large: {} (limit {}); lower image_dpi (currently {}) to fit client limits]",
            label,
            format_file_size(data.len() as u64),
            format_file_size(MEDIA_IMAGE_MAX_BYTES),
            dpi
        ))
    } else {
        let b64 = base64::engine::general_purpose::STANDARD.encode(data);
        rmcp::model::ContentBlock::image(b64, mime.to_string())
    }
}

/// Join the distinct delivered image MIME types for meta reporting.
fn delivered_format_label(formats: &std::collections::BTreeSet<String>) -> Option<String> {
    if formats.is_empty() {
        None
    } else {
        Some(formats.iter().cloned().collect::<Vec<_>>().join("+"))
    }
}

static SOFFICE_PATH: OnceLock<Option<String>> = OnceLock::new();

fn get_soffice() -> Option<&'static str> {
    SOFFICE_PATH
        .get_or_init(converter::find_libreoffice)
        .as_deref()
}

/// Error text of a PDF read failure: the fixed encryption texts pass through
/// verbatim (plan §2.5), everything else keeps its historical wrapping.
fn pdf_read_error(prefix: &str, error: &crate::utils::office_extract::PdfLoadError) -> String {
    if error.is_encryption() {
        error.message()
    } else {
        format!("{}: {}", prefix, error.message())
    }
}

pub(crate) async fn read_pdf_text(
    path_ref: &Path,
    _original_path: &str,
    password: Option<&str>,
    page_index: Option<usize>,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    tracing::info!(path = %path_ref.display(), mode = "pdf_text", "Processing PDF document");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    check_file_size(path_ref).await?;
    let data = tokio::fs::read(path_ref)
        .await
        .map_err(|e| tool_err!(format!("read PDF file '{}'", _original_path), e))?;
    // P3-1 (RUN-2B): `page_index` selects one page of the text instead of
    // being accepted and ignored.
    let extracted = match page_index {
        Some(index) => extract_pdf_page_text(&data, password, index),
        None => extract_pdf_text_with_stats(&data, password),
    };
    match extracted {
        Ok((text, page_count)) => {
            let result = ReadResult {
                path: canonical_display,
                success: true,
                error: None,
                content: Some(text),
                lines_displayed: None,
                total_lines: None,
                truncated: None,
                format: Some("pdf_text".to_string()),
                page_count: Some(page_count),
                page_index,
            };
            let json = serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?;
            Ok(vec![rmcp::model::ContentBlock::text(json)])
        }
        Err(error) => {
            let result = ReadResult {
                path: canonical_display,
                success: false,
                error: Some(pdf_read_error("PDF text extraction failed", &error)),
                content: None,
                lines_displayed: None,
                total_lines: None,
                truncated: None,
                format: Some("pdf_text".to_string()),
                page_count: None,
                page_index,
            };
            let json = serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?;
            Ok(vec![rmcp::model::ContentBlock::text(json)])
        }
    }
}

/// `read_mode=info` on a PDF (r6-pdf-a, plan §2.4): document information as a
/// single JSON block with `format: "pdf_info"`.
pub(crate) async fn read_pdf_info(
    path_ref: &Path,
    _original_path: &str,
    password: Option<&str>,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    tracing::info!(path = %path_ref.display(), mode = "pdf_info", "Processing PDF document");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    check_file_size(path_ref).await?;
    let data = tokio::fs::read(path_ref)
        .await
        .map_err(|e| tool_err!(format!("read PDF file '{}'", _original_path), e))?;

    match extract_pdf_info(&data, password) {
        Ok(info) => {
            let mut properties = serde_json::Map::new();
            for (key, value) in [
                ("title", info.title),
                ("author", info.author),
                ("subject", info.subject),
                ("keywords", info.keywords),
                ("creator", info.creator),
                ("producer", info.producer),
                ("creation_date", info.creation_date),
                ("modification_date", info.modification_date),
            ] {
                if let Some(value) = value {
                    properties.insert(key.to_string(), serde_json::Value::String(value));
                }
            }
            let mut custom = serde_json::Map::new();
            for (key, value) in info.custom {
                custom.insert(key, serde_json::Value::String(value));
            }
            let json = serde_json::json!({
                "path": canonical_display,
                "success": true,
                "format": "pdf_info",
                "page_count": info.page_count,
                "pdf_version": info.version,
                "encrypted": info.encrypted,
                "properties": properties,
                "custom": custom,
                "custom_skipped": info.custom_skipped,
            });
            Ok(vec![rmcp::model::ContentBlock::text(json.to_string())])
        }
        Err(error) => {
            let json = serde_json::json!({
                "path": canonical_display,
                "success": false,
                "format": "pdf_info",
                "error": pdf_read_error("PDF info extraction failed", &error),
            });
            Ok(vec![rmcp::model::ContentBlock::text(json.to_string())])
        }
    }
}

pub(crate) async fn read_pdf_images(
    path_ref: &Path,
    _original_path: &str,
    image_dpi: Option<u32>,
    image_format: Option<&str>,
    password: Option<&str>,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    tracing::info!(path = %path_ref.display(), mode = "pdf_images", dpi = ?image_dpi, "Processing PDF document");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    let dpi = image_dpi.unwrap_or(150);
    let fmt = match image_format.unwrap_or("png").to_lowercase().as_str() {
        "jpg" | "jpeg" => "jpg",
        _ => "png",
    };

    check_file_size(path_ref).await?;
    let data = tokio::fs::read(path_ref)
        .await
        .map_err(|e| tool_err!(format!("read PDF file '{}'", _original_path), e))?;

    let temp_dir = TempImageDir::new()?;
    let out_dir = temp_dir.path().to_path_buf();

    let data_clone = data.clone();
    let out_dir_clone = out_dir.clone();
    // `spawn_blocking` requires a `'static` closure: move an owned copy of the
    // password (plan O3) instead of borrowing it from `params` across await.
    let password_owned: Option<String> = password.map(str::to_string);
    let outcome = tokio::task::spawn_blocking(move || {
        converter::render_pdf_pages_chain(
            &data_clone,
            fmt,
            &out_dir_clone,
            dpi,
            password_owned.as_deref(),
        )
    })
    .await
    .map_err(|e| format!("Task error: {}", e))??;

    let pages = outcome.pages;
    let image_count = pages.len();
    let mut contents: Vec<rmcp::model::ContentBlock> = Vec::new();
    let mime = if fmt == "jpg" || fmt == "jpeg" {
        "image/jpeg"
    } else {
        "image/png"
    };
    // Use the real page number from the render result (P2-5): the poppler path
    // is contiguous 1..N, but the embedded-image fallback can skip pages that
    // contain no embedded images, so an enumeration index would mislabel them.
    for (page_num, img_path, _w, _h, _size) in pages.iter() {
        match tokio::fs::read(img_path).await {
            Ok(img_data) => {
                contents.push(rendered_image_content(
                    &format!("Page {}", page_num),
                    &img_data,
                    mime,
                    dpi,
                ));
            }
            Err(e) => {
                contents.push(rmcp::model::ContentBlock::text(format!(
                    "[Page {} read error: {}]",
                    page_num, e
                )));
            }
        }
    }
    // The note describes the backend that actually produced the pages
    // (r6-pdfium plan §2.3); it replaces the previous unconditional PDFium claim.
    // Wording口径: "unavailable" is only used together with "disabled" so the
    // note never contradicts `fallback_reasons` (a `legacy` engine disables
    // PDFium by configuration instead of finding it unavailable).
    let note = match outcome.method {
        PdfRenderMethod::Pdfium => {
            "PDF pages rendered with the embedded PDFium engine (no external tools required)"
        }
        PdfRenderMethod::Poppler => {
            "PDFium disabled or unavailable; PDF pages rendered with the external pdftoppm \
             (Poppler) tool"
        }
        PdfRenderMethod::EmbeddedImages => {
            "PDFium and pdftoppm disabled or unavailable; only the images embedded in the PDF \
             were extracted (pages without embedded images are skipped)"
        }
    };
    let mut meta = serde_json::json!({
        "path": canonical_display,
        "success": true,
        "format": "pdf_images",
        "image_count": image_count,
        "image_format": fmt,
        "delivered_format": mime,
        "image_dpi": dpi,
        "method": outcome.method.as_str(),
        "note": note,
    });
    // Only present when a backend was tried and failed (or was disabled).
    if !outcome.fallback_reasons.is_empty() {
        if let Some(object) = meta.as_object_mut() {
            object.insert(
                "fallback_reasons".to_string(),
                serde_json::json!(outcome.fallback_reasons),
            );
        }
    }
    contents.push(rmcp::model::ContentBlock::text(meta.to_string()));
    Ok(contents)
}

pub(crate) async fn read_pptx_text(
    path_ref: &Path,
    _original_path: &str,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    tracing::info!(path = %path_ref.display(), mode = "ppt_text", "Processing PPTX document");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    let ext = get_file_extension(path_ref).unwrap_or_default();
    check_file_size(path_ref).await?;
    if ext == "pptx" {
        if let Err(e) = check_office_uncompressed_size(path_ref, MAX_OFFICE_UNCOMPRESSED_SIZE) {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    }

    let data = match tokio::fs::read(path_ref).await {
        Ok(d) => d,
        Err(e) => {
            let r = err_result(_original_path, tool_err!("read PPTX file", e));
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    };

    if ext == "ppt" {
        let soffice = match get_soffice() {
            Some(s) => s,
            None => {
                let r = err_result(
                    _original_path,
                    "LibreOffice is required to read old .ppt files. Please install LibreOffice."
                        .to_string(),
                );
                let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                return Ok(vec![rmcp::model::ContentBlock::text(json)]);
            }
        };
        let data_clone = data.clone();
        let convert_result = tokio::task::spawn_blocking(move || {
            converter::convert_old_format(soffice, &data_clone, "ppt", "pptx")
        })
        .await
        .map_err(|e| format!("Task error: {}", e))?
        .map_err(|e| e.to_string());
        match convert_result {
            Ok(pptx_data) => match extract_text_from_bytes(&pptx_data, OfficeFormat::Pptx, None) {
                Ok(text) => {
                    let r = text_result(canonical_display, text, "ppt_text");
                    let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                    Ok(vec![rmcp::model::ContentBlock::text(json)])
                }
                Err(e) => {
                    let r =
                        err_result(_original_path, format!("PPT text extraction failed: {}", e));
                    let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                    Ok(vec![rmcp::model::ContentBlock::text(json)])
                }
            },
            Err(e) => {
                let r = err_result(_original_path, e);
                let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                Ok(vec![rmcp::model::ContentBlock::text(json)])
            }
        }
    } else {
        match extract_text_from_bytes(&data, OfficeFormat::Pptx, None) {
            Ok(text) => {
                let r = text_result(canonical_display, text, "ppt_text");
                let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                Ok(vec![rmcp::model::ContentBlock::text(json)])
            }
            Err(e) => {
                let r = err_result(
                    _original_path,
                    format!("PPTX text extraction failed: {}", e),
                );
                let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                Ok(vec![rmcp::model::ContentBlock::text(json)])
            }
        }
    }
}

pub(crate) async fn read_pptx_images(
    path_ref: &Path,
    _original_path: &str,
    image_dpi: Option<u32>,
    image_format: Option<&str>,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    tracing::info!(path = %path_ref.display(), mode = "ppt_images", dpi = ?image_dpi, "Processing PPTX document");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    let _dpi = image_dpi.unwrap_or(150); // Note: DPI is currently ignored by the native extraction path; only the LibreOffice render path may use it.
    let fmt = match image_format.unwrap_or("png").to_lowercase().as_str() {
        "jpg" | "jpeg" => "jpg",
        _ => "png",
    };
    let ext = get_file_extension(path_ref).unwrap_or_default();
    check_file_size(path_ref).await?;
    if ext == "pptx" {
        if let Err(e) = check_office_uncompressed_size(path_ref, MAX_OFFICE_UNCOMPRESSED_SIZE) {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    }

    let data = match tokio::fs::read(path_ref).await {
        Ok(d) => d,
        Err(e) => {
            let r = err_result(_original_path, tool_err!("read file", e));
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    };

    let pptx_data = if ext == "ppt" {
        let soffice = match get_soffice() {
            Some(s) => s,
            None => {
                let r = err_result(
                    _original_path,
                    "LibreOffice is required to read old .ppt files. Please install LibreOffice."
                        .to_string(),
                );
                let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                return Ok(vec![rmcp::model::ContentBlock::text(json)]);
            }
        };
        let data_clone = data.clone();
        let convert_result = tokio::task::spawn_blocking(move || {
            converter::convert_old_format(soffice, &data_clone, "ppt", "pptx")
        })
        .await
        .map_err(|e| format!("Task error: {}", e))?
        .map_err(|e| e.to_string());
        match convert_result {
            Ok(d) => d,
            Err(e) => {
                let r = err_result(_original_path, e);
                let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                return Ok(vec![rmcp::model::ContentBlock::text(json)]);
            }
        }
    } else {
        data
    };

    let temp_dir = TempImageDir::new()?;
    let out_dir = temp_dir.path().to_path_buf();

    let soffice_available = get_soffice().is_some();

    if soffice_available {
        // Best quality: full slide rendering via LibreOffice
        let soffice = get_soffice().unwrap();
        let pptx_data_clone = pptx_data.clone();
        let out_dir_clone = out_dir.clone();
        let dpi_for_render = _dpi;
        let render_result = tokio::task::spawn_blocking(move || {
            converter::render_pptx_to_images(
                soffice,
                &pptx_data_clone,
                dpi_for_render,
                fmt,
                &out_dir_clone,
            )
        })
        .await
        .map_err(|e| format!("Task error: {}", e))?
        .map_err(|e| e.to_string());
        match render_result {
            Ok(slides) => {
                let slide_count = slides.len();
                let mut contents: Vec<rmcp::model::ContentBlock> = Vec::new();
                let mime = if fmt == "jpg" || fmt == "jpeg" {
                    "image/jpeg"
                } else {
                    "image/png"
                };
                for (idx, (_, img_path, _w, _h, _size)) in slides.iter().enumerate() {
                    match tokio::fs::read(img_path).await {
                        Ok(img_data) => {
                            contents.push(rendered_image_content(
                                &format!("Slide {}", idx + 1),
                                &img_data,
                                mime,
                                _dpi,
                            ));
                        }
                        Err(e) => {
                            contents.push(rmcp::model::ContentBlock::text(format!(
                                "[Slide {} read error: {}]",
                                idx + 1,
                                e
                            )));
                        }
                    }
                }
                let meta = serde_json::json!({
                    "path": canonical_display,
                    "success": true,
                    "format": "ppt_images",
                    "slide_count": slide_count,
                    "image_format": fmt,
                    "delivered_format": mime,
                    "dpi": _dpi,
                    "method": "libreoffice"
                });
                contents.push(rmcp::model::ContentBlock::text(meta.to_string()));
                return Ok(contents);
            }
            Err(e) => {
                // LibreOffice render failed, fall through to native method
                tracing::warn!(
                    "LibreOffice render failed ({}), falling back to native method",
                    e
                );
            }
        }
    }

    // Native method: extract images + text per slide (pure Rust, no external deps)
    let pptx_data_clone = pptx_data.clone();
    let out_dir_clone = out_dir.clone();
    let native_result = tokio::task::spawn_blocking(move || {
        converter::extract_pptx_images_text_native(&pptx_data_clone, &out_dir_clone)
    })
    .await
    .map_err(|e| format!("Task error: {}", e))?
    .map_err(|e| e.to_string());
    match native_result {
        Ok(slides_content) => {
            let slide_count = slides_content.len();
            let mut contents: Vec<rmcp::model::ContentBlock> = Vec::new();
            let mut delivered_formats: std::collections::BTreeSet<String> =
                std::collections::BTreeSet::new();

            for slide in &slides_content {
                let slide_header = format!("## Slide {}", slide.index + 1);
                contents.push(rmcp::model::ContentBlock::text(slide_header));

                for (img_path, _w, _h, _) in &slide.images {
                    match tokio::fs::read(img_path).await {
                        Ok(img_data) => {
                            let declared = match detect_mime_from_bytes(&img_data) {
                                Some(m) => m,
                                None => {
                                    contents.push(rmcp::model::ContentBlock::text(format!(
                                        "[Skipped unsupported image format: {}]",
                                        img_path
                                    )));
                                    continue;
                                }
                            };
                            let img_path_owned = img_path.clone();
                            let normalized = tokio::task::spawn_blocking(move || {
                                normalize_to_provider_mime(
                                    &img_data,
                                    declared,
                                    Path::new(&img_path_owned),
                                )
                            })
                            .await
                            .unwrap_or_else(|e| Err(format!("Task error: {}", e)));
                            match normalized {
                                Ok((bytes, mime)) => {
                                    delivered_formats.insert(mime.clone());
                                    let b64 =
                                        base64::engine::general_purpose::STANDARD.encode(&bytes);
                                    contents.push(rmcp::model::ContentBlock::image(b64, mime));
                                }
                                Err(e) => {
                                    contents.push(rmcp::model::ContentBlock::text(format!(
                                        "[Image conversion error: {}]",
                                        e
                                    )));
                                }
                            }
                        }
                        Err(e) => {
                            contents.push(rmcp::model::ContentBlock::text(format!(
                                "[Image read error: {}]",
                                e
                            )));
                        }
                    }
                }

                if !slide.text.is_empty() {
                    contents.push(rmcp::model::ContentBlock::text(slide.text.clone()));
                }

                contents.push(rmcp::model::ContentBlock::text("\n---\n".to_string()));
            }

            let total_images: usize = slides_content.iter().map(|s| s.images.len()).sum();
            let soffice_note = if !soffice_available {
                ", note: install LibreOffice for full slide rendering (text+shapes as images)"
            } else {
                ""
            };
            let mut meta = serde_json::json!({
                "path": canonical_display,
                "success": true,
                "format": "ppt_images",
                "slide_count": slide_count,
                "image_count": total_images,
                "method": "native",
                "note": format!("Extracted embedded images + text from each slide.{}", soffice_note)
            });
            if let Some(delivered) = delivered_format_label(&delivered_formats) {
                meta["delivered_format"] = serde_json::json!(delivered);
            }
            contents.push(rmcp::model::ContentBlock::text(meta.to_string()));
            Ok(contents)
        }
        Err(e) => {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            Ok(vec![rmcp::model::ContentBlock::text(json)])
        }
    }
}

pub(crate) async fn read_docx_text_mode(
    path_ref: &Path,
    _original_path: &str,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    tracing::info!(path = %path_ref.display(), mode = "doc_text", "Processing DOCX document");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    let ext = get_file_extension(path_ref).unwrap_or_default();
    check_file_size(path_ref).await?;
    if ext == "docx" {
        if let Err(e) = check_office_uncompressed_size(path_ref, MAX_OFFICE_UNCOMPRESSED_SIZE) {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    }

    let data = match tokio::fs::read(path_ref).await {
        Ok(d) => d,
        Err(e) => {
            let r = err_result(_original_path, tool_err!("read DOCX file", e));
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    };

    if ext == "doc" {
        let soffice = match get_soffice() {
            Some(s) => s,
            None => {
                let r = err_result(
                    _original_path,
                    "LibreOffice is required to read old .doc files. Please install LibreOffice."
                        .to_string(),
                );
                let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                return Ok(vec![rmcp::model::ContentBlock::text(json)]);
            }
        };
        let data_clone = data.clone();
        let convert_result = tokio::task::spawn_blocking(move || {
            converter::convert_old_format(soffice, &data_clone, "doc", "docx")
        })
        .await
        .map_err(|e| format!("Task error: {}", e))?
        .map_err(|e| e.to_string());
        match convert_result {
            Ok(docx_data) => {
                let docx_data_clone = docx_data.clone();
                let md_result =
                    tokio::task::spawn_blocking(move || extract_docx_markdown(&docx_data_clone))
                        .await
                        .map_err(|e| format!("Task error: {}", e))?
                        .map_err(|e| e.to_string());
                match md_result {
                    Ok(text) => {
                        let r = text_result(canonical_display, text, "doc_text");
                        let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                        Ok(vec![rmcp::model::ContentBlock::text(json)])
                    }
                    Err(e) => {
                        let r = err_result(_original_path, e);
                        let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                        Ok(vec![rmcp::model::ContentBlock::text(json)])
                    }
                }
            }
            Err(e) => {
                let r = err_result(_original_path, e);
                let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                Ok(vec![rmcp::model::ContentBlock::text(json)])
            }
        }
    } else {
        let data_clone = data.clone();
        let md_result = tokio::task::spawn_blocking(move || extract_docx_markdown(&data_clone))
            .await
            .map_err(|e| format!("Task error: {}", e))?
            .map_err(|e| e.to_string());
        match md_result {
            Ok(text) => {
                let r = text_result(canonical_display, text, "doc_text");
                let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                Ok(vec![rmcp::model::ContentBlock::text(json)])
            }
            Err(e) => {
                let r = err_result(_original_path, e);
                let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                Ok(vec![rmcp::model::ContentBlock::text(json)])
            }
        }
    }
}

pub(crate) async fn read_docx_with_images_mode(
    path_ref: &Path,
    _original_path: &str,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    tracing::info!(path = %path_ref.display(), mode = "doc_with_images", "Processing DOCX document");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    let ext = get_file_extension(path_ref).unwrap_or_default();
    check_file_size(path_ref).await?;
    if ext == "docx" {
        if let Err(e) = check_office_uncompressed_size(path_ref, MAX_OFFICE_UNCOMPRESSED_SIZE) {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    }

    let data = match tokio::fs::read(path_ref).await {
        Ok(d) => d,
        Err(e) => {
            let r = err_result(_original_path, tool_err!("read file", e));
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    };

    let docx_data = if ext == "doc" {
        let soffice = match get_soffice() {
            Some(s) => s,
            None => {
                let r = err_result(
                    _original_path,
                    "LibreOffice is required to read old .doc files. Please install LibreOffice."
                        .to_string(),
                );
                let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                return Ok(vec![rmcp::model::ContentBlock::text(json)]);
            }
        };
        let data_clone = data.clone();
        let convert_result = tokio::task::spawn_blocking(move || {
            converter::convert_old_format(soffice, &data_clone, "doc", "docx")
        })
        .await
        .map_err(|e| format!("Task error: {}", e))?
        .map_err(|e| e.to_string());
        match convert_result {
            Ok(d) => d,
            Err(e) => {
                let r = err_result(_original_path, e);
                let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                return Ok(vec![rmcp::model::ContentBlock::text(json)]);
            }
        }
    } else {
        data
    };

    let temp_dir = TempImageDir::new()?;
    let temp_dir_path = temp_dir.path().to_path_buf();

    let docx_data_clone = docx_data.clone();
    let temp_dir_path_clone = temp_dir_path.clone();
    let extract_result = tokio::task::spawn_blocking(move || {
        extract_docx_with_images(&docx_data_clone, &temp_dir_path_clone)
    })
    .await
    .map_err(|e| format!("Task error: {}", e))?
    .map_err(|e| e.to_string());
    match extract_result {
        Ok((text, images)) => {
            let mut contents: Vec<rmcp::model::ContentBlock> = Vec::new();

            if images.is_empty() {
                let r = text_result(canonical_display, text, "doc_with_images");
                let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                contents.push(rmcp::model::ContentBlock::text(json));
                return Ok(contents);
            }

            // Split text at {{IMAGE:N}} markers
            static IMAGE_MARKER_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
            let re =
                IMAGE_MARKER_RE.get_or_init(|| regex::Regex::new(r"\{\{IMAGE:(\d+)\}\}").unwrap());
            let mut last_end = 0;
            let mut image_count = 0;
            let mut marker_found = false;
            let mut delivered_formats: std::collections::BTreeSet<String> =
                std::collections::BTreeSet::new();
            for captures in re.captures_iter(&text) {
                marker_found = true;
                let full_match = captures.get(0).unwrap();
                let img_idx: usize = captures.get(1).unwrap().as_str().parse().unwrap_or(0);

                // Push text before this image as plain text (no JSON wrapper)
                let text_segment = &text[last_end..full_match.start()];
                if !text_segment.trim().is_empty() {
                    contents.push(rmcp::model::ContentBlock::text(
                        text_segment.trim().to_string(),
                    ));
                }

                // Push the image
                if img_idx < images.len() {
                    let img = &images[img_idx];
                    match tokio::fs::read(&img.path).await {
                        Ok(img_data) => {
                            let img_mime = img.mime_type.clone();
                            let img_path = img.path.clone();
                            let normalized = tokio::task::spawn_blocking(move || {
                                normalize_to_provider_mime(
                                    &img_data,
                                    &img_mime,
                                    Path::new(&img_path),
                                )
                            })
                            .await
                            .unwrap_or_else(|e| Err(format!("Task error: {}", e)));
                            match normalized {
                                Ok((bytes, mime)) => {
                                    delivered_formats.insert(mime.clone());
                                    let b64 =
                                        base64::engine::general_purpose::STANDARD.encode(&bytes);
                                    contents.push(rmcp::model::ContentBlock::image(b64, mime));
                                    image_count += 1;
                                }
                                Err(e) => {
                                    contents.push(rmcp::model::ContentBlock::text(format!(
                                        "[Image {} conversion error: {}]",
                                        img_idx + 1,
                                        e
                                    )));
                                }
                            }
                        }
                        Err(e) => {
                            contents.push(rmcp::model::ContentBlock::text(format!(
                                "[Image {} read error: {}]",
                                img_idx + 1,
                                e
                            )));
                        }
                    }
                } else {
                    contents.push(rmcp::model::ContentBlock::text(format!(
                        "[Image {} not found in document]",
                        img_idx + 1
                    )));
                }

                last_end = full_match.end();
            }

            // Push remaining text after last image
            if last_end < text.len() {
                let text_segment = &text[last_end..];
                if !text_segment.trim().is_empty() {
                    contents.push(rmcp::model::ContentBlock::text(
                        text_segment.trim().to_string(),
                    ));
                }
            }

            if !images.is_empty() && !marker_found {
                contents.push(rmcp::model::ContentBlock::text(
                    format!("[Warning: {} image(s) extracted but no {{IMAGE:N}} markers found in text. Images appended at end.]", images.len())
                ));
                for img in &images {
                    match tokio::fs::read(&img.path).await {
                        Ok(img_data) => {
                            let img_mime = img.mime_type.clone();
                            let img_path = img.path.clone();
                            let normalized = tokio::task::spawn_blocking(move || {
                                normalize_to_provider_mime(
                                    &img_data,
                                    &img_mime,
                                    Path::new(&img_path),
                                )
                            })
                            .await
                            .unwrap_or_else(|e| Err(format!("Task error: {}", e)));
                            match normalized {
                                Ok((bytes, mime)) => {
                                    delivered_formats.insert(mime.clone());
                                    let b64 =
                                        base64::engine::general_purpose::STANDARD.encode(&bytes);
                                    contents.push(rmcp::model::ContentBlock::image(b64, mime));
                                    image_count += 1;
                                }
                                Err(e) => {
                                    contents.push(rmcp::model::ContentBlock::text(format!(
                                        "[Image {} conversion error: {}]",
                                        img.index + 1,
                                        e
                                    )));
                                }
                            }
                        }
                        Err(e) => {
                            contents.push(rmcp::model::ContentBlock::text(format!(
                                "[Image {} read error: {}]",
                                img.index + 1,
                                e
                            )));
                        }
                    }
                }
            }

            // Append a single metadata note at the end
            let mut meta = serde_json::json!({
                "path": canonical_display,
                "success": true,
                "format": "doc_with_images",
                "image_count": image_count,
                "note": "Document text with images embedded inline above"
            });
            if let Some(delivered) = delivered_format_label(&delivered_formats) {
                meta["delivered_format"] = serde_json::json!(delivered);
            }
            contents.push(rmcp::model::ContentBlock::text(meta.to_string()));

            Ok(contents)
        }
        Err(e) => {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            Ok(vec![rmcp::model::ContentBlock::text(json)])
        }
    }
}

pub(crate) async fn read_docx_images_mode(
    path_ref: &Path,
    _original_path: &str,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    tracing::info!(path = %path_ref.display(), mode = "doc_images", "Processing DOCX document");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    let ext = get_file_extension(path_ref).unwrap_or_default();
    check_file_size(path_ref).await?;
    if ext == "docx" {
        if let Err(e) = check_office_uncompressed_size(path_ref, MAX_OFFICE_UNCOMPRESSED_SIZE) {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    }

    let data = match tokio::fs::read(path_ref).await {
        Ok(d) => d,
        Err(e) => {
            let r = err_result(_original_path, tool_err!("read file", e));
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    };

    let docx_data = if ext == "doc" {
        let soffice = match get_soffice() {
            Some(s) => s,
            None => {
                let r = err_result(
                    _original_path,
                    "LibreOffice is required to read old .doc files. Please install LibreOffice."
                        .to_string(),
                );
                let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                return Ok(vec![rmcp::model::ContentBlock::text(json)]);
            }
        };
        let data_clone = data.clone();
        let convert_result = tokio::task::spawn_blocking(move || {
            converter::convert_old_format(soffice, &data_clone, "doc", "docx")
        })
        .await
        .map_err(|e| format!("Task error: {}", e))?
        .map_err(|e| e.to_string());
        match convert_result {
            Ok(d) => d,
            Err(e) => {
                let r = err_result(_original_path, e);
                let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                return Ok(vec![rmcp::model::ContentBlock::text(json)]);
            }
        }
    } else {
        data
    };

    let temp_dir = TempImageDir::new()?;
    let temp_dir_path = temp_dir.path().to_path_buf();

    let docx_data_clone = docx_data.clone();
    let temp_dir_path_clone = temp_dir_path.clone();
    let extract_result = tokio::task::spawn_blocking(move || {
        extract_docx_images(&docx_data_clone, &temp_dir_path_clone)
    })
    .await
    .map_err(|e| format!("Task error: {}", e))?
    .map_err(|e| e.to_string());
    match extract_result {
        Ok((images, img_count)) => {
            let mut contents: Vec<rmcp::model::ContentBlock> = Vec::new();
            let mut delivered_formats: std::collections::BTreeSet<String> =
                std::collections::BTreeSet::new();
            for img in &images {
                match tokio::fs::read(&img.path).await {
                    Ok(img_data) => {
                        let img_mime = img.mime_type.clone();
                        let img_path = img.path.clone();
                        let normalized = tokio::task::spawn_blocking(move || {
                            normalize_to_provider_mime(&img_data, &img_mime, Path::new(&img_path))
                        })
                        .await
                        .unwrap_or_else(|e| Err(format!("Task error: {}", e)));
                        match normalized {
                            Ok((bytes, mime)) => {
                                delivered_formats.insert(mime.clone());
                                let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                                contents.push(rmcp::model::ContentBlock::image(b64, mime));
                            }
                            Err(e) => {
                                contents.push(rmcp::model::ContentBlock::text(format!(
                                    "[Image {} conversion error: {}]",
                                    img.index + 1,
                                    e
                                )));
                            }
                        }
                    }
                    Err(e) => {
                        contents.push(rmcp::model::ContentBlock::text(format!(
                            "[Image {} read error: {}]",
                            img.index + 1,
                            e
                        )));
                    }
                }
            }
            let mut meta = serde_json::json!({
                "path": canonical_display,
                "success": true,
                "format": "doc_images",
                "image_count": img_count
            });
            if let Some(delivered) = delivered_format_label(&delivered_formats) {
                meta["delivered_format"] = serde_json::json!(delivered);
            }
            contents.push(rmcp::model::ContentBlock::text(meta.to_string()));
            Ok(contents)
        }
        Err(e) => {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            Ok(vec![rmcp::model::ContentBlock::text(json)])
        }
    }
}

// ============================================================================
// read_mode=outline (fix2-office batch 7: F-D10 / F-P9)
// ============================================================================

/// `read_mode=outline` for DOCX: structure listing built from the docx-rs read
/// tree (see `office_extract::extract_docx_outline`).
pub(crate) async fn read_docx_outline(
    path_ref: &Path,
    _original_path: &str,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    tracing::info!(path = %path_ref.display(), mode = "doc_outline", "Processing DOCX document");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    let ext = get_file_extension(path_ref).unwrap_or_default();
    check_file_size(path_ref).await?;
    if ext == "docx" {
        if let Err(e) = check_office_uncompressed_size(path_ref, MAX_OFFICE_UNCOMPRESSED_SIZE) {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    }

    let data = match tokio::fs::read(path_ref).await {
        Ok(d) => d,
        Err(e) => {
            let r = err_result(_original_path, tool_err!("read DOCX file", e));
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    };
    let outline = tokio::task::spawn_blocking(move || extract_docx_outline(&data))
        .await
        .map_err(|e| format!("Task error: {}", e))?
        .map_err(|e| e.to_string());
    match outline {
        Ok(text) => {
            let r = text_result(canonical_display, text, "doc_outline");
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            Ok(vec![rmcp::model::ContentBlock::text(json)])
        }
        Err(e) => {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            Ok(vec![rmcp::model::ContentBlock::text(json)])
        }
    }
}

/// `read_mode=outline` for PPTX: per-slide shape/table/notes listing.
///
/// The shape enumeration is `pptx_content::shape_nodes` — the same
/// `p:spTree` order `shape_index` addresses (F-P8) — and the per-shape text
/// comes from the fix2-pptx `slide_texts` helper (each text once, no
/// `all_text()` duplication).
pub(crate) async fn read_pptx_outline(
    path_ref: &Path,
    _original_path: &str,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    tracing::info!(path = %path_ref.display(), mode = "ppt_outline", "Processing PPTX document");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    let ext = get_file_extension(path_ref).unwrap_or_default();
    check_file_size(path_ref).await?;
    if ext == "pptx" {
        if let Err(e) = check_office_uncompressed_size(path_ref, MAX_OFFICE_UNCOMPRESSED_SIZE) {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    }

    let data = match tokio::fs::read(path_ref).await {
        Ok(d) => d,
        Err(e) => {
            let r = err_result(_original_path, tool_err!("read PPTX file", e));
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    };
    let outline = tokio::task::spawn_blocking(move || build_pptx_outline(&data))
        .await
        .map_err(|e| format!("Task error: {}", e))?
        .map_err(|e| e.to_string());
    match outline {
        Ok(text) => {
            let r = text_result(canonical_display, text, "ppt_outline");
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            Ok(vec![rmcp::model::ContentBlock::text(json)])
        }
        Err(e) => {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            Ok(vec![rmcp::model::ContentBlock::text(json)])
        }
    }
}

/// EMU (English Metric Units) → inches, the unit the edit face's `elements`
/// use.
fn emu_to_inches(value: i64) -> f64 {
    value as f64 / 914_400.0
}

/// Text of one `p:spTree` node, mirroring `ParsedShape::text()` semantics
/// (runs of one paragraph concatenated, empty paragraphs skipped).
fn outline_shape_text(node: &XmlElement) -> String {
    let Some(tx_body) = node.find_descendant("txBody") else {
        return String::new();
    };
    let mut paragraphs: Vec<String> = Vec::new();
    for paragraph in tx_body.find_all("p") {
        let mut text = String::new();
        for run in paragraph.find_all("r") {
            if let Some(content) = run.find("t") {
                text.push_str(&content.text_content());
            }
        }
        if !text.is_empty() {
            paragraphs.push(text);
        }
    }
    paragraphs.join("\n")
}

/// Text of every `p:spTree` node, in the enumeration
/// [`pptx_content::shape_nodes`] (and `read_mode=outline`) reports.
///
/// `p:sp` nodes take their text from the parsed slide (the order
/// `slide_texts` produces), every other node from its own text runs — the same
/// mapping the outline prints, so `shape_index` and the per-shape text of the
/// outline and of `read_mode=search` cannot drift apart.
fn outline_shape_texts(
    nodes: &[&XmlElement],
    parsed: &ppt_rs::oxml::slide::ParsedSlide,
) -> Vec<String> {
    let texts = slide_texts(parsed);
    let mut sp_seen = 0usize;
    nodes
        .iter()
        .map(|node| {
            if node.local_name == "sp" {
                let value = texts.get(sp_seen).cloned().unwrap_or_default();
                sp_seen += 1;
                value
            } else {
                outline_shape_text(node)
            }
        })
        .collect()
}

/// Placeholder/name marker of one shape node: `title`, `body` or no marker.
/// The rules mirror the ppt-rs parser (placeholder type first, shape name
/// second), which is how this project's generated `Title`/`Content` shapes are
/// recognised.
fn outline_shape_role(node: &XmlElement) -> Option<&'static str> {
    let name = node
        .find_descendant("cNvPr")
        .and_then(|c_nv_pr| c_nv_pr.attr("name"))
        .unwrap_or_default();
    let name_lower = name.to_ascii_lowercase();
    if let Some(placeholder) = node.find_descendant("nvPr").and_then(|nv| nv.find("ph")) {
        let kind = placeholder.attr("type").unwrap_or_default();
        if kind == "title" || kind == "ctrTitle" {
            return Some("title");
        }
        if kind == "body" {
            return Some("body");
        }
    }
    if name_lower.contains("title") {
        return Some("title");
    }
    if name_lower == "content" || name_lower.contains("content") {
        return Some("body");
    }
    None
}

/// Off/Ext of one shape node in inches (0 when absent).
fn outline_shape_rect(node: &XmlElement) -> (f64, f64, f64, f64) {
    let mut x = 0.0;
    let mut y = 0.0;
    let mut width = 0.0;
    let mut height = 0.0;
    if let Some(transform) = node.find_descendant("xfrm") {
        if let Some(offset) = transform.find("off") {
            x = offset
                .attr("x")
                .and_then(|v| v.parse::<i64>().ok())
                .map(emu_to_inches)
                .unwrap_or(0.0);
            y = offset
                .attr("y")
                .and_then(|v| v.parse::<i64>().ok())
                .map(emu_to_inches)
                .unwrap_or(0.0);
        }
        if let Some(extent) = transform.find("ext") {
            width = extent
                .attr("cx")
                .and_then(|v| v.parse::<i64>().ok())
                .map(emu_to_inches)
                .unwrap_or(0.0);
            height = extent
                .attr("cy")
                .and_then(|v| v.parse::<i64>().ok())
                .map(emu_to_inches)
                .unwrap_or(0.0);
        }
    }
    (x, y, width, height)
}

/// Slide part paths when `p:sldIdLst` cannot be resolved: `ppt/slides/slideN.xml`
/// parts sorted by number (the edit face falls back to `slide{index+1}.xml`).
fn fallback_slide_parts(package: &ppt_rs::opc::Package) -> Vec<String> {
    let mut numbered: Vec<(usize, String)> = package
        .part_paths()
        .into_iter()
        .filter_map(|path| {
            let stem = path
                .strip_prefix("ppt/slides/slide")?
                .strip_suffix(".xml")?;
            let number: usize = stem.parse().ok()?;
            Some((number, path.to_string()))
        })
        .collect();
    numbered.sort_by_key(|(number, _)| *number);
    numbered.into_iter().map(|(_, path)| path).collect()
}

/// Resolves a relationship target against its base part (the same convention
/// the edit side uses; local because `pptx_package::resolve_target` is private
/// to that module).
fn resolve_part_target(base_part: &str, target: &str) -> Option<String> {
    let target = target.trim();
    if target.is_empty() {
        return None;
    }
    if let Some(absolute) = target.strip_prefix('/') {
        return Some(normalize_part_path(absolute));
    }
    let directory = base_part.rsplit_once('/').map(|(dir, _)| dir);
    let joined = match directory {
        Some("") | None => target.to_string(),
        Some(dir) => format!("{dir}/{target}"),
    };
    Some(normalize_part_path(&joined))
}

/// Joins and collapses `.`/`..` segments of a part path.
fn normalize_part_path(path: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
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

/// Layout name of one slide (`p:cSld/@name` of its slide-layout part), if the
/// relationship chain resolves.
fn slide_layout_name(package: &ppt_rs::opc::Package, slide_part: &str) -> Option<String> {
    let rels = package.get_part_string(&pptx_package::rels_path_for_part(slide_part))?;
    let layout_part = pptx_package::relationships(&rels)
        .into_iter()
        .find(|relationship| relationship.rel_type.ends_with("/slideLayout"))
        .and_then(|relationship| resolve_part_target(slide_part, &relationship.target))?;
    let xml = package.get_part_string(&layout_part)?;
    let root = XmlParser::parse_str(&xml).ok()?;
    root.find_descendant("cSld")
        .and_then(|c_sld| c_sld.attr("name"))
        .map(str::to_string)
}

/// Speaker-notes text of one slide (the notes body placeholder), if the slide
/// has a notes part with text.
fn slide_notes_text(package: &ppt_rs::opc::Package, slide_part: &str) -> Option<String> {
    let rels = package.get_part_string(&pptx_package::rels_path_for_part(slide_part))?;
    let notes_part = pptx_package::relationships(&rels)
        .into_iter()
        .find(|relationship| relationship.rel_type.ends_with("/notesSlide"))
        .and_then(|relationship| resolve_part_target(slide_part, &relationship.target))?;
    let xml = package.get_part_string(&notes_part)?;
    let root = XmlParser::parse_str(&xml).ok()?;
    let sp_tree = root
        .children
        .iter()
        .find(|child| child.local_name == "cSld")?
        .children
        .iter()
        .find(|child| child.local_name == "spTree")?;
    let body = sp_tree.children.iter().find(|shape| {
        shape.local_name == "sp"
            && shape.children.iter().any(|child| {
                child.local_name == "nvSpPr"
                    && child.find_descendant("ph").and_then(|ph| ph.attr("type")) == Some("body")
            })
    });
    let text = outline_shape_text(body?);
    (!text.is_empty()).then_some(text)
}

/// PPTX structure listing: per slide the layout name, the shape list (index in
/// `p:spTree` order, name, kind, position/size in inches, text preview), the
/// table list and the notes summary. Lists are capped at
/// `office_extract::OUTLINE_MAX_ENTRIES` entries with a truncation hint (R-20).
fn build_pptx_outline(data: &[u8]) -> Result<String, String> {
    let package = ppt_rs::opc::Package::open_reader(std::io::Cursor::new(data))
        .map_err(|e| format!("PPTX open error: {}", e))?;
    let slide_parts =
        pptx_package::slide_part_paths(&package).unwrap_or_else(|| fallback_slide_parts(&package));
    if slide_parts.is_empty() {
        return Err("PPTX contains no slides".to_string());
    }

    let mut out = String::new();
    out.push_str("## PPTX Outline\n");
    out.push_str(&format!("Slides: {}\n", slide_parts.len()));

    for (index, part) in slide_parts.iter().take(OUTLINE_MAX_ENTRIES).enumerate() {
        let Some(xml) = package.get_part_string(part) else {
            out.push_str(&format!(
                "\n### Slide {} (slide part '{}' is missing)\n",
                index + 1,
                part
            ));
            continue;
        };
        out.push_str(&format!("\n### Slide {}", index + 1));
        if let Some(layout) = slide_layout_name(&package, part) {
            out.push_str(&format!(" (layout: {layout})"));
        }
        out.push('\n');

        let root = XmlParser::parse_str(&xml).map_err(|e| tool_err!("parse slide XML", e))?;
        let parsed = SlideParser::parse(&xml).map_err(|e| tool_err!("parse slide", e))?;
        let nodes = pptx_content::shape_nodes(&root)
            .map_err(|e| format!("Failed to address the shapes of slide {}: {}", index + 1, e))?;
        let shape_texts = outline_shape_texts(&nodes, &parsed);

        for (shape_index, node) in nodes.iter().enumerate() {
            if shape_index == OUTLINE_MAX_ENTRIES {
                out.push_str(&format!(
                    "- ... {} more shape(s) omitted (use slide_index to narrow the range).\n",
                    nodes.len() - OUTLINE_MAX_ENTRIES
                ));
                break;
            }
            let text = shape_texts.get(shape_index).cloned().unwrap_or_default();
            let name = node
                .find_descendant("cNvPr")
                .and_then(|c_nv_pr| c_nv_pr.attr("name"))
                .unwrap_or("Shape");
            let preset = node
                .find_descendant("prstGeom")
                .and_then(|geometry| geometry.attr("prst"));
            let kind = match preset {
                Some(preset) => format!("{} {}", node.local_name, preset),
                None => node.local_name.clone(),
            };
            let role = outline_shape_role(node)
                .map(|role| format!(",{role}"))
                .unwrap_or_default();
            let (x, y, width, height) = outline_shape_rect(node);
            out.push_str(&format!(
                "- shape[{}] \"{}\" [{}{}] at ({:.2},{:.2}) {:.2}x{:.2}in",
                shape_index, name, kind, role, x, y, width, height
            ));
            if !text.is_empty() {
                let paragraphs = text.split('\n').filter(|line| !line.is_empty()).count();
                out.push_str(&format!(" - \"{}\"", outline_preview(&text)));
                if paragraphs > 1 {
                    out.push_str(&format!(" ({paragraphs} paragraphs)"));
                }
            }
            out.push('\n');
        }

        for (table_index, table) in parsed.tables.iter().enumerate() {
            let header = table
                .rows
                .first()
                .map(|row| {
                    row.iter()
                        .map(|cell| cell.text.as_str())
                        .collect::<Vec<_>>()
                        .join(" | ")
                })
                .unwrap_or_default();
            out.push_str(&format!(
                "- table[{}] {}x{} - first row: \"{}\"\n",
                table_index,
                table.row_count(),
                table.col_count(),
                outline_preview(&header)
            ));
        }

        if let Some(notes) = slide_notes_text(&package, part) {
            out.push_str(&format!(
                "- notes: \"{}\" ({} chars)\n",
                outline_preview(&notes),
                notes.chars().count()
            ));
        }
    }

    if slide_parts.len() > OUTLINE_MAX_ENTRIES {
        out.push_str(&format!(
            "\n... {} more slide(s) omitted.\n",
            slide_parts.len() - OUTLINE_MAX_ENTRIES
        ));
    }

    Ok(out)
}

// ============================================================================
// round 6 (r6-office4e): read_mode=comments / info / layouts (F-O5/F-O6/F-O8)
// ============================================================================

/// `read_mode=comments` (DOCX only, F-O5): every comment of `word/comments.xml`
/// joined by id with its range anchor in the document body.
///
/// `paragraph_index` follows the `read_mode=outline` `[pN]` enumeration, so it
/// can be fed straight to `format_options.target_ref.paragraph_index`.
/// Table-cell anchors and orphaned ranges degrade to `null` (reported by a
/// `note`); a document without comments returns `count: 0`, not an error.
pub(crate) async fn read_docx_comments(
    path_ref: &Path,
    _original_path: &str,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    tracing::info!(path = %path_ref.display(), mode = "doc_comments", "Processing DOCX document");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    let ext = get_file_extension(path_ref).unwrap_or_default();
    check_file_size(path_ref).await?;
    if ext == "docx" {
        if let Err(e) = check_office_uncompressed_size(path_ref, MAX_OFFICE_UNCOMPRESSED_SIZE) {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    }

    let data = match tokio::fs::read(path_ref).await {
        Ok(d) => d,
        Err(e) => {
            let r = err_result(_original_path, tool_err!("read DOCX file", e));
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    };
    let comments = tokio::task::spawn_blocking(move || extract_docx_comments(&data))
        .await
        .map_err(|e| format!("Task error: {}", e))?
        .map_err(|e| e.to_string());
    match comments {
        Ok(view) => {
            let entries: Vec<serde_json::Value> = view
                .comments
                .iter()
                .map(|comment| {
                    serde_json::json!({
                        "id": comment.id,
                        "author": comment.author,
                        "date": comment.date,
                        "paragraph_index": comment.paragraph_index,
                        "anchored_text": comment.anchored_text,
                        "text": comment.text,
                    })
                })
                .collect();
            let mut result = serde_json::json!({
                "path": canonical_display,
                "success": true,
                "format": "docx_comments",
                "comments": entries,
                "count": view.comments.len(),
            });
            if view.unanchored > 0 {
                result["note"] = serde_json::json!(format!(
                    "{} comment(s) have no top-level paragraph anchor (table-cell anchors and \
                     orphaned ranges report paragraph_index=null); tables inside comment bodies \
                     are not rendered (upstream docx-rs limitation).",
                    view.unanchored
                ));
            }
            Ok(vec![rmcp::model::ContentBlock::text(result.to_string())])
        }
        Err(e) => {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            Ok(vec![rmcp::model::ContentBlock::text(json)])
        }
    }
}

/// `read_mode=info` for the OOXML family (docx/pptx/xlsx/ipynb, F-O6):
/// `docProps/{core,app}.xml` properties plus the `document_stats` from
/// `utils::office_stats` (`stats.document_type` names the family; fields that
/// do not apply are `null`).
///
/// The PDF family keeps its own `format: "pdf_info"` payload (r6-pdf-a); this
/// helper rejects it so the two info faces never double-write.
pub(crate) async fn read_office_info(
    path_ref: &Path,
    _original_path: &str,
    document_type: &str,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    if !matches!(document_type, "docx" | "pptx" | "xlsx" | "ipynb") {
        // N05: the read face's parameter guards all report through the
        // structured `success:false` channel.
        return read_error_payload(
            _original_path,
            format!(
                "read_mode=\"info\" covers docx/pptx/xlsx/ipynb; for PDF use file_type=\"pdf\" \
             (its info payload uses format \"pdf_info\"). Got file_type=\"{}\".",
                document_type
            ),
        );
    }
    tracing::info!(path = %path_ref.display(), mode = "office_info", document_type, "Processing office document");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    check_file_size(path_ref).await?;
    if document_type != "ipynb" {
        if let Err(e) = check_office_uncompressed_size(path_ref, MAX_OFFICE_UNCOMPRESSED_SIZE) {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    }

    let data = match tokio::fs::read(path_ref).await {
        Ok(d) => d,
        Err(e) => {
            let r = err_result(_original_path, tool_err!("read file", e));
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    };
    let document_type_owned = document_type.to_string();
    let path_display = canonical_display.clone();
    let info = tokio::task::spawn_blocking(move || {
        build_office_info(&data, &document_type_owned, &path_display)
    })
    .await
    .map_err(|e| format!("Task error: {}", e))?;
    match info {
        Ok(json) => Ok(vec![rmcp::model::ContentBlock::text(json)]),
        Err(e) => {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            Ok(vec![rmcp::model::ContentBlock::text(json)])
        }
    }
}

/// Builds the `read_mode=info` JSON payload (F-O6 contract; runs inside
/// `spawn_blocking`). `ipynb` is JSON, not an OOXML package, so it has no
/// `docProps` parts: its `properties` block is all `null`.
fn build_office_info(data: &[u8], document_type: &str, path: &str) -> Result<String, String> {
    let properties = if document_type == "ipynb" {
        OfficePropertiesView::default()
    } else {
        extract_office_properties(data)?
    };
    let stats = crate::utils::office_stats::get_office_document_stats(data, document_type);
    let payload = serde_json::json!({
        "path": path,
        "success": true,
        "format": "info",
        "properties": {
            "title": properties.title,
            "author": properties.author,
            "subject": properties.subject,
            "keywords": properties.keywords,
            "comments": properties.comments,
            "category": properties.category,
            "created": properties.created,
            "modified": properties.modified,
        },
        "stats": {
            "document_type": document_type,
            "pages": stats.pages,
            "words": stats.words,
            "characters": stats.characters,
            "images": stats.images,
            "sheets": stats.sheets,
        },
    });
    Ok(payload.to_string())
}

/// `read_mode=layouts` (PPTX only, F-O8): the master/layout/placeholder
/// inventory of the deck. The layout entries come from
/// `pptx_package::deck_layouts` — the same source `add_slide.layout` resolves
/// against, so every listed name is accepted.
pub(crate) async fn read_pptx_layouts(
    path_ref: &Path,
    _original_path: &str,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    tracing::info!(path = %path_ref.display(), mode = "ppt_layouts", "Processing PPTX document");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    let ext = get_file_extension(path_ref).unwrap_or_default();
    check_file_size(path_ref).await?;
    if ext == "pptx" {
        if let Err(e) = check_office_uncompressed_size(path_ref, MAX_OFFICE_UNCOMPRESSED_SIZE) {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    }

    let data = match tokio::fs::read(path_ref).await {
        Ok(d) => d,
        Err(e) => {
            let r = err_result(_original_path, tool_err!("read PPTX file", e));
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    };
    let listing = tokio::task::spawn_blocking(move || build_pptx_layouts(&data))
        .await
        .map_err(|e| format!("Task error: {}", e))?
        .map_err(|e| e.to_string());
    match listing {
        Ok(text) => {
            let r = text_result(canonical_display, text, "ppt_layouts");
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            Ok(vec![rmcp::model::ContentBlock::text(json)])
        }
        Err(e) => {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            Ok(vec![rmcp::model::ContentBlock::text(json)])
        }
    }
}

/// `ppt/slideMasters/slideMasterN.xml` parts, lowest number first.
fn master_parts(package: &ppt_rs::opc::Package) -> Vec<String> {
    let mut numbered: Vec<(usize, String)> = package
        .part_paths()
        .into_iter()
        .filter_map(|path| {
            let stem = path
                .strip_prefix("ppt/slideMasters/slideMaster")?
                .strip_suffix(".xml")?;
            let number: usize = stem.parse().ok()?;
            Some((number, path.to_string()))
        })
        .collect();
    numbered.sort();
    numbered.into_iter().map(|(_, path)| path).collect()
}

/// Layout parts one slide master references (relationship order), filtered to
/// parts that actually exist.
fn master_layout_parts(package: &ppt_rs::opc::Package, master: &str) -> Vec<String> {
    let Some(rels) = package.get_part_string(&pptx_package::rels_path_for_part(master)) else {
        return Vec::new();
    };
    pptx_package::relationships(&rels)
        .into_iter()
        .filter(|relationship| relationship.rel_type.ends_with("/slideLayout"))
        .filter_map(|relationship| resolve_part_target(master, &relationship.target))
        .filter(|part| package.has_part(part))
        .collect()
}

/// `p:cSld/@name` of one part (masters/layouts carry their display name there).
fn part_c_sld_name(package: &ppt_rs::opc::Package, part: &str) -> Option<String> {
    let xml = package.get_part_string(part)?;
    let root = XmlParser::parse_str(&xml).ok()?;
    root.find_descendant("cSld")
        .and_then(|c_sld| c_sld.attr("name"))
        .map(str::to_string)
}

/// `(type, idx)` of every `p:ph` of one layout part, in document order.
fn layout_placeholders(
    package: &ppt_rs::opc::Package,
    part: &str,
) -> Vec<(Option<String>, Option<usize>)> {
    let Some(xml) = package.get_part_string(part) else {
        return Vec::new();
    };
    let Ok(root) = XmlParser::parse_str(&xml) else {
        return Vec::new();
    };
    root.find_all_descendants("ph")
        .into_iter()
        .map(|placeholder| {
            (
                placeholder.attr("type").map(str::to_string),
                placeholder
                    .attr("idx")
                    .and_then(|value| value.parse::<usize>().ok()),
            )
        })
        .collect()
}

/// Master/layout/placeholder listing of one deck (F-O8): per master the layout
/// list, per layout the `p:ph@type/@idx` details, and the name set
/// `add_slide.layout` accepts (deck layout names + the crate presets).
fn build_pptx_layouts(data: &[u8]) -> Result<String, String> {
    let package = ppt_rs::opc::Package::open_reader(std::io::Cursor::new(data))
        .map_err(|e| format!("PPTX open error: {}", e))?;
    let layouts = pptx_package::deck_layouts(&package);
    if layouts.is_empty() {
        return Err("PPTX contains no readable slide layouts".to_string());
    }
    let placeholders: Vec<Vec<(Option<String>, Option<usize>)>> = layouts
        .iter()
        .map(|layout| layout_placeholders(&package, &layout.part))
        .collect();
    let masters = master_parts(&package);

    let mut out = String::new();
    out.push_str("## PPTX Layouts\n");
    out.push_str(&format!(
        "Masters: {} | Layouts: {}\n",
        masters.len(),
        layouts.len()
    ));

    for (index, master) in masters.iter().enumerate() {
        out.push_str(&format!("\n### Master {} - {}", index + 1, master));
        if let Some(name) = part_c_sld_name(&package, master) {
            out.push_str(&format!(" \"{name}\""));
        }
        out.push('\n');
        let parts = master_layout_parts(&package, master);
        if parts.is_empty() {
            out.push_str("  - (no layout relationships)\n");
        }
        for part in parts {
            match layouts.iter().position(|layout| layout.part == part) {
                Some(position) => {
                    let name = layouts[position].name.as_deref().unwrap_or("<unnamed>");
                    out.push_str(&format!(
                        "  - {part} \"{name}\" ({} placeholder(s))\n",
                        placeholders[position].len()
                    ));
                }
                None => out.push_str(&format!("  - {part} (not a readable slide layout)\n")),
            }
        }
    }

    out.push_str("\n### Layouts\n");
    for (index, layout) in layouts.iter().enumerate() {
        let name = layout.name.as_deref().unwrap_or("<unnamed>");
        out.push_str(&format!("- layout[{index}] {} \"{}\"\n", layout.part, name));
        if placeholders[index].is_empty() {
            out.push_str("  - no placeholders\n");
            continue;
        }
        for (kind, placeholder_index) in &placeholders[index] {
            out.push_str(&format!(
                "  - p:ph type={} idx={}\n",
                kind.as_deref().unwrap_or("(none)"),
                placeholder_index
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "(none)".to_string())
            ));
        }
    }

    let names: Vec<String> = layouts
        .iter()
        .map(|layout| {
            layout.name.clone().unwrap_or_else(|| {
                layout
                    .part
                    .rsplit('/')
                    .next()
                    .unwrap_or("<unnamed>")
                    .to_string()
            })
        })
        .collect();
    out.push_str(&format!(
        "\nadd_slide.layout names: {} | crate presets: {}\n",
        names.join(" | "),
        pptx_package::layout_preset_names().join(" | ")
    ));

    Ok(out)
}

// ============================================================================
// round 6 (r6-office-56): read_mode=paragraph / read_mode=search (F-O11)
// ============================================================================

/// Characters of context kept on each side of a `read_mode=search` hit.
const SEARCH_CONTEXT_CHARS: usize = 40;

/// All matches of `query` in `text` as half-open **character** ranges.
///
/// `match_case=false` compares case-insensitively (character-wise, so the
/// offsets stay valid for the original text); `whole_word=true` requires the
/// match to be delimited by non-word characters.
fn find_text_matches(
    text: &str,
    query: &str,
    match_case: bool,
    whole_word: bool,
) -> Vec<(usize, usize)> {
    let chars: Vec<char> = text.chars().collect();
    let needle: Vec<char> = query.chars().collect();
    if needle.is_empty() || chars.len() < needle.len() {
        return Vec::new();
    }
    let mut matches = Vec::new();
    for start in 0..=(chars.len() - needle.len()) {
        let hit = needle.iter().enumerate().all(|(offset, expected)| {
            let found = chars[start + offset];
            if match_case {
                found == *expected
            } else {
                found.to_lowercase().eq(expected.to_lowercase())
            }
        });
        if !hit {
            continue;
        }
        if whole_word {
            let before = start.checked_sub(1).map(|index| chars[index]);
            let after = chars.get(start + needle.len()).copied();
            if before.is_some_and(is_word_char) || after.is_some_and(is_word_char) {
                continue;
            }
        }
        matches.push((start, start + needle.len()));
    }
    matches
}

/// `true` for the characters `whole_word` treats as word characters (the same
/// rule Grep's `whole_word` uses).
fn is_word_char(value: char) -> bool {
    value.is_alphanumeric() || value == '_'
}

/// The match with up to [`SEARCH_CONTEXT_CHARS`] characters on each side
/// (truncated sides carry a leading/trailing `…`).
fn search_context(chars: &[char], start: usize, end: usize) -> String {
    let from = start.saturating_sub(SEARCH_CONTEXT_CHARS);
    let to = (end + SEARCH_CONTEXT_CHARS).min(chars.len());
    let mut context = String::new();
    if from > 0 {
        context.push('…');
    }
    context.extend(&chars[from..to]);
    if to < chars.len() {
        context.push('…');
    }
    context
}

/// Collects the hits of one searched text into `hits`, adding `location` keys
/// (e.g. `paragraph_index`) plus `position`/`context` per hit. Returns the
/// number of matches found.
fn collect_search_hits(
    text: &str,
    location: &[(&str, usize)],
    request: &SearchRequest,
    hits: &mut Vec<serde_json::Value>,
) -> usize {
    let chars: Vec<char> = text.chars().collect();
    let mut count = 0usize;
    for (start, end) in
        find_text_matches(text, &request.query, request.match_case, request.whole_word)
    {
        count += 1;
        let mut hit = serde_json::Map::new();
        for (name, value) in location {
            hit.insert((*name).to_string(), serde_json::json!(value));
        }
        hit.insert("position".to_string(), serde_json::json!(start));
        hit.insert(
            "context".to_string(),
            serde_json::json!(search_context(&chars, start, end)),
        );
        hits.push(serde_json::Value::Object(hit));
    }
    count
}

/// One `read_mode="search"` request: the query plus the matcher options.
struct SearchRequest {
    query: String,
    match_case: bool,
    whole_word: bool,
    /// `0` = every hit, `n` = the n-th hit (the `replace_text` convention; an
    /// absent value is `1` = the first hit).
    occurrence: usize,
}

impl SearchRequest {
    /// Reads the search parameters of one call; a missing `find_text` is the
    /// caller-visible error of `read_mode="search"`.
    fn from_params(params: &OfficeParams) -> Result<Self, String> {
        let Some(query) =
            crate::mcp::tools::office::docx_content::non_empty(params.find_text.as_deref())
        else {
            return Err("find_text is required for read_mode=\"search\".".to_string());
        };
        Ok(Self {
            query: query.to_string(),
            match_case: params.match_case.unwrap_or(false),
            whole_word: params.whole_word.unwrap_or(false),
            occurrence: match params.occurrence {
                Some(0) => 0,
                Some(value) => value,
                None => 1,
            },
        })
    }
}

/// The `read_mode=search` payload: the occurrence filter (`0` = every hit,
/// `n` = the n-th hit) plus the counts and the truncation flag.
fn search_result(
    canonical_display: &str,
    format: &str,
    request: &SearchRequest,
    total: usize,
    hits: Vec<serde_json::Value>,
) -> serde_json::Value {
    let (returned, truncated) = if request.occurrence == 0 {
        let truncated = hits.len() > OUTLINE_MAX_ENTRIES;
        let mut selected = hits;
        selected.truncate(OUTLINE_MAX_ENTRIES);
        (selected, truncated)
    } else {
        let mut selected = hits
            .into_iter()
            .nth(request.occurrence - 1)
            .into_iter()
            .collect::<Vec<_>>();
        // The single-hit mode reports the hit's own position in the match list.
        if request.occurrence > total {
            selected.clear();
        }
        (selected, false)
    };
    let mut result = serde_json::json!({
        "path": canonical_display,
        "success": true,
        "format": format,
        "query": request.query,
        "match_case": request.match_case,
        "whole_word": request.whole_word,
        "occurrence": request.occurrence,
        "total_matches": total,
        "count": returned.len(),
        "matches": returned,
    });
    if truncated {
        result["truncated"] = serde_json::json!(true);
        result["note"] = serde_json::json!(format!(
            "showing the first {} of {total} match(es); narrow the query or use occurrence to address one match.",
            OUTLINE_MAX_ENTRIES
        ));
    }
    result
}

/// `read_mode=paragraph` (DOCX only, F-O11): one top-level paragraph by its
/// `[pN]` index — full text, style id and heading facts, in the same
/// enumeration `read_mode=outline` reports.
pub(crate) async fn read_docx_paragraph(
    path_ref: &Path,
    _original_path: &str,
    paragraph_index: Option<usize>,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    tracing::info!(path = %path_ref.display(), mode = "docx_paragraph", "Processing DOCX document");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    let Some(paragraph_index) = paragraph_index else {
        // N05: the mode's own guard uses the read face's structured channel.
        return read_error_payload(
            _original_path,
            "paragraph_index is required for read_mode=\"paragraph\".".to_string(),
        );
    };
    check_file_size(path_ref).await?;
    if get_file_extension(path_ref).unwrap_or_default() == "docx" {
        if let Err(e) = check_office_uncompressed_size(path_ref, MAX_OFFICE_UNCOMPRESSED_SIZE) {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    }
    let data = match tokio::fs::read(path_ref).await {
        Ok(data) => data,
        Err(e) => {
            let r = err_result(_original_path, tool_err!("read DOCX file", e));
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    };
    let paragraphs = tokio::task::spawn_blocking(move || extract_docx_paragraphs(&data))
        .await
        .map_err(|e| format!("Task error: {}", e))?;
    let paragraphs = match paragraphs {
        Ok(paragraphs) => paragraphs,
        Err(e) => {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    };
    let count = paragraphs.len();
    let Some(paragraph) = paragraphs.get(paragraph_index) else {
        let r = err_result(
            _original_path,
            format!(
                "paragraph_index {paragraph_index} is out of range (the document has {count} paragraph(s))."
            ),
        );
        let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
        return Ok(vec![rmcp::model::ContentBlock::text(json)]);
    };
    let result = paragraph_json(&canonical_display, paragraph, count);
    Ok(vec![rmcp::model::ContentBlock::text(result.to_string())])
}

/// One `read_mode=paragraph` hit as JSON.
fn paragraph_json(path: &str, paragraph: &OutlineParagraph, count: usize) -> serde_json::Value {
    serde_json::json!({
        "path": path,
        "success": true,
        "format": "docx_paragraph",
        "paragraph_index": paragraph.index(),
        "paragraphs": count,
        "style": paragraph.style(),
        "heading": paragraph.is_heading(),
        "heading_level": paragraph.heading(),
        "text": paragraph.text(),
    })
}

/// `read_mode=search` on a DOCX (F-O11): every hit of `find_text` with its
/// top-level `paragraph_index`, the character position inside that paragraph
/// and a context window.
pub(crate) async fn read_docx_search(
    path_ref: &Path,
    _original_path: &str,
    params: &OfficeParams,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    tracing::info!(path = %path_ref.display(), mode = "docx_search", "Processing DOCX document");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    let request = match SearchRequest::from_params(params) {
        Ok(request) => request,
        // N05: a guard of the read face reports through the structured channel.
        Err(e) => return read_error_payload(_original_path, e),
    };
    check_file_size(path_ref).await?;
    if get_file_extension(path_ref).unwrap_or_default() == "docx" {
        if let Err(e) = check_office_uncompressed_size(path_ref, MAX_OFFICE_UNCOMPRESSED_SIZE) {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    }
    let data = match tokio::fs::read(path_ref).await {
        Ok(data) => data,
        Err(e) => {
            let r = err_result(_original_path, tool_err!("read DOCX file", e));
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    };
    let paragraphs = tokio::task::spawn_blocking(move || extract_docx_paragraphs(&data))
        .await
        .map_err(|e| format!("Task error: {}", e))?;
    let paragraphs = match paragraphs {
        Ok(paragraphs) => paragraphs,
        Err(e) => {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    };
    let mut hits = Vec::new();
    let mut total = 0usize;
    for paragraph in &paragraphs {
        total += collect_search_hits(
            paragraph.text(),
            &[("paragraph_index", paragraph.index())],
            &request,
            &mut hits,
        );
    }
    let result = search_result(&canonical_display, "docx_search", &request, total, hits);
    Ok(vec![rmcp::model::ContentBlock::text(result.to_string())])
}

/// `read_mode=search` on a PPTX (F-O11): every hit of `find_text` with the
/// `slide_index` + `shape_index` addressing `read_mode=outline` reports, the
/// character position inside that shape's text and a context window.
pub(crate) async fn read_pptx_search(
    path_ref: &Path,
    _original_path: &str,
    params: &OfficeParams,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    tracing::info!(path = %path_ref.display(), mode = "pptx_search", "Processing PPTX document");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    let request = match SearchRequest::from_params(params) {
        Ok(request) => request,
        // N05: a guard of the read face reports through the structured channel.
        Err(e) => return read_error_payload(_original_path, e),
    };
    check_file_size(path_ref).await?;
    let data = match tokio::fs::read(path_ref).await {
        Ok(data) => data,
        Err(e) => {
            let r = err_result(_original_path, tool_err!("read PPTX file", e));
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    };
    let searched = tokio::task::spawn_blocking({
        let request = SearchRequest {
            query: request.query.clone(),
            match_case: request.match_case,
            whole_word: request.whole_word,
            occurrence: request.occurrence,
        };
        move || search_pptx_text(&data, &request)
    })
    .await
    .map_err(|e| format!("Task error: {}", e))?;
    let (total, hits) = match searched {
        Ok(found) => found,
        Err(e) => {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    };
    let result = search_result(&canonical_display, "pptx_search", &request, total, hits);
    Ok(vec![rmcp::model::ContentBlock::text(result.to_string())])
}

/// Searches every slide shape of a PPTX and returns the match count plus the
/// hit list. Shape text and shape order come from [`outline_shape_texts`], so
/// `slide_index`/`shape_index` name the same shapes `read_mode=outline` lists.
fn search_pptx_text(
    data: &[u8],
    request: &SearchRequest,
) -> Result<(usize, Vec<serde_json::Value>), String> {
    let package = ppt_rs::opc::Package::open_reader(std::io::Cursor::new(data.to_vec()))
        .map_err(|e| format!("PPTX open error: {}", e))?;
    let slide_parts =
        pptx_package::slide_part_paths(&package).unwrap_or_else(|| fallback_slide_parts(&package));
    let mut hits = Vec::new();
    let mut total = 0usize;
    for (slide_index, part) in slide_parts.iter().enumerate() {
        let Some(xml) = package.get_part_string(part) else {
            continue;
        };
        let root = XmlParser::parse_str(&xml).map_err(|e| tool_err!("parse slide XML", e))?;
        let parsed = SlideParser::parse(&xml).map_err(|e| tool_err!("parse slide", e))?;
        let nodes = pptx_content::shape_nodes(&root).map_err(|e| {
            format!(
                "Failed to address the shapes of slide {}: {}",
                slide_index + 1,
                e
            )
        })?;
        for (shape_index, text) in outline_shape_texts(&nodes, &parsed).iter().enumerate() {
            total += collect_search_hits(
                text,
                &[("slide_index", slide_index), ("shape_index", shape_index)],
                request,
                &mut hits,
            );
        }
    }
    Ok((total, hits))
}

pub(crate) async fn read_office_format(
    path_ref: &Path,
    _original_path: &str,
    fmt: OfficeFormat,
    sheet_name: Option<&str>,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    let format_str = format!("{:?}", fmt).to_lowercase();
    tracing::info!(path = %path_ref.display(), mode = %format_str, "Processing office document");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    check_file_size(path_ref).await?;
    if fmt == OfficeFormat::Xlsx {
        if let Err(e) = check_office_uncompressed_size(path_ref, MAX_OFFICE_UNCOMPRESSED_SIZE) {
            let r = err_result(_original_path, e);
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    }

    let data = match tokio::fs::read(path_ref).await {
        Ok(d) => d,
        Err(e) => {
            let r = err_result(_original_path, tool_err!("read file", e));
            let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
            return Ok(vec![rmcp::model::ContentBlock::text(json)]);
        }
    };
    if fmt == OfficeFormat::Xls {
        match extract_text_from_bytes(&data, fmt, sheet_name) {
            Ok(text) => {
                let r = text_result(canonical_display, text, &format_str);
                let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                Ok(vec![rmcp::model::ContentBlock::text(json)])
            }
            Err(e) => {
                let r = err_result(_original_path, format!("XLS extraction failed: {}", e));
                let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                Ok(vec![rmcp::model::ContentBlock::text(json)])
            }
        }
    } else {
        match extract_text_from_bytes(&data, fmt, sheet_name) {
            Ok(text) => {
                let r = text_result(canonical_display, text, &format_str);
                let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                Ok(vec![rmcp::model::ContentBlock::text(json)])
            }
            Err(e) => {
                let r = err_result(_original_path, format!("Format extraction failed: {}", e));
                let json = serde_json::to_string_pretty(&r).map_err(|e| e.to_string())?;
                Ok(vec![rmcp::model::ContentBlock::text(json)])
            }
        }
    }
}

/// Structured `success:false` payload of the read face (P3-2 / N-3).
///
/// Every refusal — a parameter guard as well as a path/file failure — is
/// delivered as this JSON instead of bare text on a channel whose
/// `isError == false` reads as success to a caller that keys off it.
fn read_error_payload(
    path: &str,
    error: String,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    let payload = serde_json::json!({
        "path": path,
        "success": false,
        "format": "office_read",
        "error": error,
    });
    Ok(vec![rmcp::model::ContentBlock::text(
        serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?,
    )])
}

/// `operation="read"` entry point: maps `file_type` + `read_mode` onto the
/// migrated extraction functions (old Read modes doc_text/ppt_text/pdf_text/
/// doc_images/ppt_images/pdf_images/doc_with_images/xlsx/xls/ipynb text).
///
/// Read paths stay unrestricted (`resolve_read_path`), matching the previous
/// Read behaviour for office files.
pub(crate) async fn handle_read(
    params: &OfficeParams,
    working_dir: &Path,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    // N05: every parameter guard of the read face travels through
    // `read_error_payload`, the same structured `success:false` channel as a
    // missing file — bare text on a channel whose `isError == false` reads as a
    // successful result to a caller that keys off it.
    // P3-A: an empty `blocks` array counts as "not provided".
    if crate::mcp::tools::office::blocks_provided(params.blocks.as_deref()) {
        return read_error_payload(
            &params.path,
            "'blocks' is only supported by operation=\"create\"/\"insert\"/\"replace\"; \
             operation=\"read\" does not consume it."
                .to_string(),
        );
    }
    // P2-2: reject the batch-2 edit-only parameters instead of dropping them.
    if params.format_options.is_some() {
        return read_error_payload(
            &params.path,
            "'format_options' is only supported by operation=\"format\"; \
             operation=\"read\" does not consume it."
                .to_string(),
        );
    }
    if params.table_options.is_some() {
        return read_error_payload(
            &params.path,
            "'table_options' is only supported by operation=\"insert_table\"; \
             operation=\"read\" does not consume it."
                .to_string(),
        );
    }
    let file_type = params
        .file_type
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase();
    if file_type.is_empty() {
        return read_error_payload(
            &params.path,
            "file_type is required for operation=\"read\" (docx|pptx|xlsx|pdf|ipynb).".to_string(),
        );
    }
    // Validate parameters before touching the filesystem. `outline` /
    // `comments` / `layouts` (round 6) are only offered for the modern ZIP
    // formats; `info` (r6-pdf-a for PDF, r6-office4e for the OOXML family)
    // reports the family-specific payload.
    let valid_modes = match file_type.as_str() {
        "docx" => "text|with_images|images|outline|comments|info|paragraph|search",
        "doc" => "text|with_images|images",
        "pptx" => "text|images|outline|info|layouts|search",
        "ppt" => "text|images",
        "xlsx" => "text|info",
        "xls" => "text",
        "ipynb" => "text|info",
        "pdf" => "text|images|info",
        _ => {
            return read_error_payload(
                &params.path,
                format!("Invalid file_type '{}': use docx|pptx|xlsx|pdf|ipynb.", file_type),
            );
        }
    };
    let read_mode = params
        .read_mode
        .as_deref()
        .map(str::trim)
        .unwrap_or("text")
        .to_ascii_lowercase();
    if !valid_modes.split('|').any(|m| m == read_mode) {
        return read_error_payload(
            &params.path,
            format!(
                "Invalid read_mode '{}' for file_type=\"{}\": use read_mode=\"{}\".",
                read_mode, file_type, valid_modes
            ),
        );
    }
    // r6-office-56 (F-O11): the index anchor and the search matcher belong to
    // exactly one read mode each — any other mode receiving them would ignore
    // them silently (same principle as the edit-face guards).
    if params.paragraph_index.is_some() && read_mode != "paragraph" {
        return read_error_payload(
            &params.path,
            format!(
                "'paragraph_index' is only used by read_mode=\"paragraph\" (got \"{}\"; it is the DOCX document index, not the edit-face paragraph anchor here).",
                read_mode
            ),
        );
    }
    for (name, provided) in [
        ("find_text", params.find_text.is_some()),
        ("occurrence", params.occurrence.is_some()),
        ("match_case", params.match_case.is_some()),
        ("whole_word", params.whole_word.is_some()),
    ] {
        if provided && read_mode != "search" {
            return read_error_payload(
                &params.path,
                format!(
                    "'{}' is only used by read_mode=\"search\" (got \"{}\").",
                    name, read_mode
                ),
            );
        }
    }
    // r6-office-56 (P2-1 fix round): `chart_data` belongs to
    // operation="set_chart_data" — the read face would otherwise drop it
    // silently (the edit-face guard never runs for operation="read").
    if params.chart_data.is_some() {
        return read_error_payload(
            &params.path,
            "'chart_data' is only supported by operation=\"set_chart_data\"; operation=\"read\" does not consume it."
                .to_string(),
        );
    }
    // P3-1 (RUN-2B): `page_index` selects one page of a PDF text read; every
    // other read would drop it silently, so it fails loudly there. N-3: the
    // refusal uses the structured `success:false` channel of the read face
    // instead of bare text that a caller cannot tell from a success.
    if params.page_index.is_some() && !(file_type == "pdf" && read_mode == "text") {
        return read_error_payload(
            &params.path,
            format!(
                "'page_index' is only used by operation=\"read\" with file_type=\"pdf\" and read_mode=\"text\" (got file_type=\"{}\", read_mode=\"{}\").",
                file_type, read_mode
            ),
        );
    }
    // r6-pdf-a: `password` is in scope for read only with file_type=pdf.
    if params.password.is_some() && file_type != "pdf" {
        return read_error_payload(
            &params.path,
            format!(
                "'password' is only supported by operation=\"read\" with file_type=\"pdf\" (got \"{}\").",
                file_type
            ),
        );
    }
    // r6-pdf-a P2-1: every edit-only PDF parameter fails loudly instead of
    // being silently ignored (plan §2.1 guard rule).
    for (name, provided) in [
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
            return read_error_payload(
                &params.path,
                format!(
                    "'{}' is only supported by PDF edit operations; operation=\"read\" does not consume it.",
                    name
                ),
            );
        }
    }

    // D19: a missing file is reported through the same structured channel as
    // every other read failure instead of an MCP transport error (-32603).
    let path_ref = match resolve_read_path(&params.path, working_dir).await {
        Ok(path) => path,
        Err(e) => return read_error_payload(&params.path, e),
    };
    if !path_ref.is_file() {
        // P3-2 (RUN-2B): same structured channel as the missing-file case
        // above instead of a bare text line on the MCP error channel.
        return read_error_payload(
            &params.path,
            format!("Path '{}' is not a file", params.path),
        );
    }
    let ext = get_file_extension(&path_ref).unwrap_or_default();
    let original_path = params.path.as_str();

    match file_type.as_str() {
        "docx" => match read_mode.as_str() {
            "with_images" => read_docx_with_images_mode(&path_ref, original_path).await,
            "images" => read_docx_images_mode(&path_ref, original_path).await,
            "outline" => read_docx_outline(&path_ref, original_path).await,
            "comments" => read_docx_comments(&path_ref, original_path).await,
            "info" => read_office_info(&path_ref, original_path, "docx").await,
            "paragraph" => {
                read_docx_paragraph(&path_ref, original_path, params.paragraph_index).await
            }
            "search" => read_docx_search(&path_ref, original_path, params).await,
            _ => read_docx_text_mode(&path_ref, original_path).await,
        },
        "doc" => match read_mode.as_str() {
            "with_images" => read_docx_with_images_mode(&path_ref, original_path).await,
            "images" => read_docx_images_mode(&path_ref, original_path).await,
            _ => read_docx_text_mode(&path_ref, original_path).await,
        },
        "pptx" => match read_mode.as_str() {
            "images" => {
                read_pptx_images(
                    &path_ref,
                    original_path,
                    params.image_dpi,
                    params.image_format.as_deref(),
                )
                .await
            }
            "outline" => read_pptx_outline(&path_ref, original_path).await,
            "info" => read_office_info(&path_ref, original_path, "pptx").await,
            "layouts" => read_pptx_layouts(&path_ref, original_path).await,
            "search" => read_pptx_search(&path_ref, original_path, params).await,
            _ => read_pptx_text(&path_ref, original_path).await,
        },
        "ppt" => match read_mode.as_str() {
            "images" => {
                read_pptx_images(
                    &path_ref,
                    original_path,
                    params.image_dpi,
                    params.image_format.as_deref(),
                )
                .await
            }
            _ => read_pptx_text(&path_ref, original_path).await,
        },
        "xlsx" | "xls" => {
            if read_mode == "info" {
                read_office_info(&path_ref, original_path, "xlsx").await
            } else {
                let fmt = if ext == "xls" {
                    OfficeFormat::Xls
                } else {
                    OfficeFormat::Xlsx
                };
                read_office_format(&path_ref, original_path, fmt, params.sheet_name.as_deref())
                    .await
            }
        }
        "ipynb" => {
            if read_mode == "info" {
                read_office_info(&path_ref, original_path, "ipynb").await
            } else {
                read_office_format(
                    &path_ref,
                    original_path,
                    OfficeFormat::Ipynb,
                    params.sheet_name.as_deref(),
                )
                .await
            }
        }
        // "pdf" (the only remaining valid file_type)
        _ => match read_mode.as_str() {
            "images" => {
                read_pdf_images(
                    &path_ref,
                    original_path,
                    params.image_dpi,
                    params.image_format.as_deref(),
                    params.password.as_deref(),
                )
                .await
            }
            "info" => read_pdf_info(&path_ref, original_path, params.password.as_deref()).await,
            _ => {
                read_pdf_text(
                    &path_ref,
                    original_path,
                    params.password.as_deref(),
                    params.page_index,
                )
                .await
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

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

    /// Build a DOCX whose single embedded media file is raw BMP bytes (the
    /// writer names it .png; readers must go by magic bytes).
    fn docx_with_bmp() -> Vec<u8> {
        let pic = docx_rs::Pic::new_with_dimensions(tiny_bmp_bytes(), 2, 2);
        let docx = docx_rs::Docx::new()
            .add_paragraph(docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_image(pic)));
        let mut cursor = std::io::Cursor::new(Vec::new());
        docx.build().pack(&mut cursor).unwrap();
        cursor.into_inner()
    }

    #[test]
    fn test_rendered_image_content_degrades_oversized_page() {
        let ok = rendered_image_content("Page 1", b"small", "image/png", 150);
        assert!(ok.as_image().is_some());
        assert_eq!(ok.as_image().unwrap().mime_type, "image/png");

        let huge = vec![0u8; (MEDIA_IMAGE_MAX_BYTES + 1) as usize];
        let degraded = rendered_image_content("Page 2", &huge, "image/png", 150);
        assert!(degraded.as_image().is_none());
        let text = degraded.as_text().expect("degraded page must be text");
        assert!(
            text.text.contains("Page 2 rendered too large"),
            "got: {}",
            text.text
        );
        assert!(
            text.text.contains("lower image_dpi (currently 150)"),
            "got: {}",
            text.text
        );
    }

    #[tokio::test]
    async fn test_docx_images_bmp_converted_to_png() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let file_path = temp_dir.path().join("bmp.docx");
        std::fs::write(&file_path, docx_with_bmp()).unwrap();

        let contents = read_docx_images_mode(&file_path, "bmp.docx").await.unwrap();
        let img = contents
            .first()
            .and_then(|c| c.as_image())
            .expect("first item should be an image block");
        assert_eq!(img.mime_type, "image/png");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&img.data)
            .expect("image data must be valid base64");
        assert!(
            image::load_from_memory(&decoded).is_ok(),
            "delivered bytes must be a decodable image"
        );

        let meta = contents
            .last()
            .and_then(|c| c.as_text())
            .expect("meta text");
        assert!(
            meta.text.contains("\"delivered_format\":\"image/png\""),
            "got: {}",
            meta.text
        );
        assert!(
            meta.text.contains("\"image_count\":1"),
            "got: {}",
            meta.text
        );
    }

    // ---- ⑤-6 4a: Office read face (T2/T3/T4/T5/T10) ----

    fn read_params(
        file_type: &str,
        path: &std::path::Path,
        read_mode: Option<&str>,
    ) -> OfficeParams {
        let mut params = crate::mcp::tools::office::test_fixtures::office_params("read", path);
        params.file_type = Some(file_type.to_string());
        params.read_mode = read_mode.map(str::to_string);
        params
    }

    /// D-9: fixtures go through the Office create face (the Write office face
    /// was removed in 4c-1).
    fn create_params(
        path: &std::path::Path,
        file_type: &str,
        markdown: Option<&str>,
        sheets: Option<Vec<crate::mcp::tools::write::SheetInput>>,
        slides: Option<Vec<crate::mcp::tools::write::SlideInput>>,
    ) -> OfficeParams {
        let mut params = read_params(file_type, path, None);
        params.operation = "create".to_string();
        params.markdown = markdown.map(str::to_string);
        params.sheets = sheets;
        params.slides = slides;
        params
    }

    async fn create_fixture(dir: &std::path::Path, params: OfficeParams) {
        let result = crate::mcp::tools::office::create::handle_create(params, dir)
            .await
            .expect("fixture creation should succeed");
        let text = first_text(&result.content);
        let v: serde_json::Value =
            serde_json::from_str(&text).expect("fixture create result should be JSON");
        assert_eq!(v["success"], true, "fixture creation failed: {text}");
    }

    /// N05: the `error` text of a structured read refusal — the JSON escapes
    /// the quotes the guard message itself carries.
    fn structured_error(contents: &[rmcp::model::ContentBlock]) -> String {
        let text = first_text(contents);
        serde_json::from_str::<serde_json::Value>(&text)
            .unwrap_or_else(|e| panic!("structured read payload expected: {e}: {text}"))["error"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    fn first_text(contents: &[rmcp::model::ContentBlock]) -> String {
        contents
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn test_check_office_uncompressed_size_rejects_non_zip() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let bad = temp_dir.path().join("bad.docx");
        std::fs::write(&bad, b"this is not a zip archive").unwrap();
        let err = check_office_uncompressed_size(&bad, MAX_OFFICE_UNCOMPRESSED_SIZE).unwrap_err();
        assert!(err.contains("read ZIP archive"), "got: {err}");

        let good = temp_dir.path().join("good.docx");
        std::fs::write(&good, docx_with_bmp()).unwrap();
        assert!(check_office_uncompressed_size(&good, MAX_OFFICE_UNCOMPRESSED_SIZE).is_ok());
    }

    #[tokio::test]
    async fn test_office_read_rejects_blocks() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("blocks.docx");
        let docx = docx_rs::Docx::new().add_paragraph(
            docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("plain")),
        );
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .unwrap();
        std::fs::write(&docx_path, output).unwrap();

        let mut params = read_params("docx", &docx_path, None);
        params.blocks = Some(vec![
            crate::mcp::tools::office::docx_content::ContentBlock::PageBreak,
        ]);
        let contents = handle_read(&params, temp_dir.path()).await.unwrap();
        let error = structured_error(&contents);
        assert!(
            error.contains("'blocks' is only supported by operation=\"create\"/\"insert\"/\"replace\""),
            "got: {error}"
        );
    }

    #[tokio::test]
    async fn test_office_read_empty_blocks_array_is_not_rejected() {
        // P3-A: `blocks: []` counts as "not provided", so read returns content.
        let temp_dir = tempfile::TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("empty-blocks.docx");
        let docx = docx_rs::Docx::new().add_paragraph(
            docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("readable text")),
        );
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .unwrap();
        std::fs::write(&docx_path, output).unwrap();

        let mut params = read_params("docx", &docx_path, None);
        params.blocks = Some(Vec::new());
        let contents = handle_read(&params, temp_dir.path()).await.unwrap();
        let text = first_text(&contents);
        assert!(text.contains("readable text"), "got: {text}");
    }

    #[tokio::test]
    async fn test_office_read_rejects_format_options_and_table_options() {
        // P2-2: the batch-2 edit-only parameters are rejected with a hint
        // instead of being silently dropped by the read face.
        let temp_dir = tempfile::TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("param-guard.docx");

        let mut params = read_params("docx", &docx_path, None);
        params.format_options =
            Some(serde_json::from_str(r#"{"text":{"bold":true}}"#).expect("format options"));
        let contents = handle_read(&params, temp_dir.path()).await.unwrap();
        let error = structured_error(&contents);
        assert!(
            error.contains("'format_options' is only supported by operation=\"format\""),
            "got: {error}"
        );

        let mut params = read_params("docx", &docx_path, None);
        params.table_options =
            Some(serde_json::from_str(r#"{"header":true}"#).expect("table options"));
        let contents = handle_read(&params, temp_dir.path()).await.unwrap();
        let error = structured_error(&contents);
        assert!(
            error.contains("'table_options' is only supported by operation=\"insert_table\""),
            "got: {error}"
        );

        // 修正轮 P2-1: the same rule for the batch-5 `chart_data` (the edit
        // face guard never runs for operation="read").
        let mut params = read_params("docx", &docx_path, None);
        params.chart_data = Some(
            serde_json::from_str(r#"{"categories":["Q1"],"series":[{"name":"s","values":[1.0]}]}"#)
                .expect("chart data"),
        );
        let contents = handle_read(&params, temp_dir.path()).await.unwrap();
        let error = structured_error(&contents);
        assert!(
            error.contains("'chart_data' is only supported by operation=\"set_chart_data\""),
            "got: {error}"
        );
    }

    #[tokio::test]
    async fn test_office_read_docx_roundtrip() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("roundtrip.docx");
        let markdown = "# Roundtrip Title\n\n| Name | Value |\n| --- | --- |\n| alpha | 1 |";
        create_fixture(
            temp_dir.path(),
            create_params(&docx_path, "docx", Some(markdown), None, None),
        )
        .await;

        let params = read_params("docx", &docx_path, None);
        let contents = handle_read(&params, temp_dir.path()).await.unwrap();
        let text = first_text(&contents);
        assert!(text.contains("Roundtrip Title"), "got: {text}");
        assert!(text.contains("alpha"), "got: {text}");
        assert!(text.contains("\"success\": true"), "got: {text}");
    }

    #[tokio::test]
    async fn test_office_read_pptx_roundtrip() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let pptx_path = temp_dir.path().join("roundtrip.pptx");
        create_fixture(
            temp_dir.path(),
            create_params(
                &pptx_path,
                "pptx",
                None,
                None,
                Some(vec![crate::mcp::tools::write::SlideInput {
                    title: Some("Slide One".to_string()),
                    content: Some(vec!["bullet A".to_string(), "bullet B".to_string()]),
                    layout: None,
                    elements: None,
                    notes: None,
                }]),
            ),
        )
        .await;

        let text_contents = handle_read(&read_params("pptx", &pptx_path, None), temp_dir.path())
            .await
            .unwrap();
        let text = first_text(&text_contents);
        // create 路径的形状名为 Title/Content，必触发上游 all_text() 双计；
        // 每段文本必须恰出现 1 次（修复前为 2 次）。
        assert_eq!(text.matches("Slide One").count(), 1, "got: {text}");
        assert_eq!(text.matches("bullet A").count(), 1, "got: {text}");
        assert_eq!(text.matches("bullet B").count(), 1, "got: {text}");

        let image_contents = handle_read(
            &read_params("pptx", &pptx_path, Some("images")),
            temp_dir.path(),
        )
        .await
        .unwrap();
        let meta = image_contents
            .last()
            .and_then(|c| c.as_text())
            .expect("ppt_images meta")
            .text
            .clone();
        assert!(meta.contains("ppt_images"), "got: {meta}");
    }

    /// Reads one entry of a DOCX/PPTX (test helper).
    fn read_zip_entry(path: &std::path::Path, name: &str) -> String {
        use std::io::Read;
        let file = std::fs::File::open(path).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut entry = archive.by_name(name).unwrap();
        let mut text = String::new();
        entry.read_to_string(&mut text).unwrap();
        text
    }

    /// The `content` field of a read result (the outline JSON carries it
    /// escaped; assertions need the raw text).
    fn outline_text(contents: &[rmcp::model::ContentBlock]) -> String {
        let json = first_text(contents);
        let value: serde_json::Value = serde_json::from_str(&json).expect("read result JSON");
        value
            .get("content")
            .and_then(|content| content.as_str())
            .unwrap_or_default()
            .to_string()
    }

    /// fix2-office 批 7 (F-D10): the outline's paragraph/table indices drive
    /// `format` and `set_cell` directly (end-to-end).
    #[tokio::test]
    async fn test_office_read_docx_outline_indices_drive_edit() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("outline.docx");
        let markdown =
            "# Roundtrip Title\n\n## Section\n\nbody alpha\n\n| A | B |\n| --- | --- |\n| a1 | b1 |";
        create_fixture(
            temp_dir.path(),
            create_params(&docx_path, "docx", Some(markdown), None, None),
        )
        .await;

        let contents = handle_read(
            &read_params("docx", &docx_path, Some("outline")),
            temp_dir.path(),
        )
        .await
        .unwrap();
        let text = outline_text(&contents);
        assert!(text.contains("## DOCX Outline"), "got: {text}");
        assert!(text.contains("TOC field: no"), "got: {text}");
        // 标题树按 style_id 判标题（P0-A 修复后的产物含真实 Heading 样式）。
        assert!(text.contains("[p0] # \"Roundtrip Title\""), "got: {text}");
        assert!(text.contains("(Heading1)"), "got: {text}");
        assert!(text.contains("[t0] 2x2"), "got: {text}");

        // body alpha 的段落索引从 outline 读出，再用它驱动 format。
        let body_line = text
            .lines()
            .find(|line| line.contains("\"body alpha\""))
            .expect("body paragraph line");
        let paragraph_index: usize = body_line
            .split("[p")
            .nth(1)
            .and_then(|rest| rest.split(']').next())
            .expect("paragraph index")
            .parse()
            .expect("numeric paragraph index");

        let before_bold = read_zip_entry(&docx_path, "word/document.xml")
            .matches("<w:b")
            .count();
        let mut op = read_params("docx", &docx_path, None);
        op.operation = "format".to_string();
        op.format_options = Some(
            serde_json::from_str(&format!(
                r#"{{"text":{{"bold":true}},"target_ref":{{"paragraph_index":{paragraph_index}}}}}"#
            ))
            .expect("format options"),
        );
        let result = crate::mcp::tools::office::edit::handle_edit(op, temp_dir.path())
            .await
            .unwrap();
        let result_text = first_text(&result.content);
        assert!(
            result_text.contains("\"success\": true"),
            "got: {result_text}"
        );
        let after_bold = read_zip_entry(&docx_path, "word/document.xml")
            .matches("<w:b")
            .count();
        assert!(after_bold > before_bold, "bold must be applied");

        // 表索引同样来自 outline：set_cell 改第 1 行第 1 列。
        let mut op = read_params("docx", &docx_path, None);
        op.operation = "set_cell".to_string();
        op.table_index = Some(0);
        op.row_index = Some(1);
        op.col_index = Some(1);
        op.cell_text = Some("changed".to_string());
        let result = crate::mcp::tools::office::edit::handle_edit(op, temp_dir.path())
            .await
            .unwrap();
        let result_text = first_text(&result.content);
        assert!(
            result_text.contains("\"success\": true"),
            "got: {result_text}"
        );
        assert!(
            read_zip_entry(&docx_path, "word/document.xml").contains("changed"),
            "cell text must land"
        );
    }

    /// fix2-office 批 7 (F-P9): the pptx outline shape indices share one
    /// enumeration with `shape_index` (F-P8), text appears exactly once, and
    /// the reported index drives `format` directly.
    #[tokio::test]
    async fn test_office_read_pptx_outline_matches_shape_index() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let pptx_path = temp_dir.path().join("outline.pptx");
        create_fixture(
            temp_dir.path(),
            create_params(
                &pptx_path,
                "pptx",
                None,
                None,
                Some(vec![crate::mcp::tools::write::SlideInput {
                    title: Some("Slide One".to_string()),
                    content: Some(vec!["bullet A".to_string(), "bullet B".to_string()]),
                    layout: None,
                    elements: None,
                    notes: Some("speaker note".to_string()),
                }]),
            ),
        )
        .await;

        let contents = handle_read(
            &read_params("pptx", &pptx_path, Some("outline")),
            temp_dir.path(),
        )
        .await
        .unwrap();
        let text = outline_text(&contents);
        assert!(text.contains("## PPTX Outline"), "got: {text}");
        assert!(text.contains("Slides: 1"), "got: {text}");
        // 每段文本恰一次（P2-4 语义在 outline 上同样成立）。
        assert_eq!(text.matches("Slide One").count(), 1, "got: {text}");
        assert_eq!(text.matches("bullet A").count(), 1, "got: {text}");
        assert_eq!(text.matches("bullet B").count(), 1, "got: {text}");
        assert!(text.contains("rect,title]"), "got: {text}");
        assert!(text.contains("rect,body]"), "got: {text}");
        assert!(text.contains("- notes: \"speaker note\""), "got: {text}");

        // 与 F-P8 同源：outline 的形状条数 = shape_nodes 枚举条数。
        let package = ppt_rs::opc::Package::open(&pptx_path).unwrap();
        let part = pptx_package::slide_part_paths(&package).unwrap()[0].clone();
        let xml = package.get_part_string(&part).unwrap();
        let root = XmlParser::parse_str(&xml).unwrap();
        let nodes = pptx_content::shape_nodes(&root).unwrap();
        let shape_lines = text
            .lines()
            .filter(|line| line.starts_with("- shape["))
            .count();
        assert_eq!(shape_lines, nodes.len(), "got: {text}");

        // 用 outline 报告的 shape 索引驱动 format（Content 形状）。
        let content_line = text
            .lines()
            .find(|line| line.contains("\"Content\""))
            .expect("content shape line");
        let shape_index: usize = content_line
            .split("shape[")
            .nth(1)
            .and_then(|rest| rest.split(']').next())
            .expect("shape index")
            .parse()
            .expect("numeric shape index");
        let mut op = read_params("pptx", &pptx_path, None);
        op.operation = "format".to_string();
        op.shape_index = Some(shape_index);
        op.format_options =
            Some(serde_json::from_str(r#"{"text":{"bold":true}}"#).expect("format options"));
        let result = crate::mcp::tools::office::edit::handle_edit(op, temp_dir.path())
            .await
            .unwrap();
        let result_text = first_text(&result.content);
        assert!(
            result_text.contains("\"success\": true"),
            "got: {result_text}"
        );
    }

    /// `outline` is only offered for the modern ZIP formats (docx/pptx); the
    /// legacy `.doc`/`.ppt` file types keep their mode sets.
    #[tokio::test]
    async fn test_office_read_outline_rejected_for_legacy_formats() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("legacy.doc");
        std::fs::write(&path, b"not a real doc").unwrap();
        let contents = handle_read(&read_params("doc", &path, Some("outline")), temp_dir.path())
            .await
            .unwrap();
        let text = first_text(&contents);
        assert!(text.contains("Invalid read_mode 'outline'"), "got: {text}");
        assert!(text.contains("text|with_images|images"), "got: {text}");
    }

    #[tokio::test]
    async fn test_office_read_xlsx_sheet_name() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let xlsx_path = temp_dir.path().join("data.xlsx");
        create_fixture(
            temp_dir.path(),
            create_params(
                &xlsx_path,
                "xlsx",
                None,
                Some(vec![crate::mcp::tools::write::SheetInput {
                    name: "Data".to_string(),
                    rows: vec![
                        vec!["alpha".to_string(), "1".to_string()],
                        vec!["beta".to_string(), "2".to_string()],
                    ],
                }]),
                None,
            ),
        )
        .await;

        let mut params = read_params("xlsx", &xlsx_path, None);
        params.sheet_name = Some("Data".to_string());
        let contents = handle_read(&params, temp_dir.path()).await.unwrap();
        let text = first_text(&contents);
        assert!(text.contains("alpha"), "got: {text}");
        assert!(text.contains("beta"), "got: {text}");

        let mut params = read_params("xlsx", &xlsx_path, None);
        params.sheet_name = Some("MissingSheet".to_string());
        let contents = handle_read(&params, temp_dir.path()).await.unwrap();
        let text = first_text(&contents);
        assert!(text.contains("not found"), "got: {text}");
    }

    /// T10: fake a ZIP bomb by rewriting the declared uncompressed size in the
    /// central directory (offset 24 of the CDH); the read path must refuse it.
    fn patch_declared_uncompressed_size(mut bytes: Vec<u8>, fake: u32) -> Vec<u8> {
        let pos = bytes
            .windows(4)
            .position(|w| w == b"PK\x01\x02")
            .expect("central directory header");
        bytes[pos + 24..pos + 28].copy_from_slice(&fake.to_le_bytes());
        bytes
    }

    #[tokio::test]
    async fn test_office_read_zip_bomb_rejected() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let bomb = temp_dir.path().join("bomb.docx");
        let patched = patch_declared_uncompressed_size(docx_with_bmp(), 600 * 1024 * 1024);
        std::fs::write(&bomb, patched).unwrap();

        let contents = handle_read(&read_params("docx", &bomb, None), temp_dir.path())
            .await
            .unwrap();
        let text = first_text(&contents);
        assert!(text.contains("exceeds maximum allowed"), "got: {text}");
        assert!(text.contains("\"success\": false"), "got: {text}");
    }

    /// D19: a missing file answers through the structured error payload
    /// instead of an MCP transport error (-32603).
    #[tokio::test]
    async fn test_office_read_missing_file_is_a_structured_error() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let missing = temp_dir.path().join("nope.docx");
        let contents = handle_read(&read_params("docx", &missing, None), temp_dir.path())
            .await
            .expect("structured result, not a transport error");
        let text = first_text(&contents);
        assert!(text.contains("\"success\": false"), "got: {text}");
        assert!(text.contains("does not exist"), "got: {text}");
        assert!(text.contains("office_read"), "got: {text}");
    }

    // ---- r6-pdf-a: read_mode=info + encrypted PDFs (plan §2.4/§2.5) ----

    fn info_json(text: &str) -> serde_json::Value {
        serde_json::from_str(text).expect("info result JSON")
    }

    #[tokio::test]
    async fn test_office_read_pdf_info_full_fields_and_custom() {
        use crate::mcp::tools::office::test_fixtures::{set_test_pdf_info, write_test_pdf};

        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("info.pdf");
        write_test_pdf(&path, &["A", "B"]);
        set_test_pdf_info(
            &path,
            &[
                ("Title", lopdf::text_string("中文标题")),
                ("Author", lopdf::text_string("张三")),
                ("Subject", lopdf::text_string("subject")),
                ("Keywords", lopdf::text_string("k1,k2")),
                ("Creator", lopdf::text_string("creator")),
                ("Producer", lopdf::text_string("producer")),
                (
                    "CreationDate",
                    lopdf::text_string("D:20260102030405+08'00'"),
                ),
                ("ModDate", lopdf::text_string("D:20260102030405+08'00'")),
                ("CustomKey", lopdf::text_string("custom value")),
                ("NonTextKey", lopdf::Object::Integer(7)),
            ],
        );

        let contents = handle_read(&read_params("pdf", &path, Some("info")), temp_dir.path())
            .await
            .unwrap();
        let v = info_json(&first_text(&contents));
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["format"], "pdf_info", "{v}");
        assert_eq!(v["page_count"], 2, "{v}");
        assert_eq!(v["pdf_version"], "1.5", "{v}");
        assert_eq!(v["encrypted"], false, "{v}");
        assert_eq!(v["properties"]["title"], "中文标题", "{v}");
        assert_eq!(v["properties"]["author"], "张三", "{v}");
        assert_eq!(v["properties"]["subject"], "subject", "{v}");
        assert_eq!(v["properties"]["keywords"], "k1,k2", "{v}");
        assert_eq!(v["properties"]["creator"], "creator", "{v}");
        assert_eq!(v["properties"]["producer"], "producer", "{v}");
        assert_eq!(
            v["properties"]["creation_date"], "D:20260102030405+08'00'",
            "{v}"
        );
        assert_eq!(
            v["properties"]["modification_date"], "D:20260102030405+08'00'",
            "{v}"
        );
        assert_eq!(v["custom"]["CustomKey"], "custom value", "{v}");
        assert_eq!(v["custom_skipped"], 1, "{v}");
    }

    #[tokio::test]
    async fn test_office_read_pdf_info_missing_custom_limits() {
        use crate::mcp::tools::office::test_fixtures::{set_test_pdf_info, write_test_pdf};

        // No Info dictionary at all: empty blocks, no fake values.
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("noinfo.pdf");
        write_test_pdf(&path, &["A"]);
        let contents = handle_read(&read_params("pdf", &path, Some("info")), temp_dir.path())
            .await
            .unwrap();
        let v = info_json(&first_text(&contents));
        assert_eq!(v["format"], "pdf_info", "{v}");
        assert_eq!(v["page_count"], 1, "{v}");
        assert_eq!(v["properties"], serde_json::json!({}), "{v}");
        assert_eq!(v["custom"], serde_json::json!({}), "{v}");
        assert_eq!(v["custom_skipped"], 0, "{v}");

        // 60 custom keys: only the first 50 are reported; a 600-char value is
        // truncated with the `…` suffix.
        let long_value = "x".repeat(600);
        let mut entries: Vec<(String, lopdf::Object)> = Vec::new();
        for index in 0..60 {
            entries.push((format!("Key{index:03}"), lopdf::text_string("v")));
        }
        entries.push(("LongKey".to_string(), lopdf::text_string(&long_value)));
        let refs: Vec<(&str, lopdf::Object)> = entries
            .iter()
            .map(|(key, value)| (key.as_str(), value.clone()))
            .collect();
        set_test_pdf_info(&path, &refs);

        let contents = handle_read(&read_params("pdf", &path, Some("info")), temp_dir.path())
            .await
            .unwrap();
        let v = info_json(&first_text(&contents));
        let custom = v["custom"].as_object().expect("custom object");
        assert_eq!(custom.len(), 50, "custom is capped at 50 entries");
        // Key000..Key049 come first (insertion order), so LongKey is cut off.
        assert!(custom.contains_key("Key000"), "{v}");
        assert!(custom.contains_key("Key049"), "{v}");

        // A long value that does make the cap is truncated.
        let mut only_long = vec![("LongKey".to_string(), lopdf::text_string(&long_value))];
        only_long.push(("Key000".to_string(), lopdf::text_string("v")));
        let refs: Vec<(&str, lopdf::Object)> = only_long
            .iter()
            .map(|(key, value)| (key.as_str(), value.clone()))
            .collect();
        set_test_pdf_info(&path, &refs);
        let contents = handle_read(&read_params("pdf", &path, Some("info")), temp_dir.path())
            .await
            .unwrap();
        let v = info_json(&first_text(&contents));
        let truncated = v["custom"]["LongKey"].as_str().expect("long value");
        assert_eq!(truncated.chars().count(), 513, "512 chars + ellipsis");
        assert!(truncated.ends_with('…'), "{truncated}");
    }

    #[tokio::test]
    async fn test_office_read_pdf_encrypted_states() {
        use crate::mcp::tools::office::test_fixtures::{write_encrypted_test_pdf, write_test_pdf};

        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("enc.pdf");
        write_encrypted_test_pdf(&path, &["secret body"], "hunter2-secret", "owner-secret");

        // Missing password: fixed text, no password echo.
        let contents = handle_read(&read_params("pdf", &path, Some("info")), temp_dir.path())
            .await
            .unwrap();
        let v = info_json(&first_text(&contents));
        assert_eq!(v["success"], false, "{v}");
        assert_eq!(
            v["error"], "PDF is encrypted and requires a password; pass password=\"…\".",
            "{v}"
        );
        assert!(!v.to_string().contains("hunter2-secret"), "{v}");

        // Wrong password.
        let mut params = read_params("pdf", &path, Some("info"));
        params.password = Some("wrong-secret".to_string());
        let contents = handle_read(&params, temp_dir.path()).await.unwrap();
        let v = info_json(&first_text(&contents));
        assert_eq!(v["error"], "Incorrect password for encrypted PDF.", "{v}");
        assert!(!v.to_string().contains("wrong-secret"), "{v}");

        // Correct password: encrypted flag reported, password never echoed.
        let mut params = read_params("pdf", &path, Some("info"));
        params.password = Some("hunter2-secret".to_string());
        let contents = handle_read(&params, temp_dir.path()).await.unwrap();
        let v = info_json(&first_text(&contents));
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["encrypted"], true, "{v}");
        assert!(!v.to_string().contains("hunter2-secret"), "{v}");

        // Text mode: the same password handling and no echo.
        let mut params = read_params("pdf", &path, None);
        params.password = Some("hunter2-secret".to_string());
        let contents = handle_read(&params, temp_dir.path()).await.unwrap();
        let text = first_text(&contents);
        assert!(text.contains("secret body"), "got: {text}");
        assert!(!text.contains("hunter2-secret"), "{text}");

        let contents = handle_read(&read_params("pdf", &path, None), temp_dir.path())
            .await
            .unwrap();
        let text = first_text(&contents);
        assert!(
            text.contains("PDF is encrypted and requires a password"),
            "got: {text}"
        );

        // Empty user password: readable without a parameter.
        let empty_pwd = temp_dir.path().join("empty-pwd.pdf");
        write_encrypted_test_pdf(&empty_pwd, &["open body"], "", "owner-secret");
        let contents = handle_read(&read_params("pdf", &empty_pwd, None), temp_dir.path())
            .await
            .unwrap();
        let text = first_text(&contents);
        assert!(text.contains("open body"), "got: {text}");

        // Plain documents keep their previous behaviour.
        let plain = temp_dir.path().join("plain.pdf");
        write_test_pdf(&plain, &["plain body"]);
        let contents = handle_read(&read_params("pdf", &plain, None), temp_dir.path())
            .await
            .unwrap();
        assert!(first_text(&contents).contains("plain body"));
    }

    #[tokio::test]
    async fn test_office_read_pdf_encryption_prechecks() {
        use crate::mcp::tools::office::test_fixtures::write_fake_encrypt_pdf;

        let temp_dir = tempfile::TempDir::new().unwrap();

        let pubsec = temp_dir.path().join("pubsec.pdf");
        write_fake_encrypt_pdf(&pubsec, "Adobe.PubSec", 4);
        let mut params = read_params("pdf", &pubsec, Some("info"));
        params.password = Some("any-password".to_string());
        let contents = handle_read(&params, temp_dir.path()).await.unwrap();
        let v = info_json(&first_text(&contents));
        assert_eq!(
            v["error"],
            "Unsupported encryption: the PDF uses a non-standard security handler (public-key/certificate security is not supported).",
            "{v}"
        );

        let bad_version = temp_dir.path().join("v3.pdf");
        write_fake_encrypt_pdf(&bad_version, "Standard", 3);
        let contents = handle_read(
            &read_params("pdf", &bad_version, Some("info")),
            temp_dir.path(),
        )
        .await
        .unwrap();
        let v = info_json(&first_text(&contents));
        assert_eq!(v["error"], "Unsupported encryption version (V=3).", "{v}");
    }

    #[tokio::test]
    async fn test_office_read_password_scope_is_pdf_only() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("scope.docx");
        let docx = docx_rs::Docx::new().add_paragraph(
            docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("plain")),
        );
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .unwrap();
        std::fs::write(&docx_path, output).unwrap();

        let mut params = read_params("docx", &docx_path, None);
        params.password = Some("secret".to_string());
        let contents = handle_read(&params, temp_dir.path()).await.unwrap();
        let error = structured_error(&contents);
        assert!(
            error.contains("'password' is only supported by operation=\"read\" with file_type=\"pdf\""),
            "got: {error}"
        );
        assert!(!first_text(&contents).contains("secret"), "the password must not be echoed");
    }

    /// r6-pdf-a P2-1: the edit-only PDF parameters must fail loudly on the read
    /// face instead of being silently ignored (plan §2.1 guard rule).
    #[tokio::test]
    async fn test_office_read_rejects_edit_only_pdf_parameters() {
        use crate::mcp::tools::office::test_fixtures::write_test_pdf;

        let temp_dir = tempfile::TempDir::new().unwrap();
        let pdf_path = temp_dir.path().join("read-guard.pdf");
        write_test_pdf(&pdf_path, &["body"]);

        for (name, apply) in [
            (
                "rotation",
                (|p: &mut OfficeParams| p.rotation = Some(90)) as fn(&mut OfficeParams),
            ),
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
            let mut params = read_params("pdf", &pdf_path, None);
            apply(&mut params);
            let contents = handle_read(&params, temp_dir.path()).await.unwrap();
            let text = first_text(&contents);
            assert!(
                text.contains(&format!(
                    "'{}' is only supported by PDF edit operations",
                    name
                )),
                "{name}: {text}"
            );
        }
    }

    // ---- r6-pdfium: images-meta reports the rendering backend (plan §6.1-5) ----

    #[tokio::test]
    async fn test_pdf_images_meta_reports_method() {
        use crate::mcp::tools::office::test_fixtures::write_test_pdf;

        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("pages.pdf");
        write_test_pdf(&path, &["page one"]);

        let contents = handle_read(&read_params("pdf", &path, Some("images")), temp_dir.path())
            .await
            .unwrap();
        let meta = contents
            .last()
            .and_then(|c| c.as_text())
            .expect("meta text");
        let v: serde_json::Value = serde_json::from_str(&meta.text).expect("meta JSON");

        assert_eq!(v["format"], "pdf_images", "{v}");
        assert!(v["image_count"].as_u64().unwrap_or(0) >= 1, "{v}");
        // Existing fields stay (meta grows, never renames).
        assert_eq!(v["image_format"], "png", "{v}");
        assert_eq!(v["delivered_format"], "image/png", "{v}");
        assert_eq!(v["image_dpi"], 150, "{v}");
        // New field: the backend that actually produced the pages.
        let method = v["method"].as_str().expect("method must be a string");
        assert!(
            ["pdfium", "poppler", "embedded_images"].contains(&method),
            "unexpected method: {method}"
        );
        // The old unconditional "using PDFium" note is gone.
        let note = v["note"].as_str().expect("note must be a string");
        assert!(!note.contains("using PDFium"), "{note}");
        assert!(note.starts_with("PDF"), "{note}");

        #[cfg(all(
            windows,
            any(target_arch = "x86_64", target_arch = "x86"),
            not(pdfium_asset_missing)
        ))]
        {
            assert_eq!(method, "pdfium", "{v}");
            assert!(
                note.contains("embedded PDFium engine"),
                "note must describe the embedded engine: {note}"
            );
            assert!(v.get("fallback_reasons").is_none(), "{v}");
        }
    }

    // ---- r6-office4e: read_mode=comments / info / layouts (F-O5/F-O6/F-O8) ----

    /// Paragraph-anchored comment fixture (M-5 spelling 1): the range covers
    /// the middle run only, so `anchored_text` must be the range text.
    fn docx_with_paragraph_comment() -> Vec<u8> {
        use docx_rs::*;

        let comment = Comment::new(1)
            .author("Alice")
            .date("2026-01-02T03:04:05Z")
            .add_paragraph(Paragraph::new().add_run(Run::new().add_text("Body remark")));
        let docx = Docx::new().add_paragraph(
            Paragraph::new()
                .add_run(Run::new().add_text("The "))
                .add_comment_start(comment)
                .add_run(Run::new().add_text("quick brown"))
                .add_comment_end(1)
                .add_run(Run::new().add_text(" fox")),
        );
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .unwrap();
        output
    }

    fn slide_input(title: &str, bullets: &[&str]) -> crate::mcp::tools::write::SlideInput {
        crate::mcp::tools::write::SlideInput {
            title: Some(title.to_string()),
            content: Some(bullets.iter().map(|text| (*text).to_string()).collect()),
            layout: None,
            elements: None,
            notes: None,
        }
    }

    #[tokio::test]
    async fn test_office_read_docx_comments_joins_anchor() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("comments.docx");
        std::fs::write(&path, docx_with_paragraph_comment()).unwrap();

        let contents = handle_read(
            &read_params("docx", &path, Some("comments")),
            temp_dir.path(),
        )
        .await
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&first_text(&contents)).unwrap();
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["format"], "docx_comments", "{v}");
        assert_eq!(v["count"], 1, "{v}");
        assert!(v.get("note").is_none(), "{v}");
        let comment = &v["comments"][0];
        assert_eq!(comment["id"], 1, "{v}");
        assert_eq!(comment["author"], "Alice", "{v}");
        assert_eq!(comment["date"], "2026-01-02T03:04:05Z", "{v}");
        assert_eq!(comment["paragraph_index"], 0, "{v}");
        assert_eq!(comment["anchored_text"], "quick brown", "{v}");
        assert_eq!(comment["text"], "Body remark", "{v}");
    }

    #[tokio::test]
    async fn test_office_read_docx_comments_empty_is_not_an_error() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("no-comments.docx");
        let docx = docx_rs::Docx::new().add_paragraph(
            docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("plain")),
        );
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .unwrap();
        std::fs::write(&path, output).unwrap();

        let contents = handle_read(
            &read_params("docx", &path, Some("comments")),
            temp_dir.path(),
        )
        .await
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&first_text(&contents)).unwrap();
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["count"], 0, "{v}");
        assert_eq!(v["comments"], serde_json::json!([]), "{v}");
    }

    #[tokio::test]
    async fn test_office_read_new_modes_are_family_scoped() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();

        // comments is docx-only.
        let pptx_path = dir.join("scope.pptx");
        create_fixture(
            dir,
            create_params(
                &pptx_path,
                "pptx",
                None,
                None,
                Some(vec![slide_input("One", &["a"])]),
            ),
        )
        .await;
        let contents = handle_read(&read_params("pptx", &pptx_path, Some("comments")), dir)
            .await
            .unwrap();
        let text = first_text(&contents);
        assert!(text.contains("Invalid read_mode 'comments'"), "{text}");
        assert!(text.contains("text|images|outline|info|layouts"), "{text}");

        // layouts is pptx-only.
        let docx_path = dir.join("scope.docx");
        std::fs::write(&docx_path, docx_with_paragraph_comment()).unwrap();
        let contents = handle_read(&read_params("docx", &docx_path, Some("layouts")), dir)
            .await
            .unwrap();
        let text = first_text(&contents);
        assert!(text.contains("Invalid read_mode 'layouts'"), "{text}");
        assert!(
            text.contains("text|with_images|images|outline|comments|info"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn test_office_read_info_docx_properties_and_stats() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let docx_path = dir.join("info.docx");
        create_fixture(
            dir,
            create_params(
                &docx_path,
                "docx",
                Some("# Info fixture\n\nbody text"),
                None,
                None,
            ),
        )
        .await;

        // set_properties 写入 → info 读回逐字段相等（同一部件/字段映射）。
        let mut op = read_params("docx", &docx_path, None);
        op.operation = "set_properties".to_string();
        op.properties = Some(
            serde_json::from_value(serde_json::json!({
                "title": "Info Title",
                "author": "Info Author",
                "subject": "Info Subject",
                "keywords": "k1,k2",
                "comments": "Info Comments",
                "category": "Info Category"
            }))
            .expect("properties"),
        );
        let result = crate::mcp::tools::office::edit::handle_edit(op, dir)
            .await
            .unwrap();
        let result_text = first_text(&result.content);
        assert!(result_text.contains("\"success\": true"), "{result_text}");

        let contents = handle_read(&read_params("docx", &docx_path, Some("info")), dir)
            .await
            .unwrap();
        let v = info_json(&first_text(&contents));
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["format"], "info", "{v}");
        assert_eq!(v["properties"]["title"], "Info Title", "{v}");
        assert_eq!(v["properties"]["author"], "Info Author", "{v}");
        assert_eq!(v["properties"]["subject"], "Info Subject", "{v}");
        assert_eq!(v["properties"]["keywords"], "k1,k2", "{v}");
        assert_eq!(v["properties"]["comments"], "Info Comments", "{v}");
        assert_eq!(v["properties"]["category"], "Info Category", "{v}");
        assert!(v["properties"]["created"].is_string(), "{v}");
        assert!(v["properties"]["modified"].is_string(), "{v}");
        let stats = &v["stats"];
        assert_eq!(stats["document_type"], "docx", "{v}");
        assert!(stats["characters"].as_u64().unwrap_or(0) > 0, "{v}");
        assert_eq!(stats["pages"], serde_json::Value::Null, "{v}");
        // D14: `app.xml` statistics are optional and stay empty for generated
        // documents, so the word count comes from the text content.
        assert!(
            stats["words"].as_u64().unwrap_or(0) > 0,
            "docx words must be counted: {v}"
        );
        assert_eq!(stats["sheets"], serde_json::Value::Null, "{v}");
        assert!(stats["images"].is_number(), "{v}");
        // stats 与 office_stats 同源（同一函数）。
        let data = std::fs::read(&docx_path).unwrap();
        let expected = crate::utils::office_stats::get_office_document_stats(&data, "docx");
        assert_eq!(
            stats["characters"].as_u64(),
            expected.characters.map(|value| value as u64),
            "{v}"
        );
    }

    #[tokio::test]
    async fn test_office_read_info_pptx_xlsx_ipynb_stats() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();

        // pptx: pages = slide count.
        let pptx_path = dir.join("info.pptx");
        create_fixture(
            dir,
            create_params(
                &pptx_path,
                "pptx",
                None,
                None,
                Some(vec![slide_input("One", &["a"]), slide_input("Two", &["b"])]),
            ),
        )
        .await;
        let contents = handle_read(&read_params("pptx", &pptx_path, Some("info")), dir)
            .await
            .unwrap();
        let v = info_json(&first_text(&contents));
        assert_eq!(v["format"], "info", "{v}");
        assert_eq!(v["stats"]["document_type"], "pptx", "{v}");
        assert_eq!(v["stats"]["pages"], 2, "{v}");
        assert!(v["stats"]["characters"].as_u64().unwrap_or(0) > 0, "{v}");
        assert!(v["stats"]["images"].is_number(), "{v}");
        assert_eq!(v["stats"]["words"], serde_json::Value::Null, "{v}");
        assert_eq!(v["stats"]["sheets"], serde_json::Value::Null, "{v}");

        // xlsx: sheets = sheet count; pages/images do not apply.
        let xlsx_path = dir.join("info.xlsx");
        create_fixture(
            dir,
            create_params(
                &xlsx_path,
                "xlsx",
                None,
                Some(vec![crate::mcp::tools::write::SheetInput {
                    name: "Data".to_string(),
                    rows: vec![vec!["alpha".to_string(), "1".to_string()]],
                }]),
                None,
            ),
        )
        .await;
        let contents = handle_read(&read_params("xlsx", &xlsx_path, Some("info")), dir)
            .await
            .unwrap();
        let v = info_json(&first_text(&contents));
        assert_eq!(v["format"], "info", "{v}");
        assert_eq!(v["stats"]["document_type"], "xlsx", "{v}");
        assert_eq!(v["stats"]["sheets"], 1, "{v}");
        assert!(v["stats"]["characters"].as_u64().unwrap_or(0) > 0, "{v}");
        assert_eq!(v["stats"]["pages"], serde_json::Value::Null, "{v}");
        assert_eq!(v["stats"]["images"], serde_json::Value::Null, "{v}");
        assert_eq!(v["stats"]["words"], serde_json::Value::Null, "{v}");

        // ipynb: JSON notebook, no docProps parts (properties stay null).
        let ipynb_path = dir.join("note.ipynb");
        std::fs::write(
            &ipynb_path,
            serde_json::json!({
                "cells": [{
                    "cell_type": "markdown",
                    "metadata": {},
                    "source": ["hello ipynb"]
                }],
                "metadata": {},
                "nbformat": 4,
                "nbformat_minor": 5
            })
            .to_string(),
        )
        .unwrap();
        let contents = handle_read(&read_params("ipynb", &ipynb_path, Some("info")), dir)
            .await
            .unwrap();
        let v = info_json(&first_text(&contents));
        assert_eq!(v["format"], "info", "{v}");
        assert_eq!(v["stats"]["document_type"], "ipynb", "{v}");
        assert!(v["stats"]["characters"].as_u64().unwrap_or(0) > 0, "{v}");
        assert_eq!(v["stats"]["pages"], serde_json::Value::Null, "{v}");
        assert_eq!(v["stats"]["images"], serde_json::Value::Null, "{v}");
        assert_eq!(v["stats"]["sheets"], serde_json::Value::Null, "{v}");
        assert!(v["properties"]["title"].is_null(), "{v}");
        assert!(v["properties"]["category"].is_null(), "{v}");
    }

    #[tokio::test]
    async fn test_office_read_info_rejects_pdf_family_argument() {
        use crate::mcp::tools::office::test_fixtures::write_test_pdf;

        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("info.pdf");
        write_test_pdf(&path, &["body"]);

        // 家族分工（§5.2）：OOXML info 入口拒收 PDF；PDF 的 info 走 pdf_info。
        let contents = read_office_info(&path, "info.pdf", "pdf").await.unwrap();
        let text = first_text(&contents);
        assert!(text.contains("covers docx/pptx/xlsx/ipynb"), "{text}");
        assert!(text.contains("pdf_info"), "{text}");

        let contents = handle_read(&read_params("pdf", &path, Some("info")), temp_dir.path())
            .await
            .unwrap();
        let v = info_json(&first_text(&contents));
        assert_eq!(v["format"], "pdf_info", "{v}");
    }

    #[tokio::test]
    async fn test_office_read_pptx_layouts_feeds_add_slide() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("layouts.pptx");
        create_fixture(
            dir,
            create_params(
                &pptx_path,
                "pptx",
                None,
                None,
                Some(vec![slide_input("One", &["a"])]),
            ),
        )
        .await;

        let contents = handle_read(&read_params("pptx", &pptx_path, Some("layouts")), dir)
            .await
            .unwrap();
        let text = outline_text(&contents);
        assert!(text.contains("## PPTX Layouts"), "{text}");
        assert!(
            text.contains("### Master 1 - ppt/slideMasters/slideMaster1.xml"),
            "{text}"
        );

        // 清单条数 == 包内 slideLayouts 部件数（同一 deck_layouts 枚举）。
        let layout_parts = {
            let file = std::fs::File::open(&pptx_path).unwrap();
            let mut archive = zip::ZipArchive::new(file).unwrap();
            (0..archive.len())
                .filter(|index| {
                    archive
                        .by_index(*index)
                        .map(|entry| {
                            let name = entry.name();
                            name.starts_with("ppt/slideLayouts/slideLayout")
                                && name.ends_with(".xml")
                        })
                        .unwrap_or(false)
                })
                .count()
        };
        let listed = text
            .lines()
            .filter(|line| line.starts_with("- layout["))
            .count();
        assert_eq!(listed, layout_parts, "{text}");
        assert!(text.contains("placeholder(s)"), "{text}");
        assert!(text.contains("p:ph type="), "{text}");

        // 清单里的 deck 布局名必须被 add_slide.layout 接受（同名同源）。
        let master_line = text
            .lines()
            .find(|line| line.contains("\"Title Slide\""))
            .expect("deck layout name");
        let layout_name = master_line
            .split('"')
            .nth(1)
            .expect("layout name")
            .to_string();
        assert!(
            !["centeredTitle", "titleAndContent", "twoColumn"].contains(&layout_name.as_str()),
            "the fixture must use a deck layout name, got {layout_name}"
        );
        let mut op = read_params("pptx", &pptx_path, None);
        op.operation = "add_slide".to_string();
        op.layout = Some(layout_name.clone());
        let result = crate::mcp::tools::office::edit::handle_edit(op, dir)
            .await
            .unwrap();
        let result_text = first_text(&result.content);
        assert!(result_text.contains("\"success\": true"), "{result_text}");

        // 清单外名称报错（错误里仍枚举 deck 自己的布局）。
        let mut op = read_params("pptx", &pptx_path, None);
        op.operation = "add_slide".to_string();
        op.layout = Some("No Such Layout".to_string());
        let result = crate::mcp::tools::office::edit::handle_edit(op, dir)
            .await
            .unwrap();
        let result_text = first_text(&result.content);
        assert!(
            result_text.contains("invalid layout 'No Such Layout'"),
            "{result_text}"
        );
        assert!(
            result_text.contains("the deck has no such slide layout"),
            "{result_text}"
        );
        assert!(result_text.contains("Title Slide"), "{result_text}");
    }

    // ---- r6-office-56: read_mode=paragraph / read_mode=search (F-O11) ----

    /// DOCX fixture with a heading, a body paragraph and a second heading.
    async fn docx_search_fixture(dir: &std::path::Path, path: &std::path::Path) {
        create_fixture(
            dir,
            create_params(
                path,
                "docx",
                Some("# Alpha Title\n\nThe quick brown Fox jumps.\n\n## Beta Section\n\nfox again"),
                None,
                None,
            ),
        )
        .await;
    }

    #[tokio::test]
    async fn test_office_read_docx_paragraph_mode() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let docx_path = dir.join("paragraph.docx");
        docx_search_fixture(dir, &docx_path).await;

        let mut p = read_params("docx", &docx_path, Some("paragraph"));
        p.paragraph_index = Some(0);
        let contents = handle_read(&p, dir).await.unwrap();
        let v: serde_json::Value = serde_json::from_str(&first_text(&contents)).unwrap();
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["format"], "docx_paragraph", "{v}");
        assert_eq!(v["paragraph_index"], 0, "{v}");
        assert_eq!(v["heading"], true, "{v}");
        assert_eq!(v["heading_level"], 1, "{v}");
        assert_eq!(v["text"], "Alpha Title", "{v}");

        // The body paragraph is not a heading and reports its own index.
        let mut p = read_params("docx", &docx_path, Some("paragraph"));
        p.paragraph_index = Some(1);
        let contents = handle_read(&p, dir).await.unwrap();
        let v: serde_json::Value = serde_json::from_str(&first_text(&contents)).unwrap();
        assert_eq!(v["heading"], false, "{v}");
        assert_eq!(v["heading_level"], serde_json::Value::Null, "{v}");
        assert_eq!(v["text"], "The quick brown Fox jumps.", "{v}");
        assert!(v["paragraphs"].as_u64().unwrap_or(0) >= 3, "{v}");

        // Out of range: loud, with the actual paragraph count.
        let mut p = read_params("docx", &docx_path, Some("paragraph"));
        p.paragraph_index = Some(99);
        let contents = handle_read(&p, dir).await.unwrap();
        let text = first_text(&contents);
        assert!(text.contains("out of range"), "{text}");
        assert!(text.contains("paragraph(s)"), "{text}");

        // The index is required for this mode.
        let contents = handle_read(&read_params("docx", &docx_path, Some("paragraph")), dir)
            .await
            .unwrap();
        let error = structured_error(&contents);
        assert!(
            error.contains("paragraph_index is required for read_mode=\"paragraph\""),
            "{error}"
        );

        // The mode is DOCX-only.
        let pptx_path = dir.join("paragraph.pptx");
        create_fixture(
            dir,
            create_params(
                &pptx_path,
                "pptx",
                None,
                None,
                Some(vec![slide_input("One", &["a"])]),
            ),
        )
        .await;
        let contents = handle_read(&read_params("pptx", &pptx_path, Some("paragraph")), dir)
            .await
            .unwrap();
        let text = first_text(&contents);
        assert!(text.contains("Invalid read_mode 'paragraph'"), "{text}");
        assert!(
            text.contains("text|images|outline|info|layouts|search"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn test_office_read_docx_search_mode() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let docx_path = dir.join("search.docx");
        docx_search_fixture(dir, &docx_path).await;

        // Default: case-insensitive, first occurrence only, paragraph indices.
        let mut p = read_params("docx", &docx_path, Some("search"));
        p.find_text = Some("fox".to_string());
        let contents = handle_read(&p, dir).await.unwrap();
        let v: serde_json::Value = serde_json::from_str(&first_text(&contents)).unwrap();
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["format"], "docx_search", "{v}");
        assert_eq!(v["match_case"], false, "{v}");
        assert_eq!(v["occurrence"], 1, "{v}");
        assert_eq!(v["total_matches"], 2, "{v}");
        assert_eq!(v["count"], 1, "{v}");
        assert_eq!(v["matches"][0]["paragraph_index"], 1, "{v}");
        assert!(v["matches"][0]["position"].as_u64().is_some(), "{v}");
        assert!(
            v["matches"][0]["context"]
                .as_str()
                .unwrap_or_default()
                .contains("Fox"),
            "{v}"
        );

        // occurrence = 0 lists every match; match_case skips the lowercase one.
        let mut p = read_params("docx", &docx_path, Some("search"));
        p.find_text = Some("fox".to_string());
        p.occurrence = Some(0);
        let contents = handle_read(&p, dir).await.unwrap();
        let v: serde_json::Value = serde_json::from_str(&first_text(&contents)).unwrap();
        assert_eq!(v["count"], 2, "{v}");
        assert_eq!(v["matches"][1]["paragraph_index"], 3, "{v}");

        let mut p = read_params("docx", &docx_path, Some("search"));
        p.find_text = Some("fox".to_string());
        p.match_case = Some(true);
        p.occurrence = Some(0);
        let contents = handle_read(&p, dir).await.unwrap();
        let v: serde_json::Value = serde_json::from_str(&first_text(&contents)).unwrap();
        assert_eq!(v["total_matches"], 1, "{v}");
        assert_eq!(v["matches"][0]["paragraph_index"], 3, "{v}");

        // whole_word only matches the standalone word ("Fox." counts, "fox" in
        // "Fox" does; the second hit is the standalone "fox").
        let mut p = read_params("docx", &docx_path, Some("search"));
        p.find_text = Some("Brown".to_string());
        p.whole_word = Some(true);
        p.occurrence = Some(0);
        let contents = handle_read(&p, dir).await.unwrap();
        let v: serde_json::Value = serde_json::from_str(&first_text(&contents)).unwrap();
        assert_eq!(v["total_matches"], 1, "{v}");
        let mut p = read_params("docx", &docx_path, Some("search"));
        p.find_text = Some("rown".to_string());
        p.whole_word = Some(true);
        p.occurrence = Some(0);
        let contents = handle_read(&p, dir).await.unwrap();
        let v: serde_json::Value = serde_json::from_str(&first_text(&contents)).unwrap();
        assert_eq!(v["total_matches"], 0, "{v}");

        // The search parameters are mode-scoped.
        let mut p = read_params("docx", &docx_path, Some("text"));
        p.find_text = Some("fox".to_string());
        let contents = handle_read(&p, dir).await.unwrap();
        let error = structured_error(&contents);
        assert!(
            error.contains("'find_text' is only used by read_mode=\"search\""),
            "{error}"
        );
    }

    #[tokio::test]
    async fn test_office_read_pptx_search_mode_shares_outline_addressing() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let pptx_path = dir.join("search.pptx");
        create_fixture(
            dir,
            create_params(
                &pptx_path,
                "pptx",
                None,
                None,
                Some(vec![
                    slide_input("Alpha One", &["needle here"]),
                    slide_input("Second", &["nothing"]),
                ]),
            ),
        )
        .await;

        let mut p = read_params("pptx", &pptx_path, Some("search"));
        p.find_text = Some("needle".to_string());
        let contents = handle_read(&p, dir).await.unwrap();
        let v: serde_json::Value = serde_json::from_str(&first_text(&contents)).unwrap();
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["format"], "pptx_search", "{v}");
        assert_eq!(v["total_matches"], 1, "{v}");
        let hit = &v["matches"][0];
        assert_eq!(hit["slide_index"], 0, "{v}");
        let shape_index = hit["shape_index"].as_u64().expect("shape index") as usize;

        // The reported shape is the one read_mode=outline lists under the same
        // index (one enumeration for addressing and search).
        let outline_json: serde_json::Value = serde_json::from_str(&first_text(
            &handle_read(&read_params("pptx", &pptx_path, Some("outline")), dir)
                .await
                .unwrap(),
        ))
        .expect("outline JSON");
        let outline = outline_json["content"].as_str().unwrap_or_default();
        assert!(
            outline.contains(&format!("- shape[{shape_index}]")),
            "outline must list shape[{shape_index}]: {outline}"
        );
        let line = outline
            .lines()
            .find(|line| line.starts_with(&format!("- shape[{shape_index}]")))
            .unwrap_or_else(|| panic!("hit {hit} not in outline: {outline}"));
        assert!(line.contains("needle here"), "{outline}");
    }

    // ---- r6-office4e 带账 P2-2: the comments meta note has a positive test ----

    /// DOCX whose only comment is anchored inside a table cell (the anchor
    /// cannot name a top-level paragraph index).
    fn docx_with_table_comment() -> Vec<u8> {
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
        let docx = Docx::new()
            .add_paragraph(Paragraph::new().add_run(Run::new().add_text("outside")))
            .add_table(table);
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .unwrap();
        output
    }

    #[tokio::test]
    async fn test_office_read_docx_comments_note_reports_unanchored_entries() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let docx_path = dir.join("table-comment.docx");
        std::fs::write(&docx_path, docx_with_table_comment()).unwrap();

        let contents = handle_read(&read_params("docx", &docx_path, Some("comments")), dir)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(&first_text(&contents)).unwrap();
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["count"], 1, "{v}");
        assert_eq!(
            v["comments"][0]["paragraph_index"],
            serde_json::Value::Null,
            "{v}"
        );
        assert_eq!(v["comments"][0]["text"], "Cell remark", "{v}");
        let note = v["note"].as_str().unwrap_or_default();
        assert!(
            note.contains("1 comment(s) have no top-level paragraph anchor"),
            "{v}"
        );
        assert!(note.contains("paragraph_index=null"), "{v}");
    }

    // ========================================================================
    // fullfix RUN-2B regression tests (P3-1 / P3-2)
    // ========================================================================

    /// P3-1: `page_index` used to be accepted and silently ignored by
    /// `read_mode=text` (every page came back, out-of-range values included).
    /// It now selects one page of a PDF, and every other read reports it.
    #[tokio::test]
    async fn p3_1_pdf_text_read_honours_page_index() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let pdf = temp_dir.path().join("pages.pdf");
        crate::mcp::tools::office::test_fixtures::write_test_pdf(&pdf, &["first page", "second page"]);

        // No page_index: every page, as before.
        let contents = handle_read(&read_params("pdf", &pdf, Some("text")), temp_dir.path())
            .await
            .expect("read result");
        let all = first_text(&contents);
        assert!(all.contains("first page") && all.contains("second page"), "{all}");

        // page_index=1: only the second page.
        let mut params = read_params("pdf", &pdf, Some("text"));
        params.page_index = Some(1);
        let contents = handle_read(&params, temp_dir.path())
            .await
            .expect("read result");
        let text = first_text(&contents);
        let payload: serde_json::Value = serde_json::from_str(&text).expect("pdf_text JSON");
        assert_eq!(payload["success"], true, "{text}");
        assert_eq!(payload["page_index"], 1, "{text}");
        assert_eq!(payload["page_count"], 2, "{text}");
        let content = payload["content"].as_str().unwrap_or_default().to_string();
        assert!(content.contains("second page"), "{text}");
        assert!(!content.contains("first page"), "{text}");

        // Out of range: a loud error instead of a silent full read.
        let mut params = read_params("pdf", &pdf, Some("text"));
        params.page_index = Some(99);
        let contents = handle_read(&params, temp_dir.path())
            .await
            .expect("read result");
        let text = first_text(&contents);
        assert!(text.contains("\"success\": false"), "{text}");
        assert!(text.contains("page_index 99 out of range (0-1)"), "{text}");

        // Any other read (mode or family) reports the parameter — N-3: through
        // the structured `success:false` channel of the read face.
        for (file_type, read_mode) in [("pdf", Some("images")), ("docx", Some("text"))] {
            let mut params = read_params(file_type, &pdf, read_mode);
            params.page_index = Some(0);
            let contents = handle_read(&params, temp_dir.path())
                .await
                .expect("read result");
            let text = first_text(&contents);
            assert!(text.contains("\"success\": false"), "{text}");
            assert!(text.contains("'page_index' is only used by"), "{text}");
        }
    }

    /// P3-2: the read face reports a non-file path through the same structured
    /// `success:false` payload as every other read failure instead of a bare
    /// text line on the MCP error channel.
    #[tokio::test]
    async fn p3_2_read_non_file_path_uses_the_structured_error_channel() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let directory = temp_dir.path().join("a-directory");
        std::fs::create_dir_all(&directory).unwrap();

        let contents = handle_read(&read_params("docx", &directory, None), temp_dir.path())
            .await
            .expect("structured result, not a transport error");
        let text = first_text(&contents);
        let payload: serde_json::Value =
            serde_json::from_str(&text).unwrap_or_else(|e| panic!("structured JSON expected: {e}: {text}"));
        assert_eq!(payload["success"], false, "{text}");
        assert_eq!(payload["format"], "office_read", "{text}");
        assert!(
            payload["error"]
                .as_str()
                .unwrap_or_default()
                .contains("is not a file"),
            "{text}"
        );
    }

    /// N-3: the `page_index` guard used to answer with bare text on a channel
    /// whose `isError == false` reads as success to a caller that keys off it.
    /// It now uses the structured `success:false` payload of the read face.
    #[tokio::test]
    async fn n_3_page_index_guard_uses_the_structured_error_channel() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let pdf = temp_dir.path().join("pages.pdf");
        crate::mcp::tools::office::test_fixtures::write_test_pdf(&pdf, &["first page"]);

        let mut params = read_params("pdf", &pdf, Some("images"));
        params.page_index = Some(0);
        let contents = handle_read(&params, temp_dir.path())
            .await
            .expect("structured result, not a transport error");
        let text = first_text(&contents);
        let payload: serde_json::Value = serde_json::from_str(&text)
            .unwrap_or_else(|e| panic!("structured JSON expected: {e}: {text}"));
        assert_eq!(payload["success"], false, "{text}");
        assert_eq!(payload["format"], "office_read", "{text}");
        assert_eq!(payload["path"], pdf.to_string_lossy().as_ref(), "{text}");
        assert!(
            payload["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'page_index' is only used by"),
            "{text}"
        );
    }

    /// N05: every parameter guard of the read face reports through the same
    /// structured payload as a missing file, so a caller keying off `isError`
    /// (or parsing JSON) cannot read a refusal as a successful extraction.
    #[tokio::test]
    async fn n05_read_parameter_guards_use_the_structured_error_channel() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let dir = temp_dir.path();
        let docx_path = dir.join("guard.docx");
        create_fixture(
            dir,
            create_params(&docx_path, "docx", Some("# Guard\n\nbody"), None, None),
        )
        .await;
        let pptx_path = dir.join("guard.pptx");
        create_fixture(
            dir,
            create_params(
                &pptx_path,
                "pptx",
                None,
                None,
                Some(vec![slide_input("One", &["a"])]),
            ),
        )
        .await;

        let cases: Vec<(&str, OfficeParams)> = vec![
            (
                "'find_text' is only used by read_mode=\"search\"",
                {
                    let mut p = read_params("docx", &docx_path, Some("paragraph"));
                    p.paragraph_index = Some(0);
                    p.find_text = Some("Guard".to_string());
                    p
                },
            ),
            (
                "paragraph_index is required for read_mode=\"paragraph\"",
                read_params("docx", &docx_path, Some("paragraph")),
            ),
            (
                "Invalid read_mode 'bogus'",
                read_params("docx", &docx_path, Some("bogus")),
            ),
            (
                "Invalid read_mode 'comments'",
                read_params("pptx", &pptx_path, Some("comments")),
            ),
            (
                "is only supported by PDF edit operations",
                {
                    let mut p = read_params("docx", &docx_path, Some("text"));
                    p.rotation = Some(90);
                    p
                },
            ),
        ];
        for (expected, params) in cases {
            let contents = handle_read(&params, dir)
                .await
                .expect("structured result, not a transport error");
            let text = first_text(&contents);
            let payload: serde_json::Value = serde_json::from_str(&text)
                .unwrap_or_else(|e| panic!("structured JSON expected for {expected}: {e}: {text}"));
            assert_eq!(payload["success"], false, "{expected}: {text}");
            assert_eq!(payload["format"], "office_read", "{expected}: {text}");
            assert_eq!(payload["path"], params.path.as_str(), "{expected}: {text}");
            assert!(
                payload["error"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(expected),
                "{expected}: {text}"
            );
        }
    }
}

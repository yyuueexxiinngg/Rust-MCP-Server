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
    extract_docx_outline, outline_preview, slide_texts, OUTLINE_MAX_ENTRIES,
};
use crate::utils::office_utils::{
    extract_docx_images, extract_docx_markdown, extract_docx_with_images,
    extract_pdf_text_with_stats, extract_text_from_bytes, OfficeFormat,
};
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

pub(crate) async fn read_pdf_text(
    path_ref: &Path,
    _original_path: &str,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    tracing::info!(path = %path_ref.display(), mode = "pdf_text", "Processing PDF document");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    check_file_size(path_ref).await?;
    let data = tokio::fs::read(path_ref)
        .await
        .map_err(|e| tool_err!(format!("read PDF file '{}'", _original_path), e))?;
    match extract_pdf_text_with_stats(&data) {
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
            };
            let json = serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?;
            Ok(vec![rmcp::model::ContentBlock::text(json)])
        }
        Err(e) => {
            let result = ReadResult {
                path: canonical_display,
                success: false,
                error: Some(format!("PDF text extraction failed: {}", e)),
                content: None,
                lines_displayed: None,
                total_lines: None,
                truncated: None,
                format: Some("pdf_text".to_string()),
                page_count: None,
            };
            let json = serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?;
            Ok(vec![rmcp::model::ContentBlock::text(json)])
        }
    }
}

pub(crate) async fn read_pdf_images(
    path_ref: &Path,
    _original_path: &str,
    image_dpi: Option<u32>,
    image_format: Option<&str>,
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
    let rendered = tokio::task::spawn_blocking(move || {
        converter::render_pdf_pages_native(&data_clone, fmt, &out_dir_clone, dpi).or_else(|_| {
            converter::extract_pdf_page_images_native(&data_clone, fmt, &out_dir_clone)
        })
    })
    .await
    .map_err(|e| format!("Task error: {}", e))?
    .map_err(|e| e.to_string())?;

    let pages = rendered;
    let image_count = pages.len();
    let mut contents: Vec<rmcp::model::ContentBlock> = Vec::new();
    let mime = if fmt == "jpg" || fmt == "jpeg" {
        "image/jpeg"
    } else {
        "image/png"
    };
    // Use the real page number from the render result (P2-5): the poppler path
    // is contiguous 1..N, but the native fallback can skip pages that contain
    // no embedded images, so an enumeration index would mislabel them.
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
    let meta = serde_json::json!({
        "path": canonical_display,
        "success": true,
        "format": "pdf_images",
        "image_count": image_count,
        "image_format": fmt,
        "delivered_format": mime,
        "note": "PDF pages rendered to images using PDFium"
    });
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
        let texts = slide_texts(&parsed);
        let nodes = pptx_content::shape_nodes(&root)
            .map_err(|e| format!("Failed to address the shapes of slide {}: {}", index + 1, e))?;

        let mut sp_seen = 0usize;
        for (shape_index, node) in nodes.iter().enumerate() {
            if shape_index == OUTLINE_MAX_ENTRIES {
                out.push_str(&format!(
                    "- ... {} more shape(s) omitted (use slide_index to narrow the range).\n",
                    nodes.len() - OUTLINE_MAX_ENTRIES
                ));
                break;
            }
            let text = if node.local_name == "sp" {
                let value = texts.get(sp_seen).cloned().unwrap_or_default();
                sp_seen += 1;
                value
            } else {
                outline_shape_text(node)
            };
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
    // P3-A: an empty `blocks` array counts as "not provided".
    if crate::mcp::tools::office::blocks_provided(params.blocks.as_deref()) {
        return Ok(vec![rmcp::model::ContentBlock::text(
            "'blocks' is only supported by operation=\"create\"/\"insert\"/\"replace\"; \
             operation=\"read\" does not consume it."
                .to_string(),
        )]);
    }
    // P2-2: reject the batch-2 edit-only parameters instead of dropping them.
    if params.format_options.is_some() {
        return Ok(vec![rmcp::model::ContentBlock::text(
            "'format_options' is only supported by operation=\"format\"; \
             operation=\"read\" does not consume it."
                .to_string(),
        )]);
    }
    if params.table_options.is_some() {
        return Ok(vec![rmcp::model::ContentBlock::text(
            "'table_options' is only supported by operation=\"insert_table\"; \
             operation=\"read\" does not consume it."
                .to_string(),
        )]);
    }
    let file_type = params
        .file_type
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase();
    if file_type.is_empty() {
        return Ok(vec![rmcp::model::ContentBlock::text(
            "file_type is required for operation=\"read\" (docx|pptx|xlsx|pdf|ipynb).".to_string(),
        )]);
    }
    // Validate parameters before touching the filesystem. `outline`
    // (fix2-office batch 7) is only offered for the modern ZIP formats.
    let valid_modes = match file_type.as_str() {
        "docx" => "text|with_images|images|outline",
        "doc" => "text|with_images|images",
        "pptx" => "text|images|outline",
        "ppt" => "text|images",
        "xlsx" | "xls" | "ipynb" => "text",
        "pdf" => "text|images",
        _ => {
            return Ok(vec![rmcp::model::ContentBlock::text(format!(
                "Invalid file_type '{}': use docx|pptx|xlsx|pdf|ipynb.",
                file_type
            ))]);
        }
    };
    let read_mode = params
        .read_mode
        .as_deref()
        .map(str::trim)
        .unwrap_or("text")
        .to_ascii_lowercase();
    if !valid_modes.split('|').any(|m| m == read_mode) {
        return Ok(vec![rmcp::model::ContentBlock::text(format!(
            "Invalid read_mode '{}' for file_type=\"{}\": use read_mode=\"{}\".",
            read_mode, file_type, valid_modes
        ))]);
    }

    let path_ref = resolve_read_path(&params.path, working_dir).await?;
    if !path_ref.is_file() {
        return Ok(vec![rmcp::model::ContentBlock::text(format!(
            "Error: Path '{}' is not a file",
            params.path
        ))]);
    }
    let ext = get_file_extension(&path_ref).unwrap_or_default();
    let original_path = params.path.as_str();

    match file_type.as_str() {
        "docx" => match read_mode.as_str() {
            "with_images" => read_docx_with_images_mode(&path_ref, original_path).await,
            "images" => read_docx_images_mode(&path_ref, original_path).await,
            "outline" => read_docx_outline(&path_ref, original_path).await,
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
            let fmt = if ext == "xls" {
                OfficeFormat::Xls
            } else {
                OfficeFormat::Xlsx
            };
            read_office_format(&path_ref, original_path, fmt, params.sheet_name.as_deref()).await
        }
        "ipynb" => {
            read_office_format(
                &path_ref,
                original_path,
                OfficeFormat::Ipynb,
                params.sheet_name.as_deref(),
            )
            .await
        }
        // "pdf" (the only remaining valid file_type)
        _ => match read_mode.as_str() {
            "images" => {
                read_pdf_images(
                    &path_ref,
                    original_path,
                    params.image_dpi,
                    params.image_format.as_deref(),
                )
                .await
            }
            _ => read_pdf_text(&path_ref, original_path).await,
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
        OfficeParams {
            operation: "read".to_string(),
            file_type: Some(file_type.to_string()),
            path: path.to_string_lossy().to_string(),
            read_mode: read_mode.map(str::to_string),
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
        let text = first_text(&contents);
        assert!(
            text.contains(
                "'blocks' is only supported by operation=\"create\"/\"insert\"/\"replace\""
            ),
            "got: {text}"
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
        let text = first_text(&contents);
        assert!(
            text.contains("'format_options' is only supported by operation=\"format\""),
            "got: {text}"
        );

        let mut params = read_params("docx", &docx_path, None);
        params.table_options =
            Some(serde_json::from_str(r#"{"header":true}"#).expect("table options"));
        let contents = handle_read(&params, temp_dir.path()).await.unwrap();
        let text = first_text(&contents);
        assert!(
            text.contains("'table_options' is only supported by operation=\"insert_table\""),
            "got: {text}"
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

    #[tokio::test]
    async fn test_office_read_missing_file_errors() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let missing = temp_dir.path().join("nope.docx");
        let err = handle_read(&read_params("docx", &missing, None), temp_dir.path())
            .await
            .unwrap_err();
        assert!(err.contains("does not exist"), "got: {err}");
    }
}

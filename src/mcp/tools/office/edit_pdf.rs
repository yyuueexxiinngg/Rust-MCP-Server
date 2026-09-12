use crate::mcp::tools::edit::FileEditResult;
use crate::mcp::tools::office::OfficeParams;
use crate::tool_err;
use crate::utils::file_utils::ensure_path_within_working_dir;
use image::GenericImageView;
use std::io::Write;
use std::path::Path;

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
// PDF editing via lopdf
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
        "pdf_insert_text" => edit_pdf_insert_text(canonical_path, &display_path, op),
        "pdf_replace_text" => edit_pdf_replace_text(canonical_path, &display_path, op),
        "pdf_merge" => edit_pdf_merge(canonical_path, &display_path, op, working_dir),
        _ => FileEditResult {
            file: display_path,
            success: false,
            error: Some(format!("Unknown PDF edit mode: {}", mode)),
            mode: Some(mode.to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        },
    }
}

fn edit_pdf_delete_page(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    let page_idx = op.page_index.unwrap_or(0);

    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("read PDF", e)),
                mode: Some("pdf_delete_page".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let mut doc = match lopdf::Document::load_mem(&data) {
        Ok(d) => d,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("parse PDF", e)),
                mode: Some("pdf_delete_page".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let pages = doc.get_pages();
    let page_count = pages.len();
    if page_idx >= page_count {
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(format!(
                "page_index {} out of range (0-{})",
                page_idx,
                page_count.saturating_sub(1)
            )),
            mode: Some("pdf_delete_page".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }
    let pages_before = page_count;
    let mut page_nums_sorted: Vec<u32> = pages.keys().copied().collect();
    page_nums_sorted.sort();
    let page_nums: Vec<u32> = vec![page_nums_sorted[page_idx]];
    doc.delete_pages(&page_nums);

    let mut output = Vec::new();
    if let Err(e) = doc.save_to(&mut output) {
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(tool_err!("save PDF", e)),
            mode: Some("pdf_delete_page".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }
    if let Err(e) = atomic_write(path, &output) {
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(tool_err!("write PDF", e)),
            mode: Some("pdf_delete_page".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }

    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some("pdf_delete_page".to_string()),
        replacements: Some(0),
        lines: None,
        inserted_lines: Some(0),
        deleted_lines: Some(1),
        preview: Some(vec![format!(
            "Deleted page {} from PDF ({} pages before).",
            page_idx + 1,
            pages_before,
        )]),
        total_lines: None,
        created: Some(false),
    }
}

fn edit_pdf_insert_image(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
    working_dir: &Path,
) -> FileEditResult {
    let image_path_str = match op.image_path.as_deref() {
        Some(p) => p,
        None => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some("image_path is required for pdf_insert_image".to_string()),
                mode: Some("pdf_insert_image".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let image_path = match ensure_path_within_working_dir(Path::new(image_path_str), working_dir) {
        Ok(p) => p,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(e),
                mode: Some("pdf_insert_image".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    if !image_path.exists() || !image_path.is_file() {
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(format!("Image file '{}' does not exist", image_path_str)),
            mode: Some("pdf_insert_image".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }

    let page_idx = op.page_index.unwrap_or(0);

    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("read PDF", e)),
                mode: Some("pdf_insert_image".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let mut doc = match lopdf::Document::load_mem(&data) {
        Ok(d) => d,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("parse PDF", e)),
                mode: Some("pdf_insert_image".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let pages = doc.get_pages();
    let mut page_ids: Vec<u32> = pages.keys().copied().collect();
    page_ids.sort();
    if page_idx >= page_ids.len() {
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(format!(
                "Page index {} out of range (0-{})",
                page_idx,
                page_ids.len().saturating_sub(1)
            )),
            mode: Some("pdf_insert_image".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }

    let page_id = match pages.get(&page_ids[page_idx]) {
        Some(id) => *id,
        None => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(format!("Page ID {} not found in PDF", page_ids[page_idx])),
                mode: Some("pdf_insert_image".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            };
        }
    };

    let (page_width, page_height) = match get_page_media_box(&doc, page_id) {
        Ok(size) => size,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(e),
                mode: Some("pdf_insert_image".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let (img_width, img_height) = match image::open(&image_path) {
        Ok(img) => img.dimensions(),
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("read image", e)),
                mode: Some("pdf_insert_image".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let img_object = match lopdf::xobject::image(&image_path) {
        Ok(obj) => obj,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("create PDF image object", e)),
                mode: Some("pdf_insert_image".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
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
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(tool_err!("insert image", e)),
            mode: Some("pdf_insert_image".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }

    let mut output = Vec::new();
    if let Err(e) = doc.save_to(&mut output) {
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(tool_err!("save PDF", e)),
            mode: Some("pdf_insert_image".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }
    if let Err(e) = atomic_write(path, &output) {
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(tool_err!("write PDF", e)),
            mode: Some("pdf_insert_image".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }

    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some("pdf_insert_image".to_string()),
        replacements: Some(0),
        lines: None,
        inserted_lines: Some(1),
        deleted_lines: Some(0),
        preview: Some(vec![format!(
            "Inserted image into page {} of PDF (size: {:.1} x {:.1} pts).",
            page_idx + 1,
            draw_width,
            draw_height
        )]),
        total_lines: None,
        created: Some(false),
    }
}

fn edit_pdf_insert_text(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    let text = match op.new_string.as_deref() {
        Some(t) => t,
        None => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some("new_string is required".to_string()),
                mode: Some("pdf_insert_text".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let page_idx = op.page_index.unwrap_or(0);

    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("read PDF", e)),
                mode: Some("pdf_insert_text".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let mut doc = match lopdf::Document::load_mem(&data) {
        Ok(d) => d,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("parse PDF", e)),
                mode: Some("pdf_insert_text".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let pages = doc.get_pages();
    let mut page_ids: Vec<u32> = pages.keys().copied().collect();
    page_ids.sort();
    if page_idx >= page_ids.len() {
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(format!("Page index {} out of range", page_idx)),
            mode: Some("pdf_insert_text".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }

    let page_id = page_ids[page_idx];

    let escaped = text
        .replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    let content = format!("BT /F1 12 Tf 72 700 Td ({}) Tj ET", escaped);

    if let Err(e) = doc.add_page_contents((page_id, 0), content.as_bytes().to_vec()) {
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(tool_err!("add text content", e)),
            mode: Some("pdf_insert_text".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }

    let mut output = Vec::new();
    if let Err(e) = doc.save_to(&mut output) {
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(tool_err!("save PDF", e)),
            mode: Some("pdf_insert_text".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }
    if let Err(e) = atomic_write(path, &output) {
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(tool_err!("write PDF", e)),
            mode: Some("pdf_insert_text".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }

    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some("pdf_insert_text".to_string()),
        replacements: Some(0),
        lines: None,
        inserted_lines: Some(1),
        deleted_lines: Some(0),
        preview: Some(vec![format!(
            "Inserted text into page {} of PDF.",
            page_idx + 1
        )]),
        total_lines: None,
        created: Some(false),
    }
}

fn edit_pdf_replace_text(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    let find_text = match op.old_string.as_deref() {
        Some(t) if !t.is_empty() => t,
        _ => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some("old_string is required for pdf_replace_text".to_string()),
                mode: Some("pdf_replace_text".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let replace_with = op.new_string.as_deref().unwrap_or("");

    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("read PDF", e)),
                mode: Some("pdf_replace_text".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let mut doc = match lopdf::Document::load_mem(&data) {
        Ok(d) => d,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("parse PDF", e)),
                mode: Some("pdf_replace_text".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let pages = doc.get_pages();
    let mut page_ids: Vec<u32> = pages.keys().copied().collect();
    page_ids.sort();
    let page_idx = op.page_index.unwrap_or(0);
    if page_idx >= page_ids.len() {
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(format!(
                "page_index {} out of range (0-{})",
                page_idx,
                page_ids.len().saturating_sub(1)
            )),
            mode: Some("pdf_replace_text".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }
    let page_id = page_ids[page_idx];
    match doc.replace_partial_text(page_id, find_text, replace_with, None) {
        Ok(count) => {
            let mut output = Vec::new();
            if let Err(e) = doc.save_to(&mut output) {
                return FileEditResult {
                    file: display_path.to_string(),
                    success: false,
                    error: Some(tool_err!("save PDF", e)),
                    mode: Some("pdf_replace_text".to_string()),
                    replacements: None,
                    lines: None,
                    inserted_lines: None,
                    deleted_lines: None,
                    preview: None,
                    total_lines: None,
                    created: None,
                };
            }
            if let Err(e) = atomic_write(path, &output) {
                return FileEditResult {
                    file: display_path.to_string(),
                    success: false,
                    error: Some(tool_err!("write PDF", e)),
                    mode: Some("pdf_replace_text".to_string()),
                    replacements: None,
                    lines: None,
                    inserted_lines: None,
                    deleted_lines: None,
                    preview: None,
                    total_lines: None,
                    created: None,
                };
            }
            FileEditResult {
                file: display_path.to_string(),
                success: true,
                error: None,
                mode: Some("pdf_replace_text".to_string()),
                replacements: Some(count),
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: Some(vec![format!(
                    "Replaced {} occurrence(s) of '{}' -> '{}' in PDF page {}.",
                    count, find_text, replace_with, page_id
                )]),
                total_lines: None,
                created: Some(false),
            }
        }
        Err(e) => FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(tool_err!("replace text", e)),
            mode: Some("pdf_replace_text".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        },
    }
}

fn edit_pdf_merge(
    canonical_path: &Path,
    display_path: &str,
    op: &OfficeParams,
    working_dir: &Path,
) -> FileEditResult {
    let merge_paths = match op.merge_paths.as_ref() {
        Some(paths) if !paths.is_empty() => paths,
        _ => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some("merge_paths is required for pdf_merge".to_string()),
                mode: Some("pdf_merge".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let mut validated_paths = Vec::new();
    for path_str in merge_paths {
        let path = Path::new(path_str);
        match ensure_path_within_working_dir(path, working_dir) {
            Ok(p) => {
                if !p.exists() || !p.is_file() {
                    return FileEditResult {
                        file: display_path.to_string(),
                        success: false,
                        error: Some(format!("Merge file '{}' does not exist", path_str)),
                        mode: Some("pdf_merge".to_string()),
                        replacements: None,
                        lines: None,
                        inserted_lines: None,
                        deleted_lines: None,
                        preview: None,
                        total_lines: None,
                        created: None,
                    };
                }
                validated_paths.push(p);
            }
            Err(e) => {
                return FileEditResult {
                    file: display_path.to_string(),
                    success: false,
                    error: Some(e),
                    mode: Some("pdf_merge".to_string()),
                    replacements: None,
                    lines: None,
                    inserted_lines: None,
                    deleted_lines: None,
                    preview: None,
                    total_lines: None,
                    created: None,
                }
            }
        }
    }

    match merge_pdfs(canonical_path, &validated_paths) {
        Ok(()) => FileEditResult {
            file: display_path.to_string(),
            success: true,
            error: None,
            mode: Some("pdf_merge".to_string()),
            replacements: Some(0),
            lines: None,
            inserted_lines: Some(0),
            deleted_lines: Some(0),
            preview: Some(vec![format!(
                "Merged {} PDF(s) into '{}'.",
                validated_paths.len(),
                display_path
            )]),
            total_lines: None,
            created: Some(true),
        },
        Err(e) => FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(e),
            mode: Some("pdf_merge".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        },
    }
}

fn merge_pdfs(output_path: &Path, input_paths: &[std::path::PathBuf]) -> Result<(), String> {
    let mut document = lopdf::Document::with_version("1.5");
    let mut max_id = 1u32;
    let mut documents_pages = std::collections::BTreeMap::new();
    let mut documents_objects = std::collections::BTreeMap::new();

    for path in input_paths {
        let mut doc = lopdf::Document::load(path)
            .map_err(|e| tool_err!(format!("load PDF '{}'", path.display()), e))?;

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

    let parent = output_path.parent().unwrap_or_else(|| Path::new("."));
    let temp =
        tempfile::NamedTempFile::new_in(parent).map_err(|e| tool_err!("create temp file", e))?;
    let temp_path = temp.into_temp_path();
    document
        .save(&temp_path)
        .map_err(|e| tool_err!("save merged PDF", e))?;
    std::fs::rename(&temp_path, output_path).map_err(|e| tool_err!("rename temp file", e))?;

    Ok(())
}

fn get_page_media_box(
    doc: &lopdf::Document,
    page_id: lopdf::ObjectId,
) -> Result<(f32, f32), String> {
    let page = doc.get_dictionary(page_id).map_err(|e| e.to_string())?;
    if let Ok(media_box) = page.get(b"MediaBox") {
        if let Ok(arr) = media_box.as_array() {
            if arr.len() >= 4 {
                let x2 = arr[2].as_f32().map_err(|e| e.to_string())?;
                let y2 = arr[3].as_f32().map_err(|e| e.to_string())?;
                return Ok((x2, y2));
            }
        }
    }
    // Fallback to A4 size
    Ok((595.0, 842.0))
}

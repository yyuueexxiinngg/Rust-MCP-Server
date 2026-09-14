use std::io::Write;

/// A rendered or extracted page image entry: (page_index, image_path, width, height, file_size).
pub type OfficePageImage = (usize, String, u32, u32, u64);

fn find_in_path(name: &str) -> Option<std::path::PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths).find_map(|dir| {
            let full = dir.join(name);
            if full.exists() {
                Some(full)
            } else {
                None
            }
        })
    })
}

pub fn find_libreoffice() -> Option<String> {
    let candidates = if cfg!(windows) {
        vec![
            r"C:\Program Files\LibreOffice\program\soffice.exe",
            r"C:\Program Files (x86)\LibreOffice\program\soffice.exe",
        ]
    } else if cfg!(target_os = "macos") {
        vec![
            "/Applications/LibreOffice.app/Contents/MacOS/soffice",
            "/usr/local/bin/soffice",
            "/usr/bin/soffice",
        ]
    } else {
        vec!["/usr/bin/soffice", "/usr/lib/libreoffice/program/soffice"]
    };

    for path in &candidates {
        let p = std::path::PathBuf::from(path);
        if p.exists() {
            return Some(p.to_string_lossy().to_string());
        }
    }

    find_in_path("soffice.exe")
        .or_else(|| find_in_path("soffice"))
        .or_else(|| find_in_path("libreoffice.exe"))
        .or_else(|| find_in_path("libreoffice"))
        .map(|p| p.to_string_lossy().to_string())
}

/// Convert an old Office file (e.g. .doc, .ppt, .xls) to the modern format (.docx, .pptx, .xlsx)
/// using LibreOffice, and return the converted file bytes.
pub fn convert_old_format(
    soffice: &str,
    data: &[u8],
    from_ext: &str,
    to_ext: &str,
) -> Result<Vec<u8>, String> {
    let tmp_dir = tempfile::tempdir().map_err(|e| format!("Failed to create temp dir: {}", e))?;
    let input_path = tmp_dir.path().join(format!("input.{}", from_ext));
    std::fs::write(&input_path, data).map_err(|e| format!("Failed to write temp file: {}", e))?;

    let out_filter = match to_ext {
        "docx" => "writer8",
        "pptx" => "impress8",
        "xlsx" => "calc8",
        "pdf" => "writer_pdf_Export",
        _ => "",
    };

    let mut args = vec![
        "--headless".to_string(),
        "--convert-to".to_string(),
        to_ext.to_string(),
        format!("--outdir={}", tmp_dir.path().to_string_lossy()),
        input_path.to_string_lossy().to_string(),
    ];
    if !out_filter.is_empty() {
        args.push(format!("--infilter={}", out_filter));
    }

    let mut cmd = std::process::Command::new(soffice);
    cmd.args(&args);
    let output = crate::utils::async_command::CommandRunner::run_sync_with_timeout(&mut cmd, 60)
        .map_err(|e| format!("LibreOffice conversion failed: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("LibreOffice conversion failed: {}", stderr));
    }

    let base_name = input_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("converted");
    let converted_path = tmp_dir.path().join(format!("{}.{}", base_name, to_ext));

    if !converted_path.exists() {
        return Err(format!(
            "LibreOffice did not create the expected output file: {:?}",
            converted_path
        ));
    }

    let converted_data = std::fs::read(&converted_path)
        .map_err(|e| format!("Failed to read converted file: {}", e))?;

    Ok(converted_data)
}

/// Render PPTX to images using LibreOffice (fallback) or a native Rust approach.
/// For each slide, generate an image and save to `out_dir`.
/// Returns a list of (page_index, image_path, width, height, file_size).
pub fn render_pptx_to_images(
    soffice: &str,
    pptx_data: &[u8],
    dpi: u32,
    fmt: &str,
    out_dir: &std::path::Path,
) -> Result<Vec<OfficePageImage>, String> {
    let mut tmp_file = tempfile::Builder::new()
        .prefix("mcp_pptx_")
        .suffix(".pptx")
        .tempfile()
        .map_err(|e| format!("Failed to create temp PPTX file: {}", e))?;
    tmp_file
        .write_all(pptx_data)
        .map_err(|e| format!("Failed to write temp PPTX file: {}", e))?;
    let pptx_path = tmp_file.path().to_path_buf();

    let result =
        render_office_to_images_libreoffice(soffice, &pptx_path, fmt, out_dir, "pptx", dpi);

    if let Err(e) = tmp_file.close() {
        tracing::warn!("Failed to clean up temp PPTX file: {}", e);
    }

    result
}

/// Render an Office file to images using LibreOffice (headless mode).
fn render_office_to_images_libreoffice(
    soffice: &str,
    input_path: &std::path::Path,
    fmt: &str,
    out_dir: &std::path::Path,
    doc_type: &str,
    dpi: u32,
) -> Result<Vec<OfficePageImage>, String> {
    let mut args = vec![
        "--headless".to_string(),
        "--convert-to".to_string(),
        fmt.to_string(),
        format!("--outdir={}", out_dir.to_string_lossy()),
        input_path.to_string_lossy().to_string(),
    ];

    if dpi > 0 {
        args.push(format!("--export-dpi={}", dpi));
    }

    let mut cmd = std::process::Command::new(soffice);
    cmd.args(&args);
    let output = crate::utils::async_command::CommandRunner::run_sync_with_timeout(&mut cmd, 60)
        .map_err(|e| format!("LibreOffice image render failed: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("LibreOffice image render failed: {}", stderr));
    }

    let base_name = input_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("converted");

    let mut results = Vec::new();
    let mut page = 1usize;
    loop {
        let filename = format!("{}-{}.{}", base_name, page, fmt);
        let filepath = out_dir.join(&filename);
        if !filepath.exists() {
            break;
        }
        let metadata =
            std::fs::metadata(&filepath).map_err(|e| format!("Failed to get metadata: {}", e))?;

        let dims = crate::utils::image_utils::get_image_dimensions(&filepath);

        results.push((
            page,
            filepath.to_string_lossy().to_string(),
            dims.map(|d| d.0).unwrap_or(0),
            dims.map(|d| d.1).unwrap_or(0),
            metadata.len(),
        ));
        page += 1;
    }

    if results.is_empty() {
        return Err(format!(
            "LibreOffice did not produce any {} output images.",
            doc_type
        ));
    }

    Ok(results)
}

/// Render PDF pages to images using pdftoppm (Poppler) or mupdf.
/// Returns a list of (page_index, image_path, width, height, file_size).
pub fn render_pdf_pages_native(
    pdf_data: &[u8],
    fmt: &str,
    out_dir: &std::path::Path,
    dpi: u32,
) -> Result<Vec<OfficePageImage>, String> {
    let mut tmp_file = tempfile::Builder::new()
        .prefix("mcp_pdf_")
        .suffix(".pdf")
        .tempfile()
        .map_err(|e| format!("Failed to create temp PDF file: {}", e))?;
    tmp_file
        .write_all(pdf_data)
        .map_err(|e| format!("Failed to write temp PDF file: {}", e))?;
    let pdf_path = tmp_file.path().to_path_buf();

    let result = render_pdf_pages_with_poppler(&pdf_path, fmt, dpi, out_dir);

    if let Err(e) = tmp_file.close() {
        tracing::warn!("Failed to clean up temp PDF file: {}", e);
    }

    result
}

/// Locate the external `pdftoppm` (Poppler) executable.
fn find_pdftoppm() -> Option<std::path::PathBuf> {
    find_in_path("pdftoppm.exe")
        .or_else(|| find_in_path("pdftoppm"))
        .or_else(|| {
            if cfg!(windows) {
                let p = std::path::PathBuf::from(r"C:\Program Files\poppler\bin\pdftoppm.exe");
                if p.exists() {
                    Some(p)
                } else {
                    None
                }
            } else {
                None
            }
        })
}

fn render_pdf_pages_with_poppler(
    pdf_path: &std::path::Path,
    fmt: &str,
    dpi: u32,
    out_dir: &std::path::Path,
) -> Result<Vec<OfficePageImage>, String> {
    let pdftoppm = match find_pdftoppm() {
        Some(p) => p,
        None => {
            return Err(
                "pdftoppm not found. Install Poppler utils for PDF page rendering.".to_string(),
            )
        }
    };

    // Resolution and input/output paths are separate argv entries: `"-r 150"`
    // as a single argument is rejected by real pdftoppm (it prints usage).
    let mut args = vec![
        "-r".to_string(),
        dpi.to_string(),
        pdf_path.to_string_lossy().to_string(),
        out_dir.join("page").to_string_lossy().to_string(),
    ];

    match fmt {
        "png" => args.push("-png".to_string()),
        "jpg" | "jpeg" => args.push("-jpeg".to_string()),
        "tiff" => args.push("-tiff".to_string()),
        _ => args.push("-png".to_string()),
    }

    let output = std::process::Command::new(&pdftoppm)
        .args(&args)
        .output()
        .map_err(|e| format!("pdftoppm failed: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("pdftoppm failed: {}", stderr));
    }

    // pdftoppm names its output `<prefix>-<page>.<ext>` and zero-pads the page
    // number to the digit count of the document's last page (`page-1.png` for a
    // 2-page document, `page-01.png` for a 12-page one), so match the produced
    // files by pattern and sort by the numeric page index.
    let mut results: Vec<OfficePageImage> = Vec::new();
    let expected_extension = match fmt {
        "jpg" | "jpeg" => "jpg",
        "tiff" => "tiff",
        _ => "png",
    };
    let entries = std::fs::read_dir(out_dir)
        .map_err(|e| format!("Failed to read the pdftoppm output directory: {}", e))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(rest) = name.strip_prefix("page-") else {
            continue;
        };
        let Some((number, extension)) = rest.rsplit_once('.') else {
            continue;
        };
        if !extension.eq_ignore_ascii_case(expected_extension) {
            continue;
        }
        let Ok(page) = number.parse::<usize>() else {
            continue;
        };
        let filepath = entry.path();
        let metadata =
            std::fs::metadata(&filepath).map_err(|e| format!("Failed to get metadata: {}", e))?;
        let dims = crate::utils::image_utils::get_image_dimensions(&filepath);
        results.push((
            page,
            filepath.to_string_lossy().to_string(),
            dims.map(|d| d.0).unwrap_or(0),
            dims.map(|d| d.1).unwrap_or(0),
            metadata.len(),
        ));
    }
    results.sort_by_key(|(page, _, _, _, _)| *page);

    if results.is_empty() {
        return Err("pdftoppm did not produce any output images.".to_string());
    }

    Ok(results)
}

/// Page render chain (blocking; the caller must run it inside `spawn_blocking`):
///   ① embedded PDFium (when enabled and available) → ② pdftoppm (Poppler) →
///   ③ extraction of the images embedded in the PDF.
/// Only when every backend fails does the chain return an error; a PDFium
/// failure is recorded in `fallback_reasons` instead of aborting the chain.
pub fn render_pdf_pages_chain(
    pdf_data: &[u8],
    fmt: &str,
    out_dir: &std::path::Path,
    dpi: u32,
    password: Option<&str>,
) -> Result<crate::utils::pdfium::PdfRenderOutcome, String> {
    let engine = crate::utils::pdfium::render_engine();
    render_pdf_pages_chain_with_engine(engine, pdf_data, fmt, out_dir, dpi, password)
}

/// Chain body with an explicit engine policy (also the unit-test entry point,
/// so tests never have to mutate the process-wide engine setting).
fn render_pdf_pages_chain_with_engine(
    engine: crate::utils::pdfium::PdfRenderEngine,
    pdf_data: &[u8],
    fmt: &str,
    out_dir: &std::path::Path,
    dpi: u32,
    password: Option<&str>,
) -> Result<crate::utils::pdfium::PdfRenderOutcome, String> {
    use crate::utils::pdfium::{self, PdfRenderMethod, PdfRenderOutcome};

    let mut fallback_reasons: Vec<String> = Vec::new();

    if engine.allows_pdfium() {
        match pdfium::render_with_pdfium(pdf_data, fmt, out_dir, dpi, password) {
            Ok(pages) if !pages.is_empty() => {
                return Ok(PdfRenderOutcome {
                    pages,
                    method: PdfRenderMethod::Pdfium,
                    fallback_reasons,
                });
            }
            Ok(_) => fallback_reasons.push("pdfium: the document produced no pages".to_string()),
            Err(reason) => fallback_reasons.push(format!("pdfium: {reason}")),
        }
        if engine.forces_pdfium() {
            return Err(format!(
                "pdf_render_engine=pdfium is configured but the PDFium backend failed: {}",
                fallback_reasons.join("; ")
            ));
        }
    } else {
        fallback_reasons.push("pdfium: disabled by pdf_render_engine=legacy".to_string());
    }

    match render_pdf_pages_native(pdf_data, fmt, out_dir, dpi) {
        Ok(pages) if !pages.is_empty() => {
            return Ok(PdfRenderOutcome {
                pages,
                method: PdfRenderMethod::Poppler,
                fallback_reasons,
            });
        }
        Ok(_) => fallback_reasons.push("poppler: pdftoppm produced no pages".to_string()),
        Err(reason) => fallback_reasons.push(format!("poppler: {reason}")),
    }

    match crate::utils::office_extract::extract_pdf_page_images_native(pdf_data, fmt, out_dir) {
        Ok(pages) if !pages.is_empty() => Ok(PdfRenderOutcome {
            pages,
            method: PdfRenderMethod::EmbeddedImages,
            fallback_reasons,
        }),
        Ok(_) => {
            fallback_reasons
                .push("embedded_images: the PDF contains no images to extract".to_string());
            Err(render_chain_failure(&fallback_reasons))
        }
        Err(reason) => {
            fallback_reasons.push(format!("embedded_images: {reason}"));
            Err(render_chain_failure(&fallback_reasons))
        }
    }
}

fn render_chain_failure(reasons: &[String]) -> String {
    format!(
        "PDF page rendering failed: no backend produced images ({})",
        reasons.join("; ")
    )
}

/// Data structure for rendered page image metadata.
#[derive(Debug, Clone)]
pub struct RenderedImage {
    pub page_index: usize,
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub size_bytes: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_find_libreoffice_returns_none_when_missing() {
        // When LibreOffice is not installed, find_libreoffice should return None.
        // We can't assert it returns None on all machines, but we can verify it doesn't panic.
        let _ = find_libreoffice();
    }

    #[test]
    fn test_convert_old_format_command_building() {
        // Verify command building logic by checking error path when soffice doesn't exist
        let result = convert_old_format("/nonexistent/soffice", b"data", "doc", "docx");
        assert!(result.is_err());
        let err = result.unwrap_err();
        // Should fail during LibreOffice execution, not during argument construction
        assert!(
            err.contains("LibreOffice conversion failed")
                || err.contains("No such file")
                || err.contains("The system cannot find"),
            "Unexpected error: {}",
            err
        );
    }

    #[test]
    fn test_render_pdf_pages_native_with_poppler_not_found() {
        // The zero-page fixture fails on both paths, but for different reasons:
        // without Poppler the locator reports "not found"; with Poppler the
        // process runs and fails. The old assertion (`contains("Poppler")`) was
        // satisfied by the usage text's copyright line in BOTH cases, so it
        // could not tell the two apart — assert on the actual branches.
        let temp_dir = tempfile::tempdir().unwrap();
        let pdf_data = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [] /Count 0 >>\nendobj\nxref\n0 3\n0000000000 65535 f\n0000000009 00000 n\n0000000058 00000 n\ntrailer\n<< /Size 3 /Root 1 0 R >>\nstartxref\n105\n%%EOF";
        let result = render_pdf_pages_native(pdf_data, "png", temp_dir.path(), 150);
        assert!(result.is_err());
        let err = result.unwrap_err();
        if find_pdftoppm().is_some() {
            assert!(
                err.starts_with("pdftoppm failed"),
                "with Poppler installed the error must come from the process, got: {}",
                err
            );
        } else {
            assert!(
                err.contains("pdftoppm not found"),
                "without Poppler the locator error must be reported, got: {}",
                err
            );
        }
    }

    #[test]
    fn test_render_pdf_pages_native_renders_with_real_poppler() {
        // Positive path: with Poppler installed the native renderer must really
        // produce page images (guards the `-r <dpi>` argv construction and the
        // output-file matching). Skipped when pdftoppm is not available.
        if find_pdftoppm().is_none() {
            eprintln!("pdftoppm not installed; skipping the positive Poppler render test");
            return;
        }
        let temp_dir = tempfile::tempdir().unwrap();
        let pdf = one_page_vector_pdf();
        let pages = render_pdf_pages_native(&pdf, "png", temp_dir.path(), 150)
            .expect("real pdftoppm must render the vector fixture");
        assert_eq!(pages.len(), 1);
        let (page_number, path, width, height, size) = &pages[0];
        assert_eq!(*page_number, 1);
        assert!(*size > 0, "rendered file must not be empty");
        let decoded = image::open(path).expect("rendered page must decode as an image");
        assert!(
            (decoded.width() as i64 - 417).abs() <= 1,
            "150 dpi width: {}",
            decoded.width()
        );
        assert!(
            (decoded.height() as i64 - 208).abs() <= 1,
            "150 dpi height: {}",
            decoded.height()
        );
        assert_eq!(
            (*width, *height),
            (decoded.width(), decoded.height()),
            "reported dimensions must match the decoded image"
        );
    }

    #[test]
    #[cfg(all(
        windows,
        any(target_arch = "x86_64", target_arch = "x86"),
        not(pdfium_asset_missing)
    ))]
    fn test_render_chain_prefers_pdfium() {
        use crate::utils::pdfium::PdfRenderMethod;

        let temp_dir = tempfile::tempdir().unwrap();
        let pdf = one_page_vector_pdf();
        let outcome = render_pdf_pages_chain(&pdf, "png", temp_dir.path(), 150, None)
            .expect("chain must render the fixture");
        assert_eq!(
            outcome.method,
            PdfRenderMethod::Pdfium,
            "fallback reasons: {:?}",
            outcome.fallback_reasons
        );
        assert!(
            outcome.fallback_reasons.is_empty(),
            "a PDFium success must not report fallback reasons: {:?}",
            outcome.fallback_reasons
        );
        assert_eq!(outcome.pages.len(), 1);

        let (page_number, path, width, height, size) = &outcome.pages[0];
        assert_eq!(*page_number, 1);
        assert!(*size > 0, "rendered file must not be empty");
        // 200×100 pt at 150 dpi = 416.67×208.33 px → 417×208 (±1 px tolerance).
        let decoded = image::open(path).expect("rendered page must decode as an image");
        assert!(
            (decoded.width() as i64 - 417).abs() <= 1,
            "150 dpi width: {}",
            decoded.width()
        );
        assert!(
            (decoded.height() as i64 - 208).abs() <= 1,
            "150 dpi height: {}",
            decoded.height()
        );
        assert_eq!(
            (*width, *height),
            (decoded.width(), decoded.height()),
            "reported dimensions must match the decoded image"
        );

        // 72 dpi → the page size in points.
        let temp_dir_72 = tempfile::tempdir().unwrap();
        let outcome_72 = render_pdf_pages_chain(&pdf, "png", temp_dir_72.path(), 72, None)
            .expect("chain must render at 72 dpi");
        assert_eq!(outcome_72.method, PdfRenderMethod::Pdfium);
        let (_, path_72, _, _, _) = &outcome_72.pages[0];
        let decoded_72 = image::open(path_72).expect("decode 72 dpi image");
        assert!(
            (decoded_72.width() as i64 - 200).abs() <= 1,
            "72 dpi width: {}",
            decoded_72.width()
        );
        assert!(
            (decoded_72.height() as i64 - 100).abs() <= 1,
            "72 dpi height: {}",
            decoded_72.height()
        );
    }

    #[test]
    #[cfg(all(
        windows,
        any(target_arch = "x86_64", target_arch = "x86"),
        not(pdfium_asset_missing)
    ))]
    fn test_render_chain_falls_back() {
        use crate::utils::pdfium::PdfRenderMethod;

        // Debug-only injection: force the PDFium backend to look unavailable.
        // Serial gate (`cargo test -- --test-threads=1`) keeps this race-free.
        std::env::set_var("RUST_MCP_PDFIUM_FORCE_FAIL", "1");
        let temp_dir = tempfile::tempdir().unwrap();
        let pdf = one_page_pdf_with_embedded_image();
        let outcome = render_pdf_pages_chain(&pdf, "png", temp_dir.path(), 150, None);
        std::env::remove_var("RUST_MCP_PDFIUM_FORCE_FAIL");

        let outcome = outcome.expect("a fallback backend must still render the fixture");
        assert_ne!(outcome.method, PdfRenderMethod::Pdfium);
        assert!(
            matches!(
                outcome.method,
                PdfRenderMethod::Poppler | PdfRenderMethod::EmbeddedImages
            ),
            "unexpected method: {:?}",
            outcome.method
        );
        assert!(
            !outcome.fallback_reasons.is_empty(),
            "the PDFium failure must be reported"
        );
        assert!(
            outcome
                .fallback_reasons
                .iter()
                .any(|reason| reason.contains("pdfium")),
            "reason must name the PDFium backend: {:?}",
            outcome.fallback_reasons
        );
        assert!(
            !outcome.pages.is_empty(),
            "pages must come from the fallback"
        );
    }

    #[test]
    fn test_render_chain_legacy_engine_skips_pdfium() {
        use crate::utils::pdfium::{PdfRenderEngine, PdfRenderMethod};

        // `legacy` (the Win7 escape hatch) must skip PDFium entirely.
        assert!(!PdfRenderEngine::Legacy.allows_pdfium());
        assert!(!PdfRenderEngine::Legacy.forces_pdfium());
        assert!(PdfRenderEngine::Auto.allows_pdfium());
        assert!(!PdfRenderEngine::Auto.forces_pdfium());
        assert!(PdfRenderEngine::Pdfium.forces_pdfium());

        // The chain with the legacy policy still renders through the fallbacks.
        let temp_dir = tempfile::tempdir().unwrap();
        let pdf = one_page_pdf_with_embedded_image();
        let outcome = render_pdf_pages_chain_with_engine(
            PdfRenderEngine::Legacy,
            &pdf,
            "png",
            temp_dir.path(),
            150,
            None,
        )
        .expect("legacy engine must still render through the fallbacks");
        assert_ne!(outcome.method, PdfRenderMethod::Pdfium);
        assert!(outcome
            .fallback_reasons
            .iter()
            .any(|reason| reason.contains("legacy")));
        assert!(!outcome.pages.is_empty());
    }

    /// One 200×100 pt page with a simple vector content stream (no fonts).
    /// Deliberately distinct from the zero-page string used by the poppler
    /// error-path test above.
    fn one_page_vector_pdf() -> Vec<u8> {
        use lopdf::{Dictionary, Document, Object, Stream};

        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();

        let content_id = doc.add_object(Stream::new(
            Dictionary::new(),
            b"0.2 0.4 0.8 rg 0 0 200 100 re f".to_vec(),
        ));

        let mut page = Dictionary::new();
        page.set("Type", "Page");
        page.set("Parent", pages_id);
        page.set(
            "MediaBox",
            Object::Array(vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Integer(200),
                Object::Integer(100),
            ]),
        );
        page.set("Contents", content_id);
        let page_id = doc.add_object(Object::Dictionary(page));

        let mut pages = Dictionary::new();
        pages.set("Type", "Pages");
        pages.set("Kids", vec![Object::Reference(page_id)]);
        pages.set("Count", 1i64);
        doc.objects.insert(pages_id, Object::Dictionary(pages));

        let mut catalog = Dictionary::new();
        catalog.set("Type", "Catalog");
        catalog.set("Pages", pages_id);
        let catalog_id = doc.add_object(Object::Dictionary(catalog));
        doc.trailer.set("Root", catalog_id);

        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).expect("serialize PDF fixture");
        bytes
    }

    /// Same 200×100 pt page, but with a 2×2 JPEG image XObject so the
    /// embedded-images fallback has something to extract on machines without
    /// Poppler (plan §6.1-4).
    fn one_page_pdf_with_embedded_image() -> Vec<u8> {
        use lopdf::{Dictionary, Document, Object, Stream};

        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();

        let jpeg = {
            let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(2, 2, |x, y| {
                image::Rgb([(x * 100) as u8, (y * 100) as u8, 64])
            }));
            let mut cursor = std::io::Cursor::new(Vec::new());
            image
                .write_to(&mut cursor, image::ImageFormat::Jpeg)
                .expect("encode JPEG fixture");
            cursor.into_inner()
        };
        let mut image_dict = Dictionary::new();
        image_dict.set("Type", "XObject");
        image_dict.set("Subtype", "Image");
        image_dict.set("Width", 2i64);
        image_dict.set("Height", 2i64);
        image_dict.set("ColorSpace", "DeviceRGB");
        image_dict.set("BitsPerComponent", 8i64);
        image_dict.set("Filter", "DCTDecode");
        let image_id = doc.add_object(Stream::new(image_dict, jpeg));

        let content_id = doc.add_object(Stream::new(
            Dictionary::new(),
            b"q 200 0 0 100 0 0 cm /Im1 Do Q".to_vec(),
        ));

        let mut xobjects = Dictionary::new();
        xobjects.set("Im1", image_id);
        let mut resources = Dictionary::new();
        resources.set("XObject", Object::Dictionary(xobjects));

        let mut page = Dictionary::new();
        page.set("Type", "Page");
        page.set("Parent", pages_id);
        page.set(
            "MediaBox",
            Object::Array(vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Integer(200),
                Object::Integer(100),
            ]),
        );
        page.set("Resources", Object::Dictionary(resources));
        page.set("Contents", content_id);
        let page_id = doc.add_object(Object::Dictionary(page));

        let mut pages = Dictionary::new();
        pages.set("Type", "Pages");
        pages.set("Kids", vec![Object::Reference(page_id)]);
        pages.set("Count", 1i64);
        doc.objects.insert(pages_id, Object::Dictionary(pages));

        let mut catalog = Dictionary::new();
        catalog.set("Type", "Catalog");
        catalog.set("Pages", pages_id);
        let catalog_id = doc.add_object(Object::Dictionary(catalog));
        doc.trailer.set("Root", catalog_id);

        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).expect("serialize PDF fixture");
        bytes
    }
}

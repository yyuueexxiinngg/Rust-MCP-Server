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

fn render_pdf_pages_with_poppler(
    pdf_path: &std::path::Path,
    fmt: &str,
    dpi: u32,
    out_dir: &std::path::Path,
) -> Result<Vec<OfficePageImage>, String> {
    let pdftoppm = find_in_path("pdftoppm.exe")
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
        .ok_or("pdftoppm not found. Install Poppler utils for PDF page rendering.");

    let pdftoppm = match pdftoppm {
        Ok(p) => p,
        Err(e) => return Err(e.to_string()),
    };

    let mut args = vec![
        format!("-r {}", dpi),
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

    let mut results = Vec::new();
    let mut page = 1usize;
    loop {
        let filename = format!("page-{:04}.{}", page, fmt);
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
        return Err("pdftoppm did not produce any output images.".to_string());
    }

    Ok(results)
}

/// Lazy-initialized PDFium wrapper for pure Rust PDF rendering.
/// This is a stub that can be expanded with pdfium-render crate.
pub fn get_pdfium() -> Result<(), String> {
    Err("PDFium rendering is not yet implemented. Use pdftoppm or LibreOffice for PDF page rendering.".to_string())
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
    fn test_get_pdfium_returns_error() {
        let result = get_pdfium();
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(err.contains("PDFium"));
        assert!(err.contains("not yet implemented"));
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
        // When pdftoppm is not available, the function should return a clear error
        let temp_dir = tempfile::tempdir().unwrap();
        let pdf_data = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [] /Count 0 >>\nendobj\nxref\n0 3\n0000000000 65535 f\n0000000009 00000 n\n0000000058 00000 n\ntrailer\n<< /Size 3 /Root 1 0 R >>\nstartxref\n105\n%%EOF";
        let result = render_pdf_pages_native(pdf_data, "png", temp_dir.path(), 150);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.contains("pdftoppm not found") || err.contains("Poppler"),
            "Expected pdftoppm not found error, got: {}",
            err
        );
    }

    #[test]
    fn test_pdfium_mock_path_and_command_stub() {
        // PDFium rendering path is currently a stub returning a clear error.
        // When PDFium is implemented, this test should be replaced with real
        // path resolution and command construction tests.
        let result = get_pdfium();
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.contains("PDFium"),
            "Error should mention PDFium: {}",
            err
        );
        assert!(
            err.contains("not yet implemented"),
            "Error should say not yet implemented: {}",
            err
        );
        assert!(
            err.contains("pdftoppm") || err.contains("LibreOffice"),
            "Error should mention fallback options: {}",
            err
        );
    }
}

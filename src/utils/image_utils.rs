use crate::utils::file_utils::{format_file_size, strip_unc_prefix};
use std::path::Path;

/// Maximum size (in bytes) of a single image the server delivers as an MCP
/// image block. Mainstream vision clients (e.g. Kimi Code) drop image parts
/// above 10 MB, so 8 MB leaves headroom for base64 expansion and client-side
/// resampling while staying under that hard gate.
pub(crate) const MEDIA_IMAGE_MAX_BYTES: u64 = 8 * 1024 * 1024;

/// MIME types accepted by mainstream vision model providers.
const PROVIDER_ACCEPTED_MIMES: &[&str] = &["image/png", "image/jpeg", "image/gif", "image/webp"];

fn is_provider_accepted(mime: &str) -> bool {
    PROVIDER_ACCEPTED_MIMES.contains(&mime)
}

/// Normalize image bytes into a format accepted by vision model providers.
///
/// Returns `(bytes, mime)`. Formats already accepted (PNG/JPEG/GIF/WebP) are
/// returned untouched; when a magic-byte sniff disagrees with `declared_mime`
/// the sniffed type wins, because clients decide acceptance from the bytes.
/// Decodable raster formats (BMP/TIFF/ICO, unknown extensions) are re-encoded
/// to PNG. SVG and AVIF/HEIC/HEIF cannot be converted here and yield an
/// actionable error message instead of an image block the client would drop.
pub(crate) fn normalize_to_provider_mime(
    data: &[u8],
    declared_mime: &str,
    source_path: &Path,
) -> Result<(Vec<u8>, String), String> {
    let declared = declared_mime.trim().to_ascii_lowercase();
    let sniffed = detect_mime_from_bytes(data);
    let effective = sniffed.unwrap_or(declared.as_str());
    // Every guidance/error path below shares this display form: callers pass
    // the canonicalized path, which carries the `\\?\` verbatim prefix on
    // Windows, so strip it to match the other path fields of the response.
    let source_display = strip_unc_prefix(&source_path.to_string_lossy());

    // Already acceptable — pass the bytes through untouched. When the magic
    // bytes are unknown, `effective` falls back to the declared MIME.
    if is_provider_accepted(effective) {
        return Ok((data.to_vec(), effective.to_string()));
    }

    if effective == "image/svg+xml" || effective == "image/svg" {
        return Err(format!(
            "SVG is not accepted by vision model providers, so '{}' was not sent as an image. \
             Use mode=\"text\" to read the SVG source, or convert it to PNG and retry mode=\"media\".",
            source_display
        ));
    }
    if matches!(effective, "image/avif" | "image/heic" | "image/heif") {
        return Err(format!(
            "{} is not accepted by vision model providers and cannot be converted server-side, \
             so '{}' was not sent as an image. Convert it to PNG/JPEG first (e.g. with ImageMagick) \
             and retry mode=\"media\".",
            effective, source_display
        ));
    }

    if data.len() as u64 > MEDIA_IMAGE_MAX_BYTES {
        return Err(format!(
            "Image '{}' is {}, too large to convert for delivery (limit {}). \
             Resize or compress it first, then retry mode=\"media\".",
            source_display,
            format_file_size(data.len() as u64),
            format_file_size(MEDIA_IMAGE_MAX_BYTES)
        ));
    }

    let image = decode_raster(data, effective).map_err(|e| {
        format!(
            "File '{}' is not a decodable image ({}): {}. \
             Convert it to PNG/JPEG and retry mode=\"media\".",
            source_display, effective, e
        )
    })?;
    let mut cursor = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|e| format!("Failed to convert '{}' to PNG: {}", source_display, e))?;
    Ok((cursor.into_inner(), "image/png".to_string()))
}

/// Upper bound (in bytes) on the decoded pixel buffer of one conversion. The
/// 8 MiB input gate does not bound the decompressed size (compressed TIFFs
/// expand well beyond it), so the decoder allocation is capped below the
/// image-crate default of 512 MiB while staying generous for large
/// legitimate rasters.
const DECODE_MAX_ALLOC_BYTES: u64 = 256 * 1024 * 1024;

/// Decode a non-accepted raster format; unknown MIME types fall back to
/// content-based format guessing. The decoder runs under an explicit
/// allocation limit so a small compressed input cannot balloon into
/// unbounded memory.
fn decode_raster(data: &[u8], mime: &str) -> Result<image::DynamicImage, String> {
    use image::{ImageFormat, ImageReader};
    let format = match mime {
        "image/bmp" | "image/x-bmp" => Some(ImageFormat::Bmp),
        "image/tiff" => Some(ImageFormat::Tiff),
        "image/x-icon" | "image/vnd.microsoft.icon" | "image/ico" | "image/icon" => {
            Some(ImageFormat::Ico)
        }
        _ => None,
    };
    let cursor = std::io::Cursor::new(data);
    let mut reader = match format {
        Some(f) => ImageReader::with_format(cursor, f),
        None => ImageReader::new(cursor)
            .with_guessed_format()
            .map_err(|e| e.to_string())?,
    };
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(DECODE_MAX_ALLOC_BYTES);
    reader.limits(limits);
    reader.decode().map_err(|e| e.to_string())
}

/// Try to parse image dimensions from file header.
/// Supports PNG, JPEG, GIF, WebP.
pub fn get_image_dimensions(path: &Path) -> Option<(u32, u32)> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = [0u8; 65536];
    let n = std::io::Read::read(&mut file, &mut buf).ok()?;
    get_image_dimensions_from_bytes(&buf[..n])
}

/// Parse image dimensions directly from already-read bytes.
/// Supports PNG, JPEG, GIF, WebP.
pub fn get_image_dimensions_from_bytes(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 16 {
        return None;
    }

    // PNG: IHDR chunk at offset 16, width at 16-19, height at 20-23
    if data.starts_with(b"\x89PNG\r\n\x1a\n") && data.len() >= 24 {
        let width = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
        let height = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
        return Some((width, height));
    }

    // GIF87a / GIF89a
    if (data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a")) && data.len() >= 10 {
        let width = u16::from_le_bytes([data[6], data[7]]) as u32;
        let height = u16::from_le_bytes([data[8], data[9]]) as u32;
        return Some((width, height));
    }

    // WebP: VP8X at offset 12, width/height at 24-30 (little endian, 24-bit)
    if data.starts_with(b"RIFF") && data.len() >= 30 && &data[8..12] == b"WEBP" {
        if &data[12..16] == b"VP8X" {
            let width = u32::from_le_bytes([data[24], data[25], data[26], 0]) + 1;
            let height = u32::from_le_bytes([data[27], data[28], data[29], 0]) + 1;
            return Some((width, height));
        }
        // VP8 (lossy) at offset 26 — check all 4 bytes to avoid VP8L/VP8X confusion
        if &data[12..16] == b"VP8 " && data.len() >= 30 {
            let width = u16::from_le_bytes([data[26], data[27]]) & 0x3FFF;
            let height = u16::from_le_bytes([data[28], data[29]]) & 0x3FFF;
            return Some((width as u32, height as u32));
        }
        // VP8L (lossless) — offset 21
        if &data[12..16] == b"VP8L" && data.len() >= 25 {
            let width = u16::from_le_bytes([data[21], data[22]]) & 0x3FFF;
            let height = u16::from_le_bytes([data[23], data[24]]) & 0x3FFF;
            return Some((width as u32, height as u32));
        }
    }

    // JPEG: scan SOF markers
    if data.starts_with(b"\xff\xd8") {
        let mut i = 2;
        while i + 9 < data.len() {
            if data[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = data[i + 1];
            // SOF0, SOF1, SOF2, SOF3, SOF5..SOF15, SOF17 (progressive)
            if (0xC0..=0xCF).contains(&marker) && marker != 0xC4 && marker != 0xC8 && marker != 0xCC
            {
                let height = u16::from_be_bytes([data[i + 5], data[i + 6]]) as u32;
                let width = u16::from_be_bytes([data[i + 7], data[i + 8]]) as u32;
                return Some((width, height));
            }
            // Skip segment
            if marker == 0xD9 {
                break; // EOI
            }
            if marker == 0xD8 {
                i += 2;
                continue;
            }
            if i + 3 < data.len() {
                let len = u16::from_be_bytes([data[i + 2], data[i + 3]]) as usize;
                i += 2 + len;
            } else {
                break;
            }
        }
    }

    None
}

/// Get MIME type for an image file based on its extension
pub fn get_image_mime_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => match ext.to_lowercase().as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "bmp" => "image/bmp",
            "webp" => "image/webp",
            "svg" => "image/svg+xml",
            "ico" => "image/x-icon",
            "tiff" | "tif" => "image/tiff",
            "avif" => "image/avif",
            "heic" => "image/heic",
            "heif" => "image/heif",
            _ => "application/octet-stream",
        },
        None => "application/octet-stream",
    }
}

/// Detect MIME type from image file bytes (magic bytes).
/// Returns None if the bytes don't match any known raster image format.
pub fn detect_mime_from_bytes(data: &[u8]) -> Option<&'static str> {
    if data.len() < 4 {
        return None;
    }
    if data.starts_with(b"\x89PNG") {
        Some("image/png")
    } else if data.starts_with(b"\xFF\xD8\xFF") {
        Some("image/jpeg")
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if data.starts_with(b"BM") {
        Some("image/bmp")
    } else if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        Some("image/webp")
    } else if data.starts_with(b"\x49\x49\x2A\x00") || data.starts_with(b"\x4D\x4D\x00\x2A") {
        Some("image/tiff")
    } else if data.starts_with(b"\x00\x00\x01\x00") {
        // ICO header: 2 reserved bytes + type 1 (icon). Mirrors the client
        // sniffer so a mislabeled .ico stream is converted instead of being
        // passed through under its wrong declared MIME.
        Some("image/x-icon")
    } else if data.len() >= 12 && &data[4..8] == b"ftyp" {
        // ISOBMFF containers: AVIF, HEIC, HEIF
        let brand = &data[8..12.min(data.len())];
        if brand == b"avif" || brand == b"avis" {
            Some("image/avif")
        } else if brand == b"heic"
            || brand == b"heix"
            || brand == b"hevc"
            || brand == b"heim"
            || brand == b"heis"
            || brand == b"hevm"
            || brand == b"hevs"
        {
            Some("image/heic")
        } else if brand == b"mif1" || brand == b"heif" {
            Some("image/heif")
        } else {
            None
        }
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_get_image_mime_type() {
        assert_eq!(get_image_mime_type(Path::new("test.png")), "image/png");
        assert_eq!(get_image_mime_type(Path::new("test.jpg")), "image/jpeg");
        assert_eq!(get_image_mime_type(Path::new("test.jpeg")), "image/jpeg");
        assert_eq!(get_image_mime_type(Path::new("test.gif")), "image/gif");
        assert_eq!(get_image_mime_type(Path::new("test.svg")), "image/svg+xml");
        assert_eq!(get_image_mime_type(Path::new("test.avif")), "image/avif");
        assert_eq!(get_image_mime_type(Path::new("test.heic")), "image/heic");
        assert_eq!(get_image_mime_type(Path::new("test.heif")), "image/heif");
        assert_eq!(
            get_image_mime_type(Path::new("test.unknown")),
            "application/octet-stream"
        );
    }

    #[test]
    fn test_detect_mime_from_bytes_avif() {
        // Minimal AVIF/HEIC/HEIF header: 4-byte size + 'ftyp' + brand
        let mut avif = vec![0u8; 12];
        avif[3] = 12; // size = 12 (big-endian)
        avif[4..8].copy_from_slice(b"ftyp");
        avif[8..12].copy_from_slice(b"avif");
        assert_eq!(detect_mime_from_bytes(&avif), Some("image/avif"));

        let mut heic = vec![0u8; 12];
        heic[3] = 12;
        heic[4..8].copy_from_slice(b"ftyp");
        heic[8..12].copy_from_slice(b"heic");
        assert_eq!(detect_mime_from_bytes(&heic), Some("image/heic"));

        let mut heif = vec![0u8; 12];
        heif[3] = 12;
        heif[4..8].copy_from_slice(b"ftyp");
        heif[8..12].copy_from_slice(b"mif1");
        assert_eq!(detect_mime_from_bytes(&heif), Some("image/heif"));

        let mut heif2 = vec![0u8; 12];
        heif2[3] = 12;
        heif2[4..8].copy_from_slice(b"ftyp");
        heif2[8..12].copy_from_slice(b"heif");
        assert_eq!(detect_mime_from_bytes(&heif2), Some("image/heif"));
    }

    #[test]
    fn test_detect_mime_from_bytes_ico() {
        // ICO header: 2 reserved bytes + type 1 (icon) — the same magic the
        // client-side sniffer checks. Cursor (.cur) files share the container
        // but are not images and must stay undetected.
        let ico = [0x00u8, 0x00, 0x01, 0x00, 0x01, 0x00];
        assert_eq!(detect_mime_from_bytes(&ico), Some("image/x-icon"));

        let cur = [0x00u8, 0x00, 0x02, 0x00, 0x01, 0x00];
        assert_eq!(detect_mime_from_bytes(&cur), None);
    }

    // ---- normalize_to_provider_mime ----

    fn encode_fixture(format: image::ImageFormat) -> Vec<u8> {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            2,
            2,
            image::Rgb([10, 20, 30]),
        ));
        let mut cursor = std::io::Cursor::new(Vec::new());
        img.write_to(&mut cursor, format).unwrap();
        cursor.into_inner()
    }

    #[test]
    fn test_normalize_png_passthrough() {
        let png = encode_fixture(image::ImageFormat::Png);
        let (bytes, mime) =
            normalize_to_provider_mime(&png, "image/png", Path::new("a.png")).unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(bytes, png);
    }

    #[test]
    fn test_normalize_gif_passthrough() {
        // GIF belongs to the provider-accepted set and must never be re-encoded
        // (re-encoding would drop animation frames).
        let gif = encode_fixture(image::ImageFormat::Gif);
        let (bytes, mime) =
            normalize_to_provider_mime(&gif, "image/gif", Path::new("a.gif")).unwrap();
        assert_eq!(mime, "image/gif");
        assert_eq!(bytes, gif);
    }

    #[test]
    fn test_normalize_mime_follows_bytes_over_declaration() {
        // A PNG saved with a .jpg name: the sniffed type must win because
        // clients decide acceptance from the bytes.
        let png = encode_fixture(image::ImageFormat::Png);
        let (bytes, mime) =
            normalize_to_provider_mime(&png, "image/jpeg", Path::new("a.jpg")).unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(bytes, png);
    }

    #[test]
    fn test_normalize_bmp_converts_to_png() {
        let bmp = encode_fixture(image::ImageFormat::Bmp);
        let (bytes, mime) =
            normalize_to_provider_mime(&bmp, "image/bmp", Path::new("a.bmp")).unwrap();
        assert_eq!(mime, "image/png");
        assert_ne!(bytes, bmp);
        let decoded = image::load_from_memory(&bytes).expect("converted bytes must be an image");
        assert_eq!((decoded.width(), decoded.height()), (2, 2));
    }

    #[test]
    fn test_normalize_tiff_converts_to_png() {
        let tiff = encode_fixture(image::ImageFormat::Tiff);
        let (bytes, mime) =
            normalize_to_provider_mime(&tiff, "image/tiff", Path::new("a.tiff")).unwrap();
        assert_eq!(mime, "image/png");
        assert!(image::load_from_memory(&bytes).is_ok());
    }

    #[test]
    fn test_normalize_svg_returns_guidance() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"></svg>"#;
        let err = normalize_to_provider_mime(svg, "image/svg+xml", Path::new("a.svg")).unwrap_err();
        assert!(err.contains("SVG"), "got: {err}");
        assert!(err.contains("mode=\"text\""), "got: {err}");
        assert!(err.contains("a.svg"), "got: {err}");
    }

    #[test]
    fn test_normalize_avif_returns_guidance() {
        let mut avif = vec![0u8; 12];
        avif[3] = 12;
        avif[4..8].copy_from_slice(b"ftyp");
        avif[8..12].copy_from_slice(b"avif");
        let err = normalize_to_provider_mime(&avif, "image/avif", Path::new("a.avif")).unwrap_err();
        assert!(err.contains("image/avif"), "got: {err}");
        assert!(err.contains("Convert it to PNG/JPEG"), "got: {err}");
    }

    #[test]
    fn test_normalize_oversized_conversion_rejected() {
        let data = vec![0u8; (MEDIA_IMAGE_MAX_BYTES + 1) as usize];
        let err =
            normalize_to_provider_mime(&data, "image/bmp", Path::new("huge.bmp")).unwrap_err();
        assert!(err.contains("too large to convert"), "got: {err}");
        assert!(err.contains("8.00 MB"), "got: {err}");
    }

    #[test]
    fn test_normalize_undecodable_image_errors() {
        let err = normalize_to_provider_mime(b"not an image", "image/bmp", Path::new("bad.bmp"))
            .unwrap_err();
        assert!(err.contains("not a decodable image"), "got: {err}");
        assert!(err.contains("bad.bmp"), "got: {err}");
    }

    #[test]
    fn test_normalize_error_strips_unc_prefix() {
        // Canonicalized paths carry the `\\?\` verbatim prefix on Windows; the
        // guidance text must match the other path fields of the same response.
        let unc = Path::new(r"\\?\C:\dir\a.svg");
        let err = normalize_to_provider_mime(
            br#"<svg xmlns="http://www.w3.org/2000/svg"></svg>"#,
            "image/svg+xml",
            unc,
        )
        .unwrap_err();
        assert!(err.contains(r"C:\dir\a.svg"), "got: {err}");
        assert!(!err.contains("\\\\?\\"), "got: {err}");
    }
}

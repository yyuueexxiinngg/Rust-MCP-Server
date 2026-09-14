//! Embedded PDFium: extraction into a private temp cache, integrity-checked
//! reuse, one-time loading and PDF page rendering (r6-pdfium, plan §2.1/§3.3).
//!
//! The payload embedded in this executable is a `chromium/7881` PDFium DLL whose
//! PE subsystem version was rewritten to 6.1 for Windows 7. It is zstd-compressed
//! and decompressed on first use into
//! `<temp>/rust-mcp-server-pdfium/<arch>-<sha256-prefix>/pdfium.dll`, then loaded
//! by absolute path. Every load — including a cache hit — re-verifies the
//! SHA256 of the file, so a tampered cache entry is rejected instead of loaded.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use pdfium_render::prelude::*;
use sha2::{Digest, Sha256};

use crate::utils::office_render::OfficePageImage;

include!(concat!(env!("OUT_DIR"), "/pdfium_assets.rs"));

/// Cache root directory name under the system temp directory. Deliberately
/// distinct from the snapshot directory (`rust-mcp-server-output`) so the two
/// cleanup routines cannot interfere.
const PDFIUM_CACHE_DIR: &str = "rust-mcp-server-pdfium";

/// Name of the `pdfium-render` cargo feature this build is paired with. It is
/// written into the user-visible fallback text because a version mismatch
/// between the embedded DLL and the crate bindings is the most likely cause of
/// a load failure (the libloading error itself carries no symbol names).
const PDFIUM_FEATURE_NAME: &str = "pdfium_latest";

/// Result of one page-render chain run.
pub struct PdfRenderOutcome {
    /// Rendered (or extracted) page images: (page_number, path, width, height, size).
    pub pages: Vec<OfficePageImage>,
    /// Backend that produced `pages`.
    pub method: PdfRenderMethod,
    /// Backends that were tried and failed, plus the reason. Empty when the
    /// first-choice backend (`pdfium`) produced the pages.
    pub fallback_reasons: Vec<String>,
}

/// Rendering backend identifier (user-visible as the read meta `method`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfRenderMethod {
    /// Embedded PDFium (preferred; no external tool required).
    Pdfium,
    /// External `pdftoppm` (Poppler), used when PDFium is unavailable.
    Poppler,
    /// Last resort: extract the images embedded in the PDF (lopdf).
    EmbeddedImages,
}

impl PdfRenderMethod {
    /// Stable string form used in the read meta.
    pub fn as_str(self) -> &'static str {
        match self {
            PdfRenderMethod::Pdfium => "pdfium",
            PdfRenderMethod::Poppler => "poppler",
            PdfRenderMethod::EmbeddedImages => "embedded_images",
        }
    }
}

/// Backend availability snapshot (meta / future WebUI). Does not extract
/// anything: it only reports whether a payload is embedded and whether this
/// process already loaded it.
#[derive(Debug, Clone)]
pub struct PdfiumBackendStatus {
    /// An embedded payload is part of this build.
    pub embedded: bool,
    /// `Pdfium` was initialized successfully in this process.
    pub loaded: bool,
    /// Initialization error, when a load was attempted and failed.
    pub error: Option<String>,
}

/// Render engine policy (`pdf_render_engine`, plan §2.4/§8.1 P5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfRenderEngine {
    /// PDFium → pdftoppm → embedded images (default).
    Auto,
    /// Force PDFium; no silent fallback (comparison/diagnosis switch).
    Pdfium,
    /// Skip PDFium entirely (Win7 field escape hatch).
    Legacy,
}

impl PdfRenderEngine {
    /// Map the configured value. **Case-sensitive by design**: `config.rs::validate`
    /// accepts only the exact lowercase values (the same convention as `preset`,
    /// `log_level` and `web_search_provider`), so this mapping performs no case
    /// folding either — the two places share one口径. An unrecognized value
    /// falls back to `Auto`, the safest mode (never silently `legacy`/`pdfium`).
    fn from_config_value(value: &str) -> Self {
        match value {
            "pdfium" => PdfRenderEngine::Pdfium,
            "legacy" => PdfRenderEngine::Legacy,
            _ => PdfRenderEngine::Auto,
        }
    }

    /// Whether the chain may attempt the PDFium backend.
    pub fn allows_pdfium(self) -> bool {
        !matches!(self, PdfRenderEngine::Legacy)
    }

    /// Whether a PDFium failure must surface instead of falling back.
    pub fn forces_pdfium(self) -> bool {
        matches!(self, PdfRenderEngine::Pdfium)
    }
}

/// Engine policy, set once at startup from the parsed configuration
/// (`legacy` is the Win7 field escape hatch; tests and library use see `auto`).
static RENDER_ENGINE: OnceLock<String> = OnceLock::new();

/// Process-wide extracted-library path (a cache hit is verified before use).
static LIBRARY_PATH: OnceLock<Result<PathBuf, String>> = OnceLock::new();

/// Process-wide PDFium instance: `FPDF_InitLibrary` must run only once per
/// process (the crate keeps its bindings in a global `OnceCell`, and a second
/// successful bind returns `PdfiumLibraryBindingsAlreadyInitialized`).
static PDFIUM: OnceLock<Result<Pdfium, String>> = OnceLock::new();

#[cfg(all(windows, target_arch = "x86_64", not(pdfium_asset_missing)))]
const PDFIUM_DLL_ZST: &[u8] = include_bytes!("../../assets/pdfium/x64/pdfium.dll.zst");
#[cfg(all(windows, target_arch = "x86", not(pdfium_asset_missing)))]
const PDFIUM_DLL_ZST: &[u8] = include_bytes!("../../assets/pdfium/x86/pdfium.dll.zst");
// Empty blob on every other target (non-Windows, other architectures, or an
// explicit `RUST_MCP_PDFIUM_OPTIONAL=1` build) → PDFium is unavailable and the
// caller degrades to the pdftoppm / embedded-image chain.
#[cfg(any(
    pdfium_asset_missing,
    not(all(windows, any(target_arch = "x86_64", target_arch = "x86")))
))]
const PDFIUM_DLL_ZST: &[u8] = &[];

/// Record the configured render engine (called once from `main` after the
/// configuration is parsed; the first value wins). The value is stored as-is:
/// `PdfRenderEngine::from_config_value` documents the shared case-sensitivity
/// 口径 with `config.rs::validate` (exact lowercase values only).
pub fn set_render_engine(value: &str) {
    let _ = RENDER_ENGINE.set(value.to_string());
}

/// The effective render engine (`auto` until configured).
pub fn render_engine() -> PdfRenderEngine {
    PdfRenderEngine::from_config_value(RENDER_ENGINE.get().map(String::as_str).unwrap_or("auto"))
}

fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    format!("{:x}", hasher.finalize())
}

/// Architecture prefix of the cache directory (`x64`/`x86`).
fn cache_arch_prefix() -> &'static str {
    #[cfg(target_arch = "x86_64")]
    {
        "x64"
    }
    #[cfg(target_arch = "x86")]
    {
        "x86"
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "x86")))]
    {
        "unsupported"
    }
}

fn cache_root() -> PathBuf {
    std::env::temp_dir().join(PDFIUM_CACHE_DIR)
}

/// Ensure the embedded library is extracted, verified and return its absolute
/// path. Idempotent: the work happens once per process, and each process
/// re-verifies the file before use.
pub fn ensure_library_file() -> Result<&'static Path, String> {
    match LIBRARY_PATH.get_or_init(|| ensure_library_in(&cache_root())) {
        Ok(path) => Ok(path.as_path()),
        Err(error) => Err(error.clone()),
    }
}

/// Availability snapshot; does not trigger extraction.
pub fn backend_status() -> PdfiumBackendStatus {
    let (loaded, error) = match PDFIUM.get() {
        Some(Ok(_)) => (true, None),
        Some(Err(error)) => (false, Some(error.clone())),
        None => (false, None),
    };
    PdfiumBackendStatus {
        embedded: !PDFIUM_DLL_ZST.is_empty(),
        loaded,
        error,
    }
}

/// Run `f` with the process-wide `Pdfium` instance, initializing it on first
/// use. Failures are returned to the caller, which owns the fallback decision.
pub fn with_pdfium<T>(f: impl FnOnce(&Pdfium) -> Result<T, String>) -> Result<T, String> {
    #[cfg(debug_assertions)]
    if std::env::var_os("RUST_MCP_PDFIUM_FORCE_FAIL").is_some() {
        // Debug-only test injection (plan §6.1-4): production diagnosis uses
        // `pdf_render_engine=legacy/auto` instead.
        return Err(
            "PDFium disabled by RUST_MCP_PDFIUM_FORCE_FAIL (debug-only test injection)".to_string(),
        );
    }
    match PDFIUM.get_or_init(load_pdfium) {
        Ok(pdfium) => f(pdfium),
        Err(error) => Err(error.clone()),
    }
}

fn load_pdfium() -> Result<Pdfium, String> {
    let path =
        ensure_library_file().map_err(|error| format!("embedded library unavailable: {error}"))?;
    let bindings = Pdfium::bind_to_library(path).map_err(|error| {
        format!(
            "load failed for {} (feature {}): {}",
            path.display(),
            PDFIUM_FEATURE_NAME,
            error
        )
    })?;
    Ok(Pdfium::new(bindings))
}

/// Render every PDF page with the embedded PDFium engine.
/// Must run inside `spawn_blocking` (the caller owns that decision).
pub fn render_with_pdfium(
    pdf_data: &[u8],
    fmt: &str,
    out_dir: &Path,
    dpi: u32,
    password: Option<&str>,
) -> Result<Vec<OfficePageImage>, String> {
    with_pdfium(|pdfium| {
        // PDF user space is 72 pt/inch, so the DPI scale factor is dpi / 72.
        let scale = dpi as f32 / 72.0;
        let config = PdfRenderConfig::new().scale_page_by_factor(scale);
        let document = pdfium
            .load_pdf_from_byte_slice(pdf_data, password)
            .map_err(|error| format!("document load failed: {error}"))?;
        let extension = image_extension(fmt);
        let page_count = document.pages().len();
        let mut pages: Vec<OfficePageImage> = Vec::with_capacity(page_count.max(0) as usize);
        for index in 0..page_count {
            let page_number = index + 1;
            // Per-page locals keep a single bitmap in memory at a time.
            let page = document
                .pages()
                .get(index)
                .map_err(|error| format!("page {page_number} access failed: {error}"))?;
            let bitmap = page
                .render_with_config(&config)
                .map_err(|error| format!("page {page_number} render failed: {error}"))?;
            let image = bitmap
                .as_image()
                .map_err(|error| format!("page {page_number} conversion failed: {error}"))?;
            let path = out_dir.join(format!("pdfium_page_{page_number:04}.{extension}"));
            image
                .save(&path)
                .map_err(|error| format!("page {page_number} image save failed: {error}"))?;
            let dimensions = crate::utils::image_utils::get_image_dimensions(&path);
            let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
            pages.push((
                page_number as usize,
                path.to_string_lossy().to_string(),
                dimensions.map(|d| d.0).unwrap_or(0),
                dimensions.map(|d| d.1).unwrap_or(0),
                size,
            ));
        }
        Ok(pages)
    })
}

fn image_extension(fmt: &str) -> &'static str {
    match fmt.trim().to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => "jpg",
        _ => "png",
    }
}

/// Extract the payload into `root/<arch>-<hash12>/pdfium.dll`, verifying every
/// existing file before reuse (plan §3.3).
fn ensure_library_in(root: &Path) -> Result<PathBuf, String> {
    if PDFIUM_DLL_ZST.is_empty() {
        return Err(
            "the embedded PDFium payload is not part of this build (PDFium ships on Windows \
             x64/x86 only; RUST_MCP_PDFIUM_OPTIONAL=1 removes it explicitly)"
                .to_string(),
        );
    }
    if PDFIUM_DLL_SHA256.len() < 12 || PDFIUM_DLL_SIZE == 0 {
        return Err("the generated PDFium asset constants are incomplete".to_string());
    }
    let directory = root.join(format!(
        "{}-{}",
        cache_arch_prefix(),
        &PDFIUM_DLL_SHA256[..12]
    ));
    let target = directory.join("pdfium.dll");

    sweep_stale_cache_dirs(root, &directory);

    if target.exists() {
        match verify_cached_library(&target) {
            Ok(()) => return Ok(target),
            Err(error) => {
                tracing::warn!(
                    "cached PDFium library {} failed verification ({}); re-extracting",
                    target.display(),
                    error
                );
                if let Err(remove_error) = std::fs::remove_file(&target) {
                    return Err(format!(
                        "cached PDFium library {} is invalid ({}) and cannot be replaced: {}",
                        target.display(),
                        error,
                        remove_error
                    ));
                }
            }
        }
    }

    write_cached_library(root, &directory, &target)?;
    verify_cached_library(&target)?;
    Ok(target)
}

/// Remove stale cache directories of THIS architecture only (name != the
/// current `<arch>-<hash12>` directory). Best effort; never touches the
/// directory returned to the caller.
fn sweep_stale_cache_dirs(root: &Path, current: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let prefix = format!("{}-", cache_arch_prefix());
    let current_name = current.file_name().map(|name| name.to_os_string());
    for entry in entries.flatten() {
        let path = entry.path();
        if Some(entry.file_name()) == current_name {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with(&prefix) {
            continue;
        }
        if let Err(error) = std::fs::remove_dir_all(&path) {
            tracing::warn!(
                "failed to remove stale PDFium cache directory {}: {}",
                path.display(),
                error
            );
        } else {
            tracing::debug!("removed stale PDFium cache directory {}", path.display());
        }
    }
}

/// Verify a cache file is a plain file (not a link / reparse point) whose
/// content matches the embedded payload size and SHA256.
fn verify_cached_library(path: &Path) -> Result<(), String> {
    ensure_plain_file(path)?;
    let data = std::fs::read(path)
        .map_err(|error| format!("cannot read {}: {}", path.display(), error))?;
    if data.len() as u64 != PDFIUM_DLL_SIZE {
        return Err(format!(
            "{} has {} bytes, expected {}",
            path.display(),
            data.len(),
            PDFIUM_DLL_SIZE
        ));
    }
    let digest = sha256_hex(&data);
    if digest != PDFIUM_DLL_SHA256 {
        return Err(format!(
            "{} failed the SHA256 check (expected {}, got {})",
            path.display(),
            PDFIUM_DLL_SHA256,
            digest
        ));
    }
    Ok(())
}

fn ensure_plain_file(path: &Path) -> Result<(), String> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|error| format!("cannot stat {}: {}", path.display(), error))?;
    if metadata.file_type().is_symlink() {
        return Err(format!(
            "{} is a symbolic link; refusing to load it",
            path.display()
        ));
    }
    if !metadata.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(format!(
                "{} is a reparse point; refusing to load it",
                path.display()
            ));
        }
    }
    Ok(())
}

fn ensure_plain_directory(path: &Path) -> Result<(), String> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|error| format!("cannot stat {}: {}", path.display(), error))?;
    if metadata.file_type().is_symlink() {
        return Err(format!(
            "{} is a symbolic link; refusing to use it as a cache directory",
            path.display()
        ));
    }
    if !metadata.is_dir() {
        return Err(format!("{} is not a directory", path.display()));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(format!(
                "{} is a reparse point; refusing to use it as a cache directory",
                path.display()
            ));
        }
    }
    Ok(())
}

fn write_cached_library(root: &Path, directory: &Path, target: &Path) -> Result<(), String> {
    std::fs::create_dir_all(directory)
        .map_err(|error| format!("cannot create {}: {}", directory.display(), error))?;
    ensure_plain_directory(root)?;
    ensure_plain_directory(directory)?;

    // Double insurance against link/reparse shenanigans: the resolved directory
    // must sit inside the system temp directory.
    let temp_root = std::fs::canonicalize(std::env::temp_dir())
        .map_err(|error| format!("cannot resolve the temp directory: {error}"))?;
    let canonical = std::fs::canonicalize(directory)
        .map_err(|error| format!("cannot resolve {}: {}", directory.display(), error))?;
    if !canonical.starts_with(&temp_root) {
        return Err(format!(
            "refusing to use the cache directory {} (resolved to {}, outside {})",
            directory.display(),
            canonical.display(),
            temp_root.display()
        ));
    }

    // Random-named temporary file + atomic persist; one retry on failure.
    let mut last_error = String::new();
    for attempt in 0..2 {
        match write_temp_and_persist(directory, target) {
            Ok(()) => return Ok(()),
            Err(error) => {
                tracing::warn!(
                    "PDFium cache write attempt {} failed: {}",
                    attempt + 1,
                    error
                );
                last_error = error;
            }
        }
    }
    Err(format!(
        "failed to extract the embedded PDFium library into {}: {}",
        directory.display(),
        last_error
    ))
}

fn write_temp_and_persist(directory: &Path, target: &Path) -> Result<(), String> {
    let payload = zstd::decode_all(PDFIUM_DLL_ZST)
        .map_err(|error| format!("the embedded PDFium payload cannot be decompressed: {error}"))?;
    if payload.len() as u64 != PDFIUM_DLL_SIZE {
        return Err(format!(
            "the embedded PDFium payload has {} bytes, expected {}",
            payload.len(),
            PDFIUM_DLL_SIZE
        ));
    }
    let digest = sha256_hex(&payload);
    if digest != PDFIUM_DLL_SHA256 {
        return Err(format!(
            "the embedded PDFium payload failed the SHA256 check (expected {}, got {})",
            PDFIUM_DLL_SHA256, digest
        ));
    }

    let mut temp = tempfile::Builder::new()
        .prefix("pdfium-")
        .suffix(".tmp")
        .tempfile_in(directory)
        .map_err(|error| {
            format!(
                "cannot create a temporary file in {}: {}",
                directory.display(),
                error
            )
        })?;
    temp.write_all(&payload)
        .map_err(|error| format!("cannot write {}: {}", temp.path().display(), error))?;
    temp.flush()
        .map_err(|error| format!("cannot flush {}: {}", temp.path().display(), error))?;
    match temp.persist(target) {
        Ok(_) => Ok(()),
        Err(persist_error) => {
            // Windows refuses to replace a file that another instance already
            // mapped as a DLL image. Reuse that file if it verifies.
            match verify_cached_library(target) {
                Ok(()) => Ok(()),
                Err(error) => Err(format!(
                    "cannot persist {} ({}); the existing file also failed verification: {}",
                    target.display(),
                    persist_error,
                    error
                )),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal PE parse (pure bytes, no objdump) for the subsystem assertion.
    fn pe_subsystem_version(data: &[u8]) -> Option<(u16, u16)> {
        let e_lfanew =
            u32::from_le_bytes([data[0x3C], data[0x3D], data[0x3E], data[0x3F]]) as usize;
        if data.get(e_lfanew..e_lfanew + 4) != Some(b"PE\0\0".as_slice()) {
            return None;
        }
        let magic = u16::from_le_bytes([*data.get(e_lfanew + 24)?, *data.get(e_lfanew + 25)?]);
        if magic != 0x10b && magic != 0x20b {
            return None;
        }
        let offset = e_lfanew + 72;
        let major = u16::from_le_bytes([*data.get(offset)?, *data.get(offset + 1)?]);
        let minor = u16::from_le_bytes([*data.get(offset + 2)?, *data.get(offset + 3)?]);
        Some((major, minor))
    }

    #[test]
    #[cfg(all(
        windows,
        any(target_arch = "x86_64", target_arch = "x86"),
        not(pdfium_asset_missing)
    ))]
    fn test_embedded_blob_roundtrip_hash() {
        assert!(!PDFIUM_DLL_ZST.is_empty(), "payload must be embedded");
        let payload = zstd::decode_all(PDFIUM_DLL_ZST).expect("payload must decompress");
        assert_eq!(payload.len() as u64, PDFIUM_DLL_SIZE);
        assert_eq!(sha256_hex(&payload), PDFIUM_DLL_SHA256);
        assert_eq!(pe_subsystem_version(&payload), Some((6, 1)));
    }

    #[test]
    #[cfg(all(
        windows,
        any(target_arch = "x86_64", target_arch = "x86"),
        not(pdfium_asset_missing)
    ))]
    fn test_ensure_library_file_is_idempotent() {
        let first = ensure_library_file().expect("library must extract");
        let before = std::fs::metadata(first).expect("metadata");
        let second = ensure_library_file().expect("second call must succeed");
        assert_eq!(first, second);
        let after = std::fs::metadata(second).expect("metadata");
        assert_eq!(before.len(), after.len());
        assert_eq!(
            before.modified().expect("mtime"),
            after.modified().expect("mtime"),
            "the second call must not rewrite the cached library"
        );
    }

    #[test]
    #[cfg(all(
        windows,
        any(target_arch = "x86_64", target_arch = "x86"),
        not(pdfium_asset_missing)
    ))]
    fn test_cache_reuse_rejects_tampered_file() {
        // Isolated cache root: once PDFium is loaded, Windows locks the real
        // cache file (image mapping), which would prevent the tamper+rewrite
        // this test performs. The logic under test is the same.
        let root = tempfile::tempdir().expect("temp dir");
        let target = ensure_library_in(root.path()).expect("first extraction must succeed");
        assert!(target.exists());

        let mut tampered = std::fs::read(&target).expect("read");
        let last = tampered.len() - 1;
        tampered[last] ^= 0xFF;
        std::fs::write(&target, &tampered).expect("tamper with the cached file");
        assert_ne!(
            sha256_hex(&std::fs::read(&target).expect("read")),
            PDFIUM_DLL_SHA256
        );

        // The next load must reject — never silently load — and rewrite the file.
        let recovered =
            ensure_library_in(root.path()).expect("tampered cache entry must be replaced");
        assert_eq!(recovered, target);
        verify_cached_library(&recovered).expect("rewritten file must verify");
    }

    #[test]
    #[cfg(all(
        windows,
        any(target_arch = "x86_64", target_arch = "x86"),
        not(pdfium_asset_missing)
    ))]
    fn test_cache_sweep_keeps_current_directory() {
        let root = tempfile::tempdir().expect("temp dir");
        let current = root
            .path()
            .join(format!("{}-deadbeef0000", cache_arch_prefix()));
        std::fs::create_dir_all(&current).expect("current dir");
        let stale_own = root
            .path()
            .join(format!("{}-cafebabe0000", cache_arch_prefix()));
        std::fs::create_dir_all(&stale_own).expect("stale own-arch dir");
        let other_prefix = if cache_arch_prefix() == "x64" {
            "x86"
        } else {
            "x64"
        };
        let other_arch = root.path().join(format!("{other_prefix}-0123456789ab"));
        std::fs::create_dir_all(&other_arch).expect("other-arch dir");

        sweep_stale_cache_dirs(root.path(), &current);

        assert!(
            current.exists(),
            "the current directory must never be removed"
        );
        assert!(
            !stale_own.exists(),
            "stale same-arch directories are removed"
        );
        assert!(
            other_arch.exists(),
            "directories of the other architecture must be left alone"
        );
    }
}

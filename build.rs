use std::io::Write;
use std::path::Path;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set("FileDescription", env!("CARGO_PKG_DESCRIPTION"));
        res.set("ProductName", "Rust MCP Server");
        res.set("FileVersion", env!("CARGO_PKG_VERSION"));
        res.set("ProductVersion", env!("CARGO_PKG_VERSION"));
        res.set("OriginalFilename", "rust-mcp-server.exe");
        res.set("InternalName", "rust-mcp-server");
        res.set("LegalCopyright", "Copyright (c) MCP Server Team");
        res.set_icon("assets/icon.ico");
        res.compile()?;

        let target = std::env::var("TARGET").unwrap_or_default();
        if target.contains("win7") {
            inject_yy_thunks(&target);
        }
    }

    prepare_pdfium_assets()?;
    prepare_python_libs()?;

    Ok(())
}

/// 冻结库数据索引（方案 §3.2/§3.3 层 1）。
///
/// `py_freeze!` 只收录 `python-libs/**/*.py`，非 `.py` 数据文件（certifi 的 `cacert.pem`、
/// text-unidecode 的 `data.bin`、dateutil 的 zoneinfo 压缩包等）需要独立通道：本函数扫描
/// `python-libs/data/**`，生成键为“内嵌相对路径”（如 `text_unidecode/data.bin`）的
/// `EMBEDDED_DATA` 表，由 `src/mcp/tools/python_libs.rs` include 进二进制。
///
/// 同时显式声明 `cargo:rerun-if-changed=python-libs`——proc macro 读取目录不进 Cargo
/// 依赖跟踪，一旦声明即进入显式模式（本函数同时列全其它输入：pdfium 资产由
/// `prepare_pdfium_assets` 自行声明）。
fn prepare_python_libs() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=python-libs");

    let data_root = Path::new("python-libs").join("data");
    let mut entries: Vec<(String, String)> = Vec::new();
    if data_root.is_dir() {
        collect_python_data(&data_root, &data_root, &mut entries)?;
    }
    entries.sort();

    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR")?;
    let out_dir = std::env::var("OUT_DIR")?;
    let out_path = Path::new(&out_dir).join("python_data_index.rs");
    let mut out = String::from(
        "// 由 build.rs 生成：python-libs/data/** 的内嵌数据索引（键 = 相对 python-libs/data 的路径）。\n",
    );
    out.push_str("pub static EMBEDDED_DATA: &[(&str, &[u8])] = &[\n");
    for (key, rel) in &entries {
        let abs = Path::new(&manifest_dir)
            .join("python-libs")
            .join("data")
            .join(rel);
        let literal = abs.to_string_lossy().replace('\\', "/");
        out.push_str(&format!(
            "    ({:?}, include_bytes!(\"{}\")),\n",
            key, literal
        ));
    }
    out.push_str("];\n");

    let mut file = std::fs::File::create(&out_path)?;
    file.write_all(out.as_bytes())?;
    drop(file);

    println!(
        "cargo:warning=python-libs: {} embedded data file(s) indexed",
        entries.len()
    );
    Ok(())
}

/// 递归收集 `python-libs/data/**` 下的所有文件（键 = 相对 `data/` 的 POSIX 路径）。
fn collect_python_data(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, String)>,
) -> Result<(), Box<dyn std::error::Error>> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_python_data(root, &path, out)?;
        } else {
            let rel = path.strip_prefix(root)?;
            let key = rel.to_string_lossy().replace('\\', "/");
            out.push((key, rel.to_string_lossy().replace('\\', "/")));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn inject_yy_thunks(target: &str) {
    // ── Architecture selection ──
    let (arch, platform_dir, yy_obj) = if target.contains("x86_64") {
        ("x64", "x64", "YY_Thunks_for_Win7.obj")
    } else {
        ("x86", "x86", "YY_Thunks_for_Win7_x86.obj")
    };

    // ── 1. VC-LTL5 v5.3.1: CRT replacement (ucrt/vcruntime → msvcrt.dll) ──
    // Embedded at assets/vc-ltl/{platform}/ — release libs only (no debug).
    // 6.0.6000.0 (Vista-level CRT), compatible with Win7+.
    println!(
        "cargo:rustc-link-search=native=assets/vc-ltl/{platform_dir}",
        platform_dir = platform_dir
    );

    // ── 2. YY-Thunks v1.2.2: Win8+ Windows API stubs ──
    // Embedded at assets/yy-thunks/
    println!("cargo:rustc-link-search=native=assets/yy-thunks");
    println!("cargo:rustc-link-arg={obj}", obj = yy_obj);

    // Suppress default kernel32.lib then re-link it AFTER YY-Thunks obj
    // so the thunked symbols take precedence.
    println!("cargo:rustc-link-arg=/NODEFAULTLIB:kernel32.lib");
    println!("cargo:rustc-link-arg=kernel32.lib");

    println!(
        "cargo:warning=VC-LTL5 v5.3.1 + YY-Thunks v1.2.2 ({arch}) injected for Win7 compatibility"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// PDFium assets (r6-pdfium, plan §3.2 / §4 step 3)
//
// Build-time chain (hard order, every step hash-anchored):
//   place/extract DLL → patch PE subsystem 10.0 → 6.1 (idempotent) →
//   verify sha256 == SENTINEL → compress or verify the existing `.zst` by content
//   (decompressed hash + subsystem) → decompress read-back assertion →
//   emit OUT_DIR/pdfium_assets.rs constants.
//
// The two PATCHED sentinels below are deliberately double-written (plan O1):
// they must stay byte-identical with `shared/specs/round6-pdfium-enable-plan.md`
// §3.2. They exist so the check cannot degrade into build.rs validating itself.
// ─────────────────────────────────────────────────────────────────────────────

/// Upstream release tag (bblanchon/pdfium-binaries) of the embedded payloads.
const PDFIUM_RELEASE_TAG: &str = "7881";

/// One architecture's asset set. Sizes/hashes are the plan §3.2 values for 7881.
struct PdfiumArch {
    /// Asset subdirectory / runtime cache prefix: `x64` or `x86`.
    arch: &'static str,
    /// DLL file name.
    lib_name: &'static str,
    /// Upstream archive file name (download + extraction source).
    archive_name: &'static str,
    /// SHA256 of the upstream `.tgz` archive (download integrity check).
    tgz_sha256: &'static str,
    /// SHA256 of the DLL after the PE subsystem rewrite (the only accepted payload).
    sentinel_sha256: &'static str,
    /// Payload size in bytes (unchanged by the 4-byte rewrite).
    dll_size: u64,
}

const PDFIUM_X64: PdfiumArch = PdfiumArch {
    arch: "x64",
    lib_name: "pdfium.dll",
    archive_name: "pdfium-win-x64.tgz",
    // 3,733,154 B; upstream DLL before the rewrite: 7,211,520 B sha256 79d4676b…
    tgz_sha256: "73cc0de638ac2095e7445bf56a38200a5b7c7ca0e9f4ba144598f2457377ac08",
    sentinel_sha256: "83681e0d11dbfd88f10a2af36b7298451ffacc0ed88405a86502df74caa93d7d",
    dll_size: 7_211_520,
};

const PDFIUM_X86: PdfiumArch = PdfiumArch {
    arch: "x86",
    lib_name: "pdfium.dll",
    archive_name: "pdfium-win-x86.tgz",
    // 3,601,879 B; upstream DLL before the rewrite: 6,710,272 B sha256 6c6a1efa…
    tgz_sha256: "cf02980c66a93eef007cfff861fe79d291f3c3dcd43258abf6e3099b682e7ec6",
    sentinel_sha256: "55a6e3c9256fd7248edab57b6d59126cbebf2ebf9e9fccbbe088961e94d07013",
    dll_size: 6_710_272,
};

fn pdfium_arch(target: &str) -> Option<&'static PdfiumArch> {
    if !target.contains("windows") {
        return None;
    }
    if target.contains("x86_64") {
        return Some(&PDFIUM_X64);
    }
    if target.contains("i686") || target.contains("i586") {
        return Some(&PDFIUM_X86);
    }
    None
}

fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(data);
    format!("{:x}", hasher.finalize())
}

fn prepare_pdfium_assets() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rustc-check-cfg=cfg(pdfium_asset_missing)");
    println!("cargo:rerun-if-env-changed=RUST_MCP_PDFIUM_OPTIONAL");

    let target = std::env::var("TARGET").unwrap_or_default();
    let Some(arch) = pdfium_arch(&target) else {
        // PDFium is embedded on Windows x64/x86 only; every other target gets the
        // empty blob and degrades to the pdftoppm / embedded-image chain at runtime.
        emit_pdfium_constants("", 0)?;
        return Ok(());
    };

    if std::env::var("RUST_MCP_PDFIUM_OPTIONAL").as_deref() == Ok("1") {
        println!("cargo:rustc-cfg=pdfium_asset_missing");
        println!(
            "cargo:warning=RUST_MCP_PDFIUM_OPTIONAL=1: building WITHOUT the embedded PDFium payload \
             (PDFium stays unavailable at runtime; the pdftoppm / embedded-image fallbacks are used)."
        );
        emit_pdfium_constants("", 0)?;
        return Ok(());
    }

    let assets_dir = Path::new("assets/pdfium").join(arch.arch);
    let lib_path = assets_dir.join(arch.lib_name);
    let zst_path = assets_dir.join(format!("{}.zst", arch.lib_name));
    let archive_path = assets_dir.join(arch.archive_name);

    println!("cargo:rerun-if-changed={}", lib_path.display());
    println!("cargo:rerun-if-changed={}", zst_path.display());

    if !lib_path.exists() {
        ensure_pdfium_dll(arch, &assets_dir, &lib_path, &zst_path, &archive_path)?;
    }
    if !lib_path.exists() {
        panic!(
            "PDFium asset missing: {} was not found and could not be restored.\n  \
             The payload ({} alongside it) is a repository file; its absence means a manual \
             deletion or a broken checkout, so the build fails loudly (debug and release alike) \
             instead of silently shipping a build without PDFium.\n  \
             Download the upstream archive from \
             https://github.com/bblanchon/pdfium-binaries/releases/tag/chromium%2F{} \
             (full asset: {}) or set RUST_MCP_PDFIUM_OPTIONAL=1 to build without PDFium.",
            lib_path.display(),
            zst_path.display(),
            PDFIUM_RELEASE_TAG,
            arch.tgz_sha256,
        );
    }

    patch_subsystem_version(&lib_path)?;
    verify_library_hash(&lib_path, arch)?;

    if zst_is_valid(&zst_path, arch)? {
        println!(
            "cargo:warning=zst verified (sha256 == SENTINEL, subsystem 6.1): {}",
            zst_path.display()
        );
    } else {
        compress_library(&lib_path, &zst_path)?;
    }
    verify_embedded_payload(&zst_path, arch)?;

    let size = std::fs::metadata(&lib_path)?.len();
    emit_pdfium_constants(arch.sentinel_sha256, size)?;
    Ok(())
}

/// Make sure the raw DLL exists: restore it from the committed `.zst` when that
/// payload is valid (offline-friendly), otherwise extract/download the archive.
fn ensure_pdfium_dll(
    arch: &PdfiumArch,
    assets_dir: &Path,
    lib_path: &Path,
    zst_path: &Path,
    archive_path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    if zst_is_valid(zst_path, arch)? {
        println!(
            "cargo:warning={} missing — restoring it from the verified embedded payload {}",
            lib_path.display(),
            zst_path.display()
        );
        restore_dll_from_zst(zst_path, lib_path)?;
        return Ok(());
    }

    if archive_path.exists() {
        verify_archive_checksum(archive_path, arch)?;
        println!(
            "cargo:warning=Extracting {} from {}...",
            arch.lib_name, arch.archive_name
        );
        extract_pdfium(archive_path, assets_dir, arch)?;
    } else {
        println!(
            "cargo:warning={} not found, attempting auto-download...",
            arch.archive_name
        );
        // Best effort: a failure here falls through to the missing-asset panic
        // below, which carries the full recovery guidance.
        if let Err(error) = download_pdfium(archive_path, arch)
            .and_then(|()| extract_pdfium(archive_path, assets_dir, arch))
        {
            println!("cargo:warning={error}");
        }
    }
    Ok(())
}

fn restore_dll_from_zst(
    zst_path: &Path,
    lib_path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let compressed = std::fs::read(zst_path)?;
    let payload = zstd::decode_all(&compressed[..])?;
    let dir = lib_path
        .parent()
        .ok_or("PDFium library path has no parent directory")?;
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::Builder::new()
        .prefix("pdfium-restore-")
        .suffix(".tmp")
        .tempfile_in(dir)?;
    tmp.write_all(&payload)?;
    tmp.flush()?;
    tmp.persist(lib_path)?;
    println!(
        "cargo:warning=Restored {} ({} bytes) from the embedded payload",
        lib_path.display(),
        payload.len()
    );
    Ok(())
}

/// Read the PE subsystem version (major, minor) plus its file offset.
/// Offset formula: `e_lfanew + 72` = PE signature (4) + COFF header (20) +
/// OptionalHeader MajorSubsystemVersion offset (48); identical for PE32/PE32+.
fn pe_subsystem_version(data: &[u8]) -> Result<(u16, u16, usize), String> {
    if data.len() < 0x40 {
        return Err("file is too small to hold a DOS/PE header".to_string());
    }
    let e_lfanew = u32::from_le_bytes([data[0x3C], data[0x3D], data[0x3E], data[0x3F]]) as usize;
    let signature_end = e_lfanew
        .checked_add(4)
        .ok_or_else(|| "PE header offset overflows".to_string())?;
    if data.get(e_lfanew..signature_end) != Some(b"PE\0\0".as_slice()) {
        return Err(format!("missing PE signature at offset 0x{e_lfanew:x}"));
    }
    let magic_offset = signature_end + 20;
    let magic_bytes = data
        .get(magic_offset..magic_offset + 2)
        .ok_or_else(|| "truncated PE optional header".to_string())?;
    let magic = u16::from_le_bytes([magic_bytes[0], magic_bytes[1]]);
    if magic != 0x10b && magic != 0x20b {
        return Err(format!("unexpected PE magic 0x{magic:x}"));
    }
    let version_offset = e_lfanew + 72;
    let version_bytes = data
        .get(version_offset..version_offset + 4)
        .ok_or_else(|| "truncated PE optional header (subsystem version)".to_string())?;
    let major = u16::from_le_bytes([version_bytes[0], version_bytes[1]]);
    let minor = u16::from_le_bytes([version_bytes[2], version_bytes[3]]);
    Ok((major, minor, version_offset))
}

/// Rewrite the PE subsystem version from 10.0 (upstream Chromium) to 6.1 (Win7).
/// Idempotent: an already-patched file is left untouched (mtime included).
fn patch_subsystem_version(path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let mut data = std::fs::read(path)?;
    let (major, minor, offset) =
        pe_subsystem_version(&data).map_err(|e| format!("{}: {e}", path.display()))?;
    match (major, minor) {
        (6, 1) => {
            println!(
                "cargo:warning={}: subsystem version already 6.1",
                path.display()
            );
        }
        (10, 0) => {
            data[offset..offset + 2].copy_from_slice(&6u16.to_le_bytes());
            data[offset + 2..offset + 4].copy_from_slice(&1u16.to_le_bytes());
            std::fs::write(path, &data)?;
            let written = std::fs::read(path)?;
            let (major, minor, _) = pe_subsystem_version(&written)
                .map_err(|e| format!("{}: {e} (read-back)", path.display()))?;
            if (major, minor) != (6, 1) {
                panic!(
                    "{}: subsystem rewrite did not stick (read back {}.{})",
                    path.display(),
                    major,
                    minor
                );
            }
            println!(
                "cargo:warning=patched subsystem version 10.0 → 6.1: {}",
                path.display()
            );
        }
        other => {
            panic!(
                "{}: unexpected subsystem version {}.{} — expected 10.0 (upstream chromium/{} DLL) \
                 or 6.1 (already patched)",
                path.display(),
                other.0,
                other.1,
                PDFIUM_RELEASE_TAG
            );
        }
    }
    Ok(())
}

/// The only accepted payload: size and SHA256 must match the hardcoded sentinel.
fn verify_library_hash(path: &Path, arch: &PdfiumArch) -> Result<(), Box<dyn std::error::Error>> {
    let data = std::fs::read(path)?;
    if data.len() as u64 != arch.dll_size {
        panic!(
            "PDFium payload size mismatch for {}: expected {} bytes, got {}",
            path.display(),
            arch.dll_size,
            data.len()
        );
    }
    let actual = sha256_hex(&data);
    if actual != arch.sentinel_sha256 {
        panic!(
            "PDFium payload sentinel mismatch for {}:\n  expected {}\n  actual   {}\n  \
             This means the upstream DLL changed, the PE rewrite offset drifted, or a \
             non-matching DLL was placed by hand. Update the assets AND the build.rs sentinel \
             together (plan §3.2 double-write rule).",
            path.display(),
            arch.sentinel_sha256,
            actual
        );
    }
    println!(
        "cargo:warning={}: sha256 == SENTINEL ({})",
        path.display(),
        actual
    );
    Ok(())
}

/// `.zst` validity is a CONTENT judgement (no mtime heuristics): the decompressed
/// payload must hash to the sentinel and carry subsystem version 6.1.
fn zst_is_valid(zst_path: &Path, arch: &PdfiumArch) -> Result<bool, Box<dyn std::error::Error>> {
    if !zst_path.exists() {
        return Ok(false);
    }
    let compressed = std::fs::read(zst_path)?;
    let payload = match zstd::decode_all(&compressed[..]) {
        Ok(payload) => payload,
        Err(e) => {
            println!(
                "cargo:warning={} is not a valid zstd stream ({}); regenerating it",
                zst_path.display(),
                e
            );
            return Ok(false);
        }
    };
    let (major, minor) = match pe_subsystem_version(&payload) {
        Ok((major, minor, _)) => (major, minor),
        Err(e) => {
            println!(
                "cargo:warning={} does not hold a usable PE payload ({}); regenerating it",
                zst_path.display(),
                e
            );
            return Ok(false);
        }
    };
    let valid = payload.len() as u64 == arch.dll_size
        && sha256_hex(&payload) == arch.sentinel_sha256
        && (major, minor) == (6, 1);
    if !valid {
        println!(
            "cargo:warning={} failed the content check (size {}, subsystem {}.{}); regenerating it",
            zst_path.display(),
            payload.len(),
            major,
            minor
        );
    }
    Ok(valid)
}

fn compress_library(lib_path: &Path, zst_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let data = std::fs::read(lib_path)?;
    // zstd level 17 balances compression ratio and speed (was 22)
    let compressed = zstd::encode_all(&data[..], 17)?;
    std::fs::write(zst_path, &compressed)?;
    println!(
        "cargo:warning=Compressed {} -> {} ({} bytes, {:.1}% of the payload)",
        lib_path.display(),
        zst_path.display(),
        compressed.len(),
        100.0 * compressed.len() as f64 / data.len() as f64
    );
    Ok(())
}

/// Decompress read-back assertion: turns "the embedded blob equals the patched
/// DLL" into a build-time invariant (debug and release alike).
fn verify_embedded_payload(
    zst_path: &Path,
    arch: &PdfiumArch,
) -> Result<(), Box<dyn std::error::Error>> {
    let compressed = std::fs::read(zst_path)?;
    let payload = zstd::decode_all(&compressed[..]).map_err(|e| {
        format!(
            "the embedded payload {} cannot be decompressed: {e}",
            zst_path.display()
        )
    })?;
    if payload.len() as u64 != arch.dll_size {
        panic!(
            "embedded payload size mismatch in {}: expected {} bytes, got {}",
            zst_path.display(),
            arch.dll_size,
            payload.len()
        );
    }
    let actual = sha256_hex(&payload);
    if actual != arch.sentinel_sha256 {
        panic!(
            "embedded payload hash mismatch in {}:\n  expected {}\n  actual   {}",
            zst_path.display(),
            arch.sentinel_sha256,
            actual
        );
    }
    let (major, minor, _) = pe_subsystem_version(&payload).map_err(|e| {
        format!(
            "embedded payload {} is not a PE file: {e}",
            zst_path.display()
        )
    })?;
    if (major, minor) != (6, 1) {
        panic!(
            "embedded payload {} carries subsystem version {}.{} — expected 6.1",
            zst_path.display(),
            major,
            minor
        );
    }
    println!(
        "cargo:warning=embedded payload read-back OK: {} (sha256 == SENTINEL, subsystem 6.1)",
        zst_path.display()
    );
    Ok(())
}

/// Emit the runtime constants (`src/utils/pdfium.rs` includes this file).
/// Empty values mean "no embedded payload" → PDFium is unavailable at runtime.
fn emit_pdfium_constants(sha256: &str, size: u64) -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = std::env::var("OUT_DIR")?;
    let path = Path::new(&out_dir).join("pdfium_assets.rs");
    let contents = format!(
        "// Generated by build.rs — single source of truth for the embedded PDFium payload.\n\
         pub const PDFIUM_DLL_SHA256: &str = \"{sha256}\";\n\
         pub const PDFIUM_DLL_SIZE: u64 = {size};\n"
    );
    std::fs::write(path, contents)?;
    Ok(())
}

fn verify_archive_checksum(
    archive_path: &Path,
    arch: &PdfiumArch,
) -> Result<(), Box<dyn std::error::Error>> {
    let data = std::fs::read(archive_path)?;
    let actual = sha256_hex(&data);
    if actual != arch.tgz_sha256 {
        return Err(format!(
            "SHA256 verification failed for {}\n  expected: {}\n  actual:   {}",
            archive_path.display(),
            arch.tgz_sha256,
            actual
        )
        .into());
    }
    println!(
        "cargo:warning=SHA256 verification passed for {}",
        archive_path.display()
    );
    Ok(())
}

fn find_file_in_dir(dir: &Path, name: &str) -> Option<std::path::PathBuf> {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if let Some(found) = find_file_in_dir(&path, name) {
                    return Some(found);
                }
            } else if path.file_name().map(|n| n == name).unwrap_or(false) {
                return Some(path);
            }
        }
    }
    None
}

fn download_pdfium(
    archive_path: &Path,
    arch: &PdfiumArch,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut last_err = None;
    for attempt in 0..3 {
        if attempt > 0 {
            let delay = 1u64 << (attempt - 1); // 1s, 2s, 4s
            println!("cargo:warning=Download attempt {attempt} failed, retrying in {delay}s...");
            std::thread::sleep(std::time::Duration::from_secs(delay));
        }
        match download_pdfium_once(archive_path, arch) {
            Ok(()) => {
                match std::fs::metadata(archive_path) {
                    Ok(meta) if meta.len() < 100_000 => {
                        println!(
                            "cargo:warning=Downloaded file is too small ({} bytes), likely corrupted",
                            meta.len()
                        );
                        let _ = std::fs::remove_file(archive_path);
                        last_err = Some("Downloaded file too small".to_string());
                        continue;
                    }
                    Err(e) => {
                        println!("cargo:warning=Failed to read downloaded file metadata: {e}");
                        let _ = std::fs::remove_file(archive_path);
                        last_err = Some(e.to_string());
                        continue;
                    }
                    _ => {}
                }

                if let Err(e) = verify_archive_checksum(archive_path, arch) {
                    println!("cargo:warning=Checksum verification failed: {e}");
                    let _ = std::fs::remove_file(archive_path);
                    last_err = Some(e.to_string());
                    continue;
                }
                return Ok(());
            }
            Err(e) => {
                println!("cargo:warning=Download attempt {} error: {e}", attempt + 1);
                last_err = Some(e.to_string());
            }
        }
    }
    Err(format!(
        "Download failed after 3 attempts: {}",
        last_err.unwrap_or_default()
    )
    .into())
}

fn download_pdfium_once(
    archive_path: &Path,
    arch: &PdfiumArch,
) -> Result<(), Box<dyn std::error::Error>> {
    let url = format!(
        "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F{}/{}",
        PDFIUM_RELEASE_TAG, arch.archive_name
    );
    let archive_arg = archive_path.to_string_lossy().to_string();

    // Try curl first (available on most platforms)
    let ok = std::process::Command::new("curl")
        .args([
            "-L",
            "-f",
            "-o",
            &archive_arg,
            "--connect-timeout",
            "30",
            "--max-time",
            "300",
            &url,
        ])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    if ok {
        return Ok(());
    }

    // Windows: fall back to PowerShell
    let _ = std::fs::remove_file(archive_path);
    let ok = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &format!(
                "try {{ Invoke-WebRequest -Uri '{}' -OutFile '{}' -UseBasicParsing; exit 0 }} catch {{ exit 1 }}",
                url,
                archive_path.display()
            ),
        ])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        return Ok(());
    }

    let _ = std::fs::remove_file(archive_path);
    Err("Download failed — check network connection or place the archive manually".into())
}

fn extract_pdfium(
    archive_path: &Path,
    assets_dir: &Path,
    arch: &PdfiumArch,
) -> Result<(), Box<dyn std::error::Error>> {
    let temp_extract = tempfile::tempdir()?;
    let extract_dir = temp_extract.path();
    let archive_arg = archive_path.to_string_lossy().to_string();
    let extract_arg = extract_dir.to_string_lossy().to_string();

    let ok = std::process::Command::new("tar")
        .args(["-xzf", &archive_arg, "-C", &extract_arg])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    if !ok {
        println!(
            "cargo:warning=tar command not available or failed, using native Rust extraction..."
        );
        extract_pdfium_native(archive_path, extract_dir)
            .map_err(|e| format!("Failed to extract archive with native tar: {e}"))?;
    }

    let lib_in_archive = extract_dir.join("bin").join(arch.lib_name);
    let lib_path = if lib_in_archive.exists() {
        Some(lib_in_archive)
    } else {
        find_file_in_dir(extract_dir, arch.lib_name)
    };

    if let Some(path) = lib_path {
        let dest = assets_dir.join(arch.lib_name);
        std::fs::create_dir_all(assets_dir)?;
        std::fs::copy(&path, &dest)?;
        println!(
            "cargo:warning=Extracted {} -> {}",
            arch.lib_name,
            dest.display()
        );
    }

    Ok(())
}

fn extract_pdfium_native(
    archive_path: &Path,
    extract_dir: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    use flate2::read::GzDecoder;
    use tar::Archive;

    let file = std::fs::File::open(archive_path)?;
    let decoder = GzDecoder::new(file);
    let mut archive = Archive::new(decoder);
    archive.unpack(extract_dir)?;
    Ok(())
}

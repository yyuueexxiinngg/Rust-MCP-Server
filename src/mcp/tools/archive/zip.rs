//! ZIP 格式实现：由原 `archive.rs` 的 create/extract/list/append 原样迁入，
//! 行为保持不变（防护常量改由 `Guard` 提供）；create 新增 `compression_method` 分支。

use rmcp::model::CallToolResult;
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::Path;

use super::atomic_write::AtomicWriteFile;
use super::path_safety::safe_extract_path;
use super::{extract_summary, success, ArchiveListEntry, CreateOptions, ExtractOptions};

/// 解析 ZIP 写入压缩方法（仅 create 使用，默认 deflate）。
pub(super) fn parse_compression_method(
    method: Option<&str>,
) -> Result<zip::CompressionMethod, String> {
    match method.map(|m| m.trim().to_ascii_lowercase()) {
        None => Ok(zip::CompressionMethod::Deflated),
        Some(m) => match m.as_str() {
            "deflate" => Ok(zip::CompressionMethod::Deflated),
            "zstd" => Ok(zip::CompressionMethod::Zstd),
            "bzip2" => Ok(zip::CompressionMethod::Bzip2),
            // zip 8.6 的 writer 对 LZMA/Deflate64 只读（write.rs 返回 UnsupportedArchive），故 create 不提供
            "lzma" | "deflate64" => Err(format!(
                "compression_method '{}' is decoding-only in the zip crate (read-only method); use deflate, zstd, bzip2, or none",
                m
            )),
            // PPMd 上游 writer 可写（zip 8.6.0 write.rs Ppmd 分支返回 Ok），本工具不开放
            "ppmd" => Err(
                "compression_method 'ppmd' is not exposed by this tool (the zip crate supports reading and writing PPMd); use deflate, zstd, bzip2, or none".to_string(),
            ),
            "none" | "stored" => Ok(zip::CompressionMethod::Stored),
            other => Err(format!(
                "Unsupported compression_method '{}'. Supported: deflate, zstd, bzip2, none",
                other
            )),
        },
    }
}

fn file_options<'a>(
    method: zip::CompressionMethod,
    level: u32,
    password: Option<&'a str>,
) -> zip::write::FileOptions<'a, ()> {
    let mut options = zip::write::SimpleFileOptions::default().compression_method(method);
    if !matches!(method, zip::CompressionMethod::Stored) {
        options = options.compression_level(Some(i64::from(level)));
    }
    if let Some(password) = password {
        options = options.with_aes_encryption(zip::AesMode::Aes256, password);
    }
    options
}

/// P3-1: ZIP entry timestamp derived from the source file's mtime, as local
/// wall-clock time (the list side labels DOS timestamps "(local time)").
///
/// DOS timestamps cannot represent years outside 1980-2107; a missing or
/// out-of-range mtime yields `None` and the caller keeps the options default.
fn zip_datetime(meta: &std::fs::Metadata) -> Option<zip::DateTime> {
    use chrono::{Datelike, Timelike};

    let local: chrono::DateTime<chrono::Local> = meta.modified().ok()?.into();
    let year = u16::try_from(local.year()).ok()?;
    if !(1980..=2107).contains(&year) {
        return None;
    }
    zip::DateTime::from_date_and_time(
        year,
        local.month() as u8,
        local.day() as u8,
        local.hour() as u8,
        local.minute() as u8,
        local.second() as u8,
    )
    .ok()
}

/// Copy per-entry options with the source mtime applied. `FileOptions` is
/// `Copy`, so every entry gets its own timestamp while the shared base options
/// stay untouched.
fn options_with_source_mtime<'a>(
    options: zip::write::FileOptions<'a, ()>,
    meta: &std::fs::Metadata,
) -> zip::write::FileOptions<'a, ()> {
    match zip_datetime(meta) {
        Some(datetime) => options.last_modified_time(datetime),
        None => options,
    }
}

pub(super) fn create(
    sources: &[String],
    archive_path: &Path,
    working_dir: &Path,
    level: u32,
    password: Option<&str>,
    method: zip::CompressionMethod,
    opts: &CreateOptions,
) -> Result<CallToolResult, String> {
    let file =
        File::create(archive_path).map_err(|e| format!("Failed to create archive file: {}", e))?;
    let mut writer = zip::ZipWriter::new(file);
    let options = file_options(method, level, password);
    let mut used: u64 = 0;

    for src in sources {
        let src_path =
            crate::utils::file_utils::ensure_path_within_working_dir(Path::new(&src), working_dir)
                .map_err(|e| e.to_string())?;

        if src_path.is_dir() {
            add_dir_to_zip(&mut writer, &src_path, &src_path, options, opts, &mut used)
                .map_err(|e| format!("Failed to add directory '{}': {}", src, e))?;
        } else if src_path.is_file() {
            let name_in_zip = src_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file")
                .to_string();
            if opts.is_excluded(&name_in_zip) {
                tracing::info!("Excluded by pattern during ZIP creation: {}", name_in_zip);
                continue;
            }
            used = used.saturating_add(src_path.metadata().map(|m| m.len()).unwrap_or(0));
            opts.check_budget(used)?;
            let entry_options = match src_path.metadata() {
                Ok(meta) => options_with_source_mtime(options, &meta),
                Err(_) => options,
            };
            writer
                .start_file(name_in_zip, entry_options)
                .map_err(|e| format!("Failed to start file '{}': {}", src, e))?;
            let mut f =
                File::open(&src_path).map_err(|e| format!("Failed to open '{}': {}", src, e))?;
            let mut buf = [0u8; 8192];
            loop {
                let n = f
                    .read(&mut buf)
                    .map_err(|e| format!("Failed to read '{}': {}", src, e))?;
                if n == 0 {
                    break;
                }
                writer
                    .write_all(&buf[..n])
                    .map_err(|e| format!("Failed to write '{}': {}", src, e))?;
            }
        }
    }
    writer
        .finish()
        .map_err(|e| format!("Failed to finalize archive: {}", e))?;
    let msg = if password.is_some() {
        format!(
            "Encrypted archive created successfully: {}",
            archive_path.display()
        )
    } else {
        format!("Archive created successfully: {}", archive_path.display())
    };
    Ok(success(msg))
}

/// 条目名解码（D-12）：UTF-8（含 ASCII）直取；非 UTF-8 原始字节优先按 GBK 解码
/// （中文 Windows 常见），解码有错则退回 zip crate 的 CP437 结果。
fn decode_entry_name<R: Read>(entry: &zip::read::ZipFile<'_, R>) -> String {
    let raw = entry.name_raw();
    match std::str::from_utf8(raw) {
        Ok(name) => name.to_string(),
        Err(_) => {
            let (decoded, _, had_errors) = encoding_rs::GBK.decode(raw);
            if had_errors {
                entry.name().to_string()
            } else {
                decoded.into_owned()
            }
        }
    }
}

/// 条目名归一化：反斜杠转正斜杠，去掉前导 `/`。
fn normalize_entry_name(decoded: &str) -> String {
    decoded.replace('\\', "/").trim_start_matches('/').to_string()
}

/// 解压前置校验（ARCNET-01）：在写入任何文件之前全量预检条目头。
///
/// 任一门拒绝时目标目录保持零残留；主循环保留同样的检查作为纵深防御
/// （损坏归档的数据级校验仍可能在写入途中失败）。
fn preflight_entries<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    opts: &ExtractOptions,
) -> Result<(), String> {
    let guard = &opts.guard;
    let mut total_uncompressed: u64 = 0;
    for i in 0..archive.len() {
        // by_index_raw 只读条目元数据（对加密条目同样可用）。
        let entry = archive
            .by_index_raw(i)
            .map_err(|e| format!("Failed to read archive entry {}: {}", i, e))?;
        let decoded_name = decode_entry_name(&entry);
        let name = normalize_entry_name(&decoded_name);
        if name.starts_with('\\') || name.contains(':') {
            return Err(
                "Invalid path in archive: contains absolute Windows path or drive letter"
                    .to_string(),
            );
        }
        if name.split('/').any(|part| part == "..") {
            return Err(
                "Invalid path in archive: contains parent directory references".to_string(),
            );
        }
        if !opts.matches_include(&name) {
            continue;
        }

        let entry_size = entry.size();
        let compressed_size = entry.compressed_size();
        if entry_size > guard.max_entry {
            return Err(format!(
                "Entry '{}' exceeds maximum uncompressed size ({} > max {}). Possible ZIP bomb.",
                name, entry_size, guard.max_entry
            ));
        }
        if compressed_size == 0 {
            if entry_size > 0 {
                return Err(format!(
                    "Entry '{}' has zero compressed size but non-zero uncompressed size. Possible ZIP bomb.",
                    name
                ));
            }
        } else if guard.max_ratio > 0 && entry_size / compressed_size > guard.max_ratio {
            return Err(format!(
                "Entry '{}' has suspicious compression ratio ({} > max {}). Possible ZIP bomb.",
                name,
                entry_size / compressed_size,
                guard.max_ratio
            ));
        }
        total_uncompressed = total_uncompressed.saturating_add(entry_size);
        if total_uncompressed > guard.max_total {
            return Err(format!(
                "Total uncompressed size exceeds maximum ({} > max {}). Possible ZIP bomb.",
                total_uncompressed, guard.max_total
            ));
        }
    }
    Ok(())
}

pub(super) fn extract(
    archive_path: &Path,
    dest: &Path,
    opts: &ExtractOptions,
) -> Result<CallToolResult, String> {
    let guard = &opts.guard;
    std::fs::create_dir_all(dest)
        .map_err(|e| format!("Failed to create destination directory: {}", e))?;
    let dest_canonical = std::fs::canonicalize(dest)
        .map_err(|e| format!("Failed to canonicalize destination: {}", e))?;
    let file = File::open(archive_path).map_err(|e| format!("Failed to open archive: {}", e))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("Failed to read archive: {}", e))?;

    if archive.len() > guard.max_entries {
        return Err(format!(
            "Archive contains too many entries ({} > max {}). Possible ZIP bomb.",
            archive.len(),
            guard.max_entries
        ));
    }

    let password = opts.password.as_deref();
    if password.is_none() {
        for i in 0..archive.len() {
            // by_index 对加密条目直接返回 PASSWORD_REQUIRED，用 by_index_raw 只读元数据
            let entry = archive
                .by_index_raw(i)
                .map_err(|e| format!("Failed to read archive entry {}: {}", i, e))?;
            if entry.encrypted() {
                return Err(
                    "Archive is encrypted but no password was provided for extract".to_string(),
                );
            }
        }
    }

    // ARCNET-01: all header-level gates run before the first byte is written.
    preflight_entries(&mut archive, opts)?;

    let mut total_uncompressed: u64 = 0;
    let mut extracted = Vec::new();
    let mut skipped_existing = 0usize;

    for i in 0..archive.len() {
        let mut entry = match password {
            Some(password) => archive
                .by_index_decrypt(i, password.as_bytes())
                .map_err(|e| {
                    format!(
                        "Failed to decrypt archive entry {} (wrong password?): {}",
                        i, e
                    )
                })?,
            None => archive
                .by_index(i)
                .map_err(|e| format!("Failed to read archive entry {}: {}", i, e))?,
        };
        let decoded_name = decode_entry_name(&entry);
        let name = normalize_entry_name(&decoded_name);
        let name = name.as_str();
        if name.starts_with('\\') || name.contains(':') {
            return Err(
                "Invalid path in archive: contains absolute Windows path or drive letter"
                    .to_string(),
            );
        }
        if name.split('/').any(|part| part == "..") {
            return Err(
                "Invalid path in archive: contains parent directory references".to_string(),
            );
        }
        if !opts.matches_include(name) {
            continue;
        }

        // ZIP bomb checks (already satisfied by the pre-flight scan; kept as
        // defence in depth for archives that could change between the passes).
        let entry_size = entry.size();
        let compressed_size = entry.compressed_size();
        if entry_size > guard.max_entry {
            return Err(format!(
                "Entry '{}' exceeds maximum uncompressed size ({} > max {}). Possible ZIP bomb.",
                name, entry_size, guard.max_entry
            ));
        }
        if compressed_size == 0 {
            if entry_size > 0 {
                return Err(format!(
                    "Entry '{}' has zero compressed size but non-zero uncompressed size. Possible ZIP bomb.",
                    name
                ));
            }
        } else if guard.max_ratio > 0 && entry_size / compressed_size > guard.max_ratio {
            return Err(format!(
                "Entry '{}' has suspicious compression ratio ({} > max {}). Possible ZIP bomb.",
                name,
                entry_size / compressed_size,
                guard.max_ratio
            ));
        }
        total_uncompressed = total_uncompressed.saturating_add(entry_size);
        if total_uncompressed > guard.max_total {
            return Err(format!(
                "Total uncompressed size exceeds maximum ({} > max {}). Possible ZIP bomb.",
                total_uncompressed, guard.max_total
            ));
        }

        // Skip symlinks in archive
        if entry.is_symlink() {
            tracing::warn!("Skipping symlink entry in ZIP: {}", name);
            continue;
        }

        let out_path = safe_extract_path(dest, &dest_canonical, name)?;

        if entry.is_dir() {
            std::fs::create_dir_all(&out_path).map_err(|e| {
                format!("Failed to create directory '{}': {}", out_path.display(), e)
            })?;
        } else {
            if !opts.overwrite && out_path.exists() {
                skipped_existing += 1;
                continue;
            }
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create parent directory: {}", e))?;
            }
            // 条目级临时文件 + 成功后原子改名：损坏/中断不截断既有文件。
            let mut out = AtomicWriteFile::create(&out_path)?;
            let mut buf = [0u8; 8192];
            let mut written: u64 = 0;
            loop {
                let n = entry
                    .read(&mut buf)
                    .map_err(|e| format!("Failed to read from archive: {}", e))?;
                if n == 0 {
                    break;
                }
                written = written.saturating_add(n as u64);
                if written > entry_size {
                    return Err(format!(
                        "Entry '{}' exceeds its declared size ({} > {}). Possible ZIP bomb.",
                        name, written, entry_size
                    ));
                }
                out.file_mut()
                    .write_all(&buf[..n])
                    .map_err(|e| format!("Failed to write file: {}", e))?;
            }
            if written != entry_size {
                return Err(format!(
                    "Failed to read from archive: entry '{}' decoded {} bytes but the header declares {}",
                    name, written, entry_size
                ));
            }
            out.persist()?;
        }
        extracted.push(decoded_name.clone());
    }
    Ok(success(extract_summary(
        extracted.len(),
        skipped_existing,
        dest,
    )))
}

pub(super) fn list_entries(archive_path: &Path) -> Result<Vec<ArchiveListEntry>, String> {
    let file = File::open(archive_path).map_err(|e| format!("Failed to open archive: {}", e))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("Failed to read archive: {}", e))?;
    let mut entries = Vec::new();
    for i in 0..archive.len() {
        let entry = archive
            .by_index_raw(i)
            .map_err(|e| format!("Failed to read entry {}: {}", i, e))?;
        entries.push(ArchiveListEntry {
            name: decode_entry_name(&entry),
            size: entry.size(),
            compressed_size: entry.compressed_size(),
            last_modified: entry
                .last_modified()
                .map(|d| {
                    format!(
                        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02} (local time)",
                        d.year(),
                        d.month(),
                        d.day(),
                        d.hour(),
                        d.minute(),
                        d.second()
                    )
                })
                .unwrap_or_default(),
            is_encrypted: Some(entry.encrypted()),
        });
    }
    Ok(entries)
}

pub(super) fn append(
    sources: &[String],
    archive_path: &Path,
    working_dir: &Path,
    level: u32,
    password: Option<&str>,
) -> Result<CallToolResult, String> {
    ensure_append_password_consistency(archive_path, password)?;
    let owned_password = password.map(|s| s.to_owned());

    let parent = archive_path.parent().unwrap_or(Path::new("."));
    let temp_file = tempfile::Builder::new()
        .suffix(".zip.tmp")
        .tempfile_in(parent)
        .map_err(|e| format!("Failed to create temp file: {}", e))?;
    let temp_path = temp_file.path();

    let mut writer = if archive_path.exists() {
        std::fs::copy(archive_path, temp_path)
            .map_err(|e| format!("Failed to copy existing archive to temp file: {}", e))?;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(temp_path)
            .map_err(|e| format!("Failed to open temp file: {}", e))?;
        zip::ZipWriter::new_append(file)
            .map_err(|e| format!("Failed to open archive for append: {}", e))?
    } else {
        let file =
            File::create(temp_path).map_err(|e| format!("Failed to create temp file: {}", e))?;
        zip::ZipWriter::new(file)
    };
    let options = file_options(
        zip::CompressionMethod::Deflated,
        level,
        owned_password.as_deref(),
    );

    for src in sources {
        let src_path =
            crate::utils::file_utils::ensure_path_within_working_dir(Path::new(&src), working_dir)
                .map_err(|e| e.to_string())?;
        if src_path.is_file() {
            let name_in_zip = src_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file")
                .to_string();
            let entry_options = match src_path.metadata() {
                Ok(meta) => options_with_source_mtime(options, &meta),
                Err(_) => options,
            };
            writer
                .start_file(name_in_zip, entry_options)
                .map_err(|e| format!("Failed to start file '{}': {}", src, e))?;
            let mut f =
                File::open(&src_path).map_err(|e| format!("Failed to open '{}': {}", src, e))?;
            let mut buf = [0u8; 8192];
            loop {
                let n = f
                    .read(&mut buf)
                    .map_err(|e| format!("Failed to read '{}': {}", src, e))?;
                if n == 0 {
                    break;
                }
                writer
                    .write_all(&buf[..n])
                    .map_err(|e| format!("Failed to write '{}': {}", src, e))?;
            }
        } else if src_path.is_dir() {
            let mut used = 0u64;
            add_dir_to_zip(
                &mut writer,
                &src_path,
                &src_path,
                options,
                &CreateOptions::default(),
                &mut used,
            )
            .map_err(|e| format!("Failed to add directory '{}': {}", src, e))?;
        }
    }
    writer
        .finish()
        .map_err(|e| format!("Failed to finalize archive: {}", e))?;

    // On Windows, copy then let NamedTempFile drop for automatic cleanup.
    // On Unix, persist atomically renames the temp file to the target.
    #[cfg(windows)]
    {
        std::fs::copy(temp_path, archive_path)
            .map_err(|e| format!("Failed to copy temp file to archive: {}", e))?;
        // temp_file is dropped here, auto-deleting the temp
    }
    #[cfg(not(windows))]
    {
        temp_file
            .persist(archive_path)
            .map_err(|e| format!("Failed to replace archive with temp file: {}", e))?;
    }

    let msg = if owned_password.is_some() {
        format!(
            "Encrypted archive appended successfully: {}",
            archive_path.display()
        )
    } else {
        format!("Archive appended successfully: {}", archive_path.display())
    };
    Ok(success(msg))
}

/// append 前校验密码与既有 ZIP 加密状态一致，消除半加密产物（方案 §4.3）。
///
/// 3b P2-1 加固：不仅判加密位，还用提供密码试解**首个加密条目**（AES 的
/// password-verification 字节 / ZipCrypto 的校验字节在打开时即校验）——
/// 错密码 append 明确拒绝，不再产生「各条目密码不同」的归档。
fn ensure_append_password_consistency(
    archive_path: &Path,
    password: Option<&str>,
) -> Result<(), String> {
    if !archive_path.exists() {
        return Ok(());
    }
    let file = File::open(archive_path)
        .map_err(|e| format!("Failed to open archive for append: {}", e))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| format!("Failed to open archive for append: {}", e))?;
    if archive.is_empty() {
        return Ok(());
    }
    let mut first_encrypted: Option<usize> = None;
    for i in 0..archive.len() {
        let entry = archive
            .by_index_raw(i)
            .map_err(|e| format!("Failed to read archive entry {}: {}", i, e))?;
        if entry.encrypted() {
            first_encrypted = Some(i);
            break;
        }
    }
    match (first_encrypted, password) {
        (Some(_), None) => Err(
            "Existing archive is encrypted but no password provided; append would create a mixed-encryption archive"
                .to_string(),
        ),
        (None, Some(_)) => Err(
            "Existing archive is not encrypted but a password was provided; append would create a mixed-encryption archive"
                .to_string(),
        ),
        (Some(index), Some(password)) => {
            let wrong_password = |e: String| -> String {
                format!(
                    "Existing archive entry {} cannot be decrypted with the provided password (wrong password?): {}",
                    index, e
                )
            };
            let mut entry = archive
                .by_index_decrypt(index, password.as_bytes())
                .map_err(|e| wrong_password(e.to_string()))?;
            // 读 1 字节兜底触发流级校验（ZipCrypto 弱校验的历史缺口）
            let mut probe = [0u8; 1];
            entry
                .read(&mut probe)
                .map_err(|e| wrong_password(e.to_string()))?;
            Ok(())
        }
        (None, None) => Ok(()),
    }
}

fn add_dir_to_zip<W: Write + std::io::Seek>(
    writer: &mut zip::ZipWriter<W>,
    base_dir: &Path,
    current_dir: &Path,
    options: zip::write::FileOptions<'_, ()>,
    opts: &CreateOptions,
    used: &mut u64,
) -> Result<(), String> {
    for entry in std::fs::read_dir(current_dir)
        .map_err(|e| format!("Failed to read dir '{}': {}", current_dir.display(), e))?
    {
        let entry =
            entry.map_err(|e| format!("Dir entry error in '{}': {}", current_dir.display(), e))?;
        let path = entry.path();

        // Skip symlinks during archive creation
        let meta = entry
            .metadata()
            .map_err(|e| format!("Failed to read metadata for '{}': {}", path.display(), e))?;
        if meta.file_type().is_symlink() {
            tracing::warn!("Skipping symlink during ZIP creation: {}", path.display());
            continue;
        }

        let name_in_zip = path
            .strip_prefix(base_dir)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .to_string()
            .replace('\\', "/");
        if opts.is_excluded(&name_in_zip) {
            tracing::info!("Excluded by pattern during ZIP creation: {}", name_in_zip);
            continue;
        }
        if path.is_dir() {
            writer
                .add_directory(
                    format!("{}/", name_in_zip),
                    options_with_source_mtime(options, &meta),
                )
                .map_err(|e| {
                    format!(
                        "Failed to add directory '{}' to archive: {}",
                        name_in_zip, e
                    )
                })?;
            add_dir_to_zip(writer, base_dir, &path, options, opts, used)?;
        } else if path.is_file() {
            *used = used.saturating_add(meta.len());
            opts.check_budget(*used)?;
            writer
                .start_file(&name_in_zip, options_with_source_mtime(options, &meta))
                .map_err(|e| format!("Failed to start file '{}' in archive: {}", name_in_zip, e))?;
            let mut f = File::open(&path)
                .map_err(|e| format!("Failed to open file '{}': {}", path.display(), e))?;
            let mut buf = [0u8; 8192];
            loop {
                let n = f
                    .read(&mut buf)
                    .map_err(|e| format!("Failed to read file '{}': {}", path.display(), e))?;
                if n == 0 {
                    break;
                }
                writer.write_all(&buf[..n]).map_err(|e| {
                    format!("Failed to write file '{}' to archive: {}", name_in_zip, e)
                })?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    /// P3-1: the list side labels DOS timestamps "(local time)"; the writer now
    /// stamps entries from the source mtime, so the two must agree up to DOS
    /// granularity (even seconds, truncated → at most 1 s; 2 s is the margin).
    fn assert_timestamp_near(entry_last_modified: &str, expected: SystemTime) {
        const FORMAT: &str = "%Y-%m-%dT%H:%M:%S (local time)";
        let expected_local: chrono::DateTime<chrono::Local> = expected.into();
        let expected_text = expected_local.format(FORMAT).to_string();
        let parse = |text: &str| {
            chrono::NaiveDateTime::parse_from_str(text, FORMAT)
                .unwrap_or_else(|e| panic!("cannot parse '{}' as '{}': {}", text, FORMAT, e))
        };
        let diff = (parse(entry_last_modified) - parse(&expected_text))
            .num_seconds()
            .abs();
        assert!(
            diff <= 2,
            "entry timestamp '{}' should be within 2 s of '{}'",
            entry_last_modified,
            expected_text
        );
    }

    fn write_file_with_mtime(path: &Path, contents: &[u8], mtime: SystemTime) {
        std::fs::write(path, contents).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(mtime).unwrap();
    }

    fn create_zip(working_dir: &Path, sources: &[&Path], archive_path: &Path) {
        let sources: Vec<String> = sources
            .iter()
            .map(|s| s.to_string_lossy().to_string())
            .collect();
        create(
            &sources,
            archive_path,
            working_dir,
            5,
            None,
            zip::CompressionMethod::Deflated,
            &CreateOptions::default(),
        )
        .unwrap();
    }

    #[test]
    fn test_create_zip_stamps_single_file_from_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let working_dir = dir.path();
        let src = working_dir.join("stamped.txt");
        let mtime = SystemTime::now() - Duration::from_secs(3600);
        write_file_with_mtime(&src, b"stamp", mtime);
        let archive_path = working_dir.join("stamped.zip");

        create_zip(working_dir, &[&src], &archive_path);

        let entries = list_entries(&archive_path).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "stamped.txt");
        assert_timestamp_near(&entries[0].last_modified, mtime);
    }

    #[test]
    fn test_create_zip_stamps_directory_and_file_entries() {
        let dir = tempfile::tempdir().unwrap();
        let working_dir = dir.path();
        let sub = working_dir.join("sub");
        let deep = sub.join("deep");
        std::fs::create_dir_all(&deep).unwrap();
        let inner = deep.join("inner.txt");
        let file_mtime = SystemTime::now() - Duration::from_secs(7200);
        write_file_with_mtime(&inner, b"inner", file_mtime);
        let dir_mtime = std::fs::metadata(&deep).unwrap().modified().unwrap();

        let archive_path = working_dir.join("tree.zip");
        create_zip(working_dir, &[&sub], &archive_path);

        let entries = list_entries(&archive_path).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(entries.len(), 2, "entries: {names:?}");
        let dir_entry = entries
            .iter()
            .find(|e| e.name == "deep/")
            .expect("directory entry");
        let file_entry = entries
            .iter()
            .find(|e| e.name == "deep/inner.txt")
            .expect("file entry");
        assert_timestamp_near(&dir_entry.last_modified, dir_mtime);
        assert_timestamp_near(&file_entry.last_modified, file_mtime);
    }

    #[test]
    fn test_append_zip_stamps_each_entry_from_its_own_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let working_dir = dir.path();
        let first = working_dir.join("first.txt");
        let second = working_dir.join("second.txt");
        let first_mtime = SystemTime::now() - Duration::from_secs(10800);
        let second_mtime = SystemTime::now() - Duration::from_secs(1800);
        write_file_with_mtime(&first, b"first", first_mtime);
        write_file_with_mtime(&second, b"second", second_mtime);
        let archive_path = working_dir.join("appended.zip");

        create_zip(working_dir, &[&first], &archive_path);
        append(
            &[second.to_string_lossy().to_string()],
            &archive_path,
            working_dir,
            5,
            None,
        )
        .unwrap();

        let entries = list_entries(&archive_path).unwrap();
        assert_eq!(entries.len(), 2);
        let first_entry = entries
            .iter()
            .find(|e| e.name == "first.txt")
            .expect("first entry");
        let second_entry = entries
            .iter()
            .find(|e| e.name == "second.txt")
            .expect("second entry");
        assert_timestamp_near(&first_entry.last_modified, first_mtime);
        assert_timestamp_near(&second_entry.last_modified, second_mtime);
    }
}

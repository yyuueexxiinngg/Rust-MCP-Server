//! 7z 实现（sevenz-rust2 0.11，纯 Rust）：create / extract / list；append 不支持。
//!
//! 设计限制（D-11 / 方案 §九，如实声明）：
//! - create 仅 LZMA2（可选 AES-256：内容加密 + 头加密），level 1-9 → LZMA2 preset。
//! - 头加密档案必须提供密码才能打开（无密码 → 明确报错）；打开后仍按头部声明做
//!   条目数/单条/总量预检，并对实际读取字节计数（防伪造头）。
//! - append 不支持（7z 需整体重建）。

use rmcp::model::CallToolResult;
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::Path;

use sevenz_rust2::{
    AesEncoderOptions, MethodOptions, Password, SevenZArchiveEntry, SevenZMethod,
    SevenZMethodConfiguration, SevenZReader, SevenZWriter,
};

use super::atomic_write::AtomicWriteFile;
use super::path_safety::safe_extract_path;
use super::{extract_summary, success, ArchiveListEntry, CreateOptions, ExtractOptions};

pub(super) fn create(
    sources: &[String],
    archive_path: &Path,
    working_dir: &Path,
    level: u32,
    password: Option<&str>,
    opts: &CreateOptions,
) -> Result<CallToolResult, String> {
    if let Some(password) = password {
        if password.is_empty() {
            return Err(
                "Password must not be empty for 7z encryption; omit 'password' to create an unencrypted archive"
                    .to_string(),
            );
        }
    }
    match create_inner(sources, archive_path, working_dir, level, password, opts) {
        Ok(result) => Ok(result),
        Err(err) => {
            // 清理半成品归档（失败时不留残缺 .7z）
            if archive_path.exists() {
                let _ = std::fs::remove_file(archive_path);
            }
            Err(err)
        }
    }
}

fn create_inner(
    sources: &[String],
    archive_path: &Path,
    working_dir: &Path,
    level: u32,
    password: Option<&str>,
    opts: &CreateOptions,
) -> Result<CallToolResult, String> {
    let file =
        File::create(archive_path).map_err(|e| format!("Failed to create archive file: {}", e))?;
    let mut writer =
        SevenZWriter::new(file).map_err(|e| format!("Failed to create archive: {}", e))?;

    let lzma2 = sevenz_rust2::lzma::LZMA2Options::with_preset(level.clamp(1, 9));
    let mut methods: Vec<SevenZMethodConfiguration> = Vec::new();
    if let Some(password) = password {
        methods.push(AesEncoderOptions::new(Password::from(password)).into());
    }
    methods.push(
        SevenZMethodConfiguration::new(SevenZMethod::LZMA2)
            .with_options(MethodOptions::LZMA2(lzma2)),
    );
    writer.set_content_methods(methods);
    writer.set_encrypt_header(password.is_some());

    let mut used = 0u64;
    for src in sources {
        let src_path =
            crate::utils::file_utils::ensure_path_within_working_dir(Path::new(&src), working_dir)
                .map_err(|e| e.to_string())?;
        if src_path.is_dir() {
            add_dir_to_7z(&mut writer, &src_path, &src_path, opts, &mut used)
                .map_err(|e| format!("Failed to add directory '{}': {}", src, e))?;
        } else if src_path.is_file() {
            let name = src_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file")
                .to_string();
            if opts.is_excluded(&name) {
                tracing::info!("Excluded by pattern during 7z creation: {}", name);
                continue;
            }
            used = used.saturating_add(src_path.metadata().map(|m| m.len()).unwrap_or(0));
            opts.check_budget(used)?;
            let entry = SevenZArchiveEntry::from_path(&src_path, name);
            let input =
                File::open(&src_path).map_err(|e| format!("Failed to open '{}': {}", src, e))?;
            writer
                .push_archive_entry(entry, Some(input))
                .map_err(|e| format!("Failed to add file '{}': {}", src, e))?;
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

fn add_dir_to_7z<W: Write + Seek>(
    writer: &mut SevenZWriter<W>,
    base_dir: &Path,
    current_dir: &Path,
    opts: &CreateOptions,
    used: &mut u64,
) -> Result<(), String> {
    for entry in std::fs::read_dir(current_dir)
        .map_err(|e| format!("Failed to read dir '{}': {}", current_dir.display(), e))?
    {
        let entry =
            entry.map_err(|e| format!("Dir entry error in '{}': {}", current_dir.display(), e))?;
        let path = entry.path();
        let meta = entry
            .metadata()
            .map_err(|e| format!("Failed to read metadata for '{}': {}", path.display(), e))?;
        if meta.file_type().is_symlink() {
            tracing::warn!("Skipping symlink during 7z creation: {}", path.display());
            continue;
        }
        let name_in_7z = path
            .strip_prefix(base_dir)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .to_string()
            .replace('\\', "/");
        if opts.is_excluded(&name_in_7z) {
            tracing::info!("Excluded by pattern during 7z creation: {}", name_in_7z);
            continue;
        }
        if meta.is_dir() {
            let entry = SevenZArchiveEntry::from_path(&path, name_in_7z.clone());
            writer
                .push_archive_entry::<&[u8]>(entry, None)
                .map_err(|e| {
                    format!("Failed to add directory '{}' to archive: {}", name_in_7z, e)
                })?;
            add_dir_to_7z(writer, base_dir, &path, opts, used)?;
        } else if meta.is_file() {
            *used = used.saturating_add(meta.len());
            opts.check_budget(*used)?;
            let entry = SevenZArchiveEntry::from_path(&path, name_in_7z.clone());
            let input = File::open(&path)
                .map_err(|e| format!("Failed to open file '{}': {}", path.display(), e))?;
            writer
                .push_archive_entry(entry, Some(input))
                .map_err(|e| format!("Failed to add file '{}' to archive: {}", name_in_7z, e))?;
        }
    }
    Ok(())
}

pub(super) fn list_entries(
    archive_path: &Path,
    password: Option<&str>,
) -> Result<Vec<ArchiveListEntry>, String> {
    let password = password.map(Password::from).unwrap_or_default();
    let provided = !password.is_empty();
    let reader =
        SevenZReader::open(archive_path, password).map_err(|e| map_open_error(e, provided))?;
    let archive = reader.archive();
    let mut entries = Vec::new();
    for (index, file) in archive.files.iter().enumerate() {
        let encrypted = archive
            .stream_map
            .file_folder_index
            .get(index)
            .and_then(|folder| *folder)
            .map(|folder_index| {
                archive.folders[folder_index]
                    .coders
                    .iter()
                    .any(|coder| coder.decompression_method_id() == SevenZMethod::ID_AES256SHA256)
            })
            .unwrap_or(false);
        entries.push(ArchiveListEntry {
            name: file.name.clone(),
            size: file.size,
            compressed_size: file.compressed_size,
            last_modified: format_file_time(file.has_last_modified_date, file.last_modified_date),
            is_encrypted: Some(encrypted),
        });
    }
    Ok(entries)
}

pub(super) fn extract(
    archive_path: &Path,
    dest: &Path,
    opts: &ExtractOptions,
) -> Result<CallToolResult, String> {
    let password = opts
        .password
        .as_deref()
        .map(Password::from)
        .unwrap_or_default();
    let provided = !password.is_empty();
    let mut reader =
        SevenZReader::open(archive_path, password).map_err(|e| map_open_error(e, provided))?;

    // 头部预检（头加密档需密码打开后同样生效）
    {
        let files = &reader.archive().files;
        if files.len() > opts.guard.max_entries {
            return Err(format!(
                "Archive contains too many entries ({} > max {}). Possible ZIP bomb.",
                files.len(),
                opts.guard.max_entries
            ));
        }
        let mut total: u64 = 0;
        for file in files {
            if file.size > opts.guard.max_entry {
                return Err(format!(
                    "Entry '{}' exceeds maximum uncompressed size ({} > max {}). Possible ZIP bomb.",
                    file.name, file.size, opts.guard.max_entry
                ));
            }
            total = total.saturating_add(file.size);
            if total > opts.guard.max_total {
                return Err(format!(
                    "Total uncompressed size exceeds maximum ({} > max {}). Possible ZIP bomb.",
                    total, opts.guard.max_total
                ));
            }
        }
    }

    std::fs::create_dir_all(dest)
        .map_err(|e| format!("Failed to create destination directory: {}", e))?;
    let dest_canonical = std::fs::canonicalize(dest)
        .map_err(|e| format!("Failed to canonicalize destination: {}", e))?;

    let mut state = ExtractState::default();
    let mut failure: Option<String> = None;
    let result = reader.for_each_entries(|entry, entry_reader| {
        if failure.is_some() {
            return Ok(false);
        }
        if let Err(err) = extract_one(entry, entry_reader, dest, &dest_canonical, opts, &mut state)
        {
            failure = Some(err);
            return Ok(false);
        }
        Ok(true)
    });
    if let Some(err) = failure {
        return Err(err);
    }
    if let Err(err) = result {
        return Err(map_decode_error(err, provided));
    }
    Ok(success(extract_summary(
        state.count,
        state.skipped_existing,
        dest,
    )))
}

#[derive(Default)]
struct ExtractState {
    count: usize,
    skipped_existing: usize,
    total_written: u64,
}

fn extract_one(
    entry: &SevenZArchiveEntry,
    entry_reader: &mut dyn Read,
    dest: &Path,
    dest_canonical: &Path,
    opts: &ExtractOptions,
    state: &mut ExtractState,
) -> Result<(), String> {
    let name = entry.name.replace('\\', "/");
    if !opts.matches_include(&name) {
        return Ok(());
    }
    let out_path = safe_extract_path(dest, dest_canonical, &name)?;

    if entry.is_directory {
        std::fs::create_dir_all(&out_path)
            .map_err(|e| format!("Failed to create directory '{}': {}", out_path.display(), e))?;
        state.count += 1;
        return Ok(());
    }

    if !opts.overwrite && out_path.exists() {
        state.skipped_existing += 1;
        return Ok(());
    }
    let parent = out_path.parent().unwrap_or(dest);
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("Failed to create parent directory: {}", e))?;
    // P1-1：先写同目录临时文件，条目完整解码成功后再原子改名——
    // 7z 在流末尾才校验（AES-HMAC/LZMA/CRC），错密码或损坏会先输出垃圾字节；
    // 直写最终路径会把 dest 既有文件截断。
    let mut out = AtomicWriteFile::create(&out_path)?;
    let mut buf = [0u8; 8192];
    let mut written: u64 = 0;
    loop {
        let n = entry_reader.read(&mut buf).map_err(|e| {
            if opts.password.is_some() {
                format!("Failed to read from archive: {} (wrong password?)", e)
            } else {
                format!("Failed to read from archive: {}", e)
            }
        })?;
        if n == 0 {
            break;
        }
        written = written.saturating_add(n as u64);
        state.total_written = state.total_written.saturating_add(n as u64);
        if written > opts.guard.max_entry {
            return Err(format!(
                "Entry '{}' exceeds maximum uncompressed size ({} > max {}). Possible ZIP bomb.",
                name, written, opts.guard.max_entry
            ));
        }
        if state.total_written > opts.guard.max_total {
            return Err(format!(
                "Total uncompressed size exceeds maximum ({} > max {}). Possible ZIP bomb.",
                state.total_written, opts.guard.max_total
            ));
        }
        if written > entry.size {
            return Err(format!(
                "Entry '{}' exceeds its declared size ({} > {}). Possible ZIP bomb.",
                name, written, entry.size
            ));
        }
        out.file_mut()
            .write_all(&buf[..n])
            .map_err(|e| format!("Failed to write file: {}", e))?;
    }
    // 定化：7z 的 AES-256 无密码校验字节，错密码解出的垃圾若首字节恰为 LZMA2
    // 结束标记（0x00），库解码器会返回干净 EOF（无错误），且 BoundedReader /
    // Crc32VerifyingReader 对短读不做 CRC 校验 → 静默写出 0/短文件。
    // 显式核对声明大小，把「静默短写」转为确定性错误（错密码必失败、既有文件不被覆盖）。
    if written != entry.size {
        return Err(format!(
            "Failed to read from archive: entry '{}' decoded {} bytes but the header declares {} (wrong password or corrupted archive?)",
            name, written, entry.size
        ));
    }
    out.persist()?;
    state.count += 1;
    Ok(())
}

fn map_open_error(err: sevenz_rust2::Error, password_provided: bool) -> String {
    match err {
        sevenz_rust2::Error::PasswordRequired => {
            "Archive header is encrypted but no password was provided".to_string()
        }
        sevenz_rust2::Error::MaybeBadPassword(inner) => {
            format!("Failed to decrypt archive (wrong password?): {}", inner)
        }
        other => {
            if password_provided {
                format!("Failed to read archive: {} (wrong password?)", other)
            } else {
                format!("Failed to read archive: {}", other)
            }
        }
    }
}

fn map_decode_error(err: sevenz_rust2::Error, password_provided: bool) -> String {
    match err {
        sevenz_rust2::Error::PasswordRequired => {
            "Archive is encrypted but no password was provided".to_string()
        }
        sevenz_rust2::Error::MaybeBadPassword(inner) => {
            format!("Failed to decrypt archive (wrong password?): {}", inner)
        }
        other => {
            if password_provided {
                format!("Failed to read archive: {} (wrong password?)", other)
            } else {
                format!("Failed to read archive: {}", other)
            }
        }
    }
}

fn format_file_time(has_time: bool, time: sevenz_rust2::nt_time::FileTime) -> String {
    if !has_time {
        return String::new();
    }
    let secs = time.to_unix_time_secs();
    match chrono::DateTime::from_timestamp(secs, 0) {
        Some(dt) => dt
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%dT%H:%M:%S (local time)")
            .to_string(),
        None => String::new(),
    }
}

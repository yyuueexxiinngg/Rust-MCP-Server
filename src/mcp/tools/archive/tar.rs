//! tar（裸格式）实现：create / list / extract / append。
//!
//! 安全约束（方案 §7.6）：**禁用 `Archive::unpack`**，逐条目自实现流式解包
//! （header.size() 预检 + 实读计数 + `safe_extract_path`）；符号链接与硬链接条目
//! 跳过并 warn。append 采用「原档复制（去掉尾部零块）+ 追加 tar 块」的临时文件
//! 替换方案，与 ZIP append 的原子替换语义一致。

use rmcp::model::CallToolResult;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

use super::atomic_write::AtomicWriteFile;
use super::guard::Guard;
use super::path_safety::safe_extract_path;
use super::{extract_summary, success, ArchiveListEntry, CreateOptions, ExtractOptions};

const TAR_BLOCK: u64 = 512;

pub(super) fn create(
    sources: &[String],
    archive_path: &Path,
    working_dir: &Path,
    opts: &CreateOptions,
) -> Result<CallToolResult, String> {
    let file =
        File::create(archive_path).map_err(|e| format!("Failed to create archive file: {}", e))?;
    create_stream(file, sources, working_dir, opts)?;
    Ok(success(format!(
        "Archive created successfully: {}",
        archive_path.display()
    )))
}

/// 向写入器写入一个完整 tar 流，返回底层写入器。
pub(super) fn create_stream<W: Write>(
    writer: W,
    sources: &[String],
    working_dir: &Path,
    opts: &CreateOptions,
) -> Result<W, String> {
    let mut builder = tar::Builder::new(writer);
    let mut used = 0u64;
    append_sources(&mut builder, sources, working_dir, opts, &mut used)?;
    builder
        .into_inner()
        .map_err(|e| format!("Failed to finalize archive: {}", e))
}

pub(super) fn list_entries(archive_path: &Path) -> Result<Vec<ArchiveListEntry>, String> {
    let file = File::open(archive_path).map_err(|e| format!("Failed to open archive: {}", e))?;
    list_stream(file)
}

pub(super) fn list_stream<R: Read>(reader: R) -> Result<Vec<ArchiveListEntry>, String> {
    let mut archive = tar::Archive::new(reader);
    let mut entries = Vec::new();
    let iter = archive
        .entries()
        .map_err(|e| format!("Failed to read archive: {}", e))?;
    for (i, entry) in iter.enumerate() {
        let entry = entry.map_err(|e| format!("Failed to read entry {}: {}", i, e))?;
        entries.push(ArchiveListEntry {
            name: entry_name(&entry),
            size: entry.size(),
            // tar 无逐条目压缩大小概念（流式压缩），固定为 0。
            compressed_size: 0,
            last_modified: entry
                .header()
                .mtime()
                .ok()
                .map(format_mtime)
                .unwrap_or_default(),
            // tar 家族无加密定义。
            is_encrypted: None,
        });
    }
    Ok(entries)
}

pub(super) fn extract(
    archive_path: &Path,
    dest: &Path,
    opts: &ExtractOptions,
) -> Result<CallToolResult, String> {
    let file = File::open(archive_path).map_err(|e| format!("Failed to open archive: {}", e))?;
    let (count, skipped_existing) = extract_stream(file, dest, opts)?;
    Ok(success(extract_summary(count, skipped_existing, dest)))
}

/// 逐条目流式解包（不使用 `Archive::unpack`）；返回（解出条目数, 跳过同名数）。
pub(super) fn extract_stream<R: Read>(
    reader: R,
    dest: &Path,
    opts: &ExtractOptions,
) -> Result<(usize, usize), String> {
    let guard = &opts.guard;
    std::fs::create_dir_all(dest)
        .map_err(|e| format!("Failed to create destination directory: {}", e))?;
    let dest_canonical = std::fs::canonicalize(dest)
        .map_err(|e| format!("Failed to canonicalize destination: {}", e))?;

    let mut archive = tar::Archive::new(reader);
    let iter = archive
        .entries()
        .map_err(|e| format!("Failed to read archive: {}", e))?;

    let mut total_uncompressed: u64 = 0;
    let mut count: usize = 0;
    let mut skipped_existing: usize = 0;

    for (i, entry) in iter.enumerate() {
        if i >= guard.max_entries {
            return Err(format!(
                "Archive contains too many entries ({} > max {}). Possible ZIP bomb.",
                i + 1,
                guard.max_entries
            ));
        }
        let mut entry = entry.map_err(|e| format!("Failed to read archive entry {}: {}", i, e))?;
        let entry_type = entry.header().entry_type();
        let name = entry_name(&entry);

        if entry_type.is_symlink() || entry_type.is_hard_link() {
            tracing::warn!("Skipping link entry in tar archive: {}", name);
            continue;
        }
        if !opts.matches_include(&name) {
            continue;
        }

        let entry_size = entry.size();
        if entry_size > guard.max_entry {
            return Err(format!(
                "Entry '{}' exceeds maximum uncompressed size ({} > max {}). Possible ZIP bomb.",
                name, entry_size, guard.max_entry
            ));
        }
        total_uncompressed = total_uncompressed.saturating_add(entry_size);
        if total_uncompressed > guard.max_total {
            return Err(format!(
                "Total uncompressed size exceeds maximum ({} > max {}). Possible ZIP bomb.",
                total_uncompressed, guard.max_total
            ));
        }

        let out_path = safe_extract_path(dest, &dest_canonical, &name)?;

        if matches!(entry_type, tar::EntryType::Directory) {
            std::fs::create_dir_all(&out_path).map_err(|e| {
                format!("Failed to create directory '{}': {}", out_path.display(), e)
            })?;
        } else if matches!(
            entry_type,
            tar::EntryType::Regular | tar::EntryType::Continuous
        ) {
            if !opts.overwrite && out_path.exists() {
                skipped_existing += 1;
                continue;
            }
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create parent directory: {}", e))?;
            }
            // 条目级临时文件 + 成功后原子改名：损坏/截断不截断既有文件。
            let mut out = AtomicWriteFile::create(&out_path)?;
            copy_entry_limited(&mut entry, out.file_mut(), entry_size, guard, &name)?;
            out.persist()?;
        } else {
            tracing::warn!(
                "Skipping unsupported tar entry type {:?}: {}",
                entry_type,
                name
            );
            continue;
        }
        count += 1;
    }
    Ok((count, skipped_existing))
}

pub(super) fn append(
    sources: &[String],
    archive_path: &Path,
    working_dir: &Path,
) -> Result<CallToolResult, String> {
    if !archive_path.exists() {
        return create(
            sources,
            archive_path,
            working_dir,
            &CreateOptions::default(),
        );
    }

    let parent = archive_path.parent().unwrap_or(Path::new("."));
    let temp_file = tempfile::Builder::new()
        .suffix(".tar.tmp")
        .tempfile_in(parent)
        .map_err(|e| format!("Failed to create temp file: {}", e))?;
    let temp_path = temp_file.path().to_path_buf();

    let make_reader =
        || File::open(archive_path).map_err(|e| format!("Failed to open archive: {}", e));
    let writer =
        File::create(&temp_path).map_err(|e| format!("Failed to create temp file: {}", e))?;
    append_stream(make_reader, writer, sources, working_dir)?;
    replace_archive(temp_file, &temp_path, archive_path)?;

    Ok(success(format!(
        "Archive appended successfully: {}",
        archive_path.display()
    )))
}

/// 复制既有 tar 流（截去尾部零块）+ 追加新条目，返回底层写入器。
pub(super) fn append_stream<R: Read, F: Fn() -> Result<R, String>, W: Write>(
    make_reader: F,
    writer: W,
    sources: &[String],
    working_dir: &Path,
) -> Result<W, String> {
    let copy_len = last_data_end(make_reader()?)?;
    let mut reader = make_reader()?;
    let mut writer = writer;
    std::io::copy(&mut reader.by_ref().take(copy_len), &mut writer)
        .map_err(|e| format!("Failed to copy existing archive: {}", e))?;

    let mut builder = tar::Builder::new(writer);
    let mut used = 0u64;
    append_sources(
        &mut builder,
        sources,
        working_dir,
        &CreateOptions::default(),
        &mut used,
    )?;
    builder
        .into_inner()
        .map_err(|e| format!("Failed to finalize archive: {}", e))
}

/// 原子替换归档文件（Windows 复制后随临时文件析构；Unix 直接 persist 重命名）。
pub(super) fn replace_archive(
    temp_file: tempfile::NamedTempFile,
    temp_path: &Path,
    archive_path: &Path,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        std::fs::copy(temp_path, archive_path)
            .map_err(|e| format!("Failed to copy temp file to archive: {}", e))?;
        drop(temp_file);
    }
    #[cfg(not(windows))]
    {
        temp_file
            .persist(archive_path)
            .map_err(|e| format!("Failed to replace archive with temp file: {}", e))?;
    }
    Ok(())
}

fn append_sources<W: Write>(
    builder: &mut tar::Builder<W>,
    sources: &[String],
    working_dir: &Path,
    opts: &CreateOptions,
    used: &mut u64,
) -> Result<(), String> {
    for src in sources {
        let src_path =
            crate::utils::file_utils::ensure_path_within_working_dir(Path::new(&src), working_dir)
                .map_err(|e| e.to_string())?;
        if src_path.is_dir() {
            add_dir_to_tar(builder, &src_path, &src_path, opts, used)
                .map_err(|e| format!("Failed to add directory '{}': {}", src, e))?;
        } else if src_path.is_file() {
            let name_in_tar = src_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file")
                .to_string();
            if opts.is_excluded(&name_in_tar) {
                tracing::info!("Excluded by pattern during tar creation: {}", name_in_tar);
                continue;
            }
            *used = used.saturating_add(src_path.metadata().map(|m| m.len()).unwrap_or(0));
            opts.check_budget(*used)?;
            let mut file =
                File::open(&src_path).map_err(|e| format!("Failed to open '{}': {}", src, e))?;
            builder
                .append_file(&name_in_tar, &mut file)
                .map_err(|e| format!("Failed to add file '{}': {}", src, e))?;
        }
    }
    Ok(())
}

fn add_dir_to_tar<W: Write>(
    builder: &mut tar::Builder<W>,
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

        // Skip symlinks during archive creation
        let meta = entry
            .metadata()
            .map_err(|e| format!("Failed to read metadata for '{}': {}", path.display(), e))?;
        if meta.file_type().is_symlink() {
            tracing::warn!("Skipping symlink during tar creation: {}", path.display());
            continue;
        }

        let name_in_tar = path
            .strip_prefix(base_dir)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .to_string()
            .replace('\\', "/");
        if opts.is_excluded(&name_in_tar) {
            tracing::info!("Excluded by pattern during tar creation: {}", name_in_tar);
            continue;
        }
        if meta.is_dir() {
            builder.append_dir(&name_in_tar, &path).map_err(|e| {
                format!(
                    "Failed to add directory '{}' to archive: {}",
                    name_in_tar, e
                )
            })?;
            add_dir_to_tar(builder, base_dir, &path, opts, used)?;
        } else if meta.is_file() {
            *used = used.saturating_add(meta.len());
            opts.check_budget(*used)?;
            let mut file = File::open(&path)
                .map_err(|e| format!("Failed to open file '{}': {}", path.display(), e))?;
            builder
                .append_file(&name_in_tar, &mut file)
                .map_err(|e| format!("Failed to add file '{}' to archive: {}", name_in_tar, e))?;
        }
    }
    Ok(())
}

/// 计算既有 tar 流中最后一个条目数据块的结束偏移（即下一个头部位置）。
fn last_data_end<R: Read>(reader: R) -> Result<u64, String> {
    let mut archive = tar::Archive::new(reader);
    let mut end: u64 = 0;
    let iter = archive
        .entries()
        .map_err(|e| format!("Failed to read archive: {}", e))?;
    for (i, entry) in iter.enumerate() {
        let entry = entry.map_err(|e| format!("Failed to read archive entry {}: {}", i, e))?;
        let padded = entry.size().div_ceil(TAR_BLOCK) * TAR_BLOCK;
        end = entry.raw_file_position().saturating_add(padded);
    }
    Ok(end)
}

/// 带实读计数的流式拷贝（防伪造 size 头与总量溢出）。
fn copy_entry_limited<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    entry_size: u64,
    guard: &Guard,
    name: &str,
) -> Result<u64, String> {
    let mut buf = [0u8; 8192];
    let mut written: u64 = 0;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Failed to read from archive: {}", e))?;
        if n == 0 {
            break;
        }
        written += n as u64;
        if written > guard.max_entry {
            return Err(format!(
                "Entry '{}' exceeds maximum uncompressed size ({} > max {}). Possible ZIP bomb.",
                name, written, guard.max_entry
            ));
        }
        if written > entry_size {
            return Err(format!(
                "Entry '{}' exceeds its declared size ({} > {}). Possible ZIP bomb.",
                name, written, entry_size
            ));
        }
        writer
            .write_all(&buf[..n])
            .map_err(|e| format!("Failed to write file: {}", e))?;
    }
    // 定化：tar 头部声明 size 但数据被截断时，底层 reader 会返回干净 EOF（无错误），
    // 直写最终路径会静默产出短文件并覆盖既有文件 → 显式核对声明大小。
    if written != entry_size {
        return Err(format!(
            "Failed to read from archive: entry '{}' decoded {} bytes but the header declares {}",
            name, written, entry_size
        ));
    }
    Ok(written)
}

fn entry_name<R: Read>(entry: &tar::Entry<'_, R>) -> String {
    String::from_utf8_lossy(&entry.path_bytes()).to_string()
}

fn format_mtime(secs: u64) -> String {
    let secs = secs.min(i64::MAX as u64) as i64;
    match chrono::DateTime::from_timestamp(secs, 0) {
        Some(dt) => dt
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%dT%H:%M:%S (local time)")
            .to_string(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn tar_header(name: &str, size: u64, entry_type: tar::EntryType) -> tar::Header {
        let mut header = tar::Header::new_gnu();
        header.set_path(name).unwrap();
        header.set_size(size);
        header.set_mode(0o644);
        header.set_entry_type(entry_type);
        header.set_mtime(0);
        header.set_cksum();
        header
    }

    /// 手工构造 512 字节 tar 头（`Header::set_path` 会拒绝 `..`/绝对路径，
    /// 恶意条目只能按字节伪造；checksum 按 GNU tar 规则计算）。
    fn raw_tar_header(name: &str, size: u64, type_flag: u8, link: Option<&str>) -> [u8; 512] {
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[100..108].copy_from_slice(b"0000644\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        header[124..136].copy_from_slice(format!("{:011o}\0", size).as_bytes());
        header[136..148].copy_from_slice(b"00000000000\0");
        header[156] = type_flag;
        if let Some(link) = link {
            header[157..157 + link.len()].copy_from_slice(link.as_bytes());
        }
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        for byte in &mut header[148..156] {
            *byte = b' ';
        }
        let checksum: u32 = header.iter().map(|&b| b as u32).sum();
        header[148..156].copy_from_slice(format!("{:06o}\0 ", checksum).as_bytes());
        header
    }

    fn header_bytes(header: &tar::Header) -> Vec<u8> {
        header.as_bytes().to_vec()
    }

    #[test]
    fn test_tar_forged_huge_size_rejected() {
        let header = tar_header("bomb.txt", 200_000_000, tar::EntryType::Regular);
        let mut bytes = header_bytes(&header);
        bytes.extend_from_slice(b"tiny payload");
        let dir = tempfile::tempdir().unwrap();
        let err =
            extract_stream(Cursor::new(bytes), dir.path(), &ExtractOptions::default()).unwrap_err();
        assert!(
            err.contains("exceeds maximum uncompressed size"),
            "unexpected error: {}",
            err
        );
    }

    /// 写入一个条目（头部 + 数据 + 512 对齐填充）。
    fn push_entry(bytes: &mut Vec<u8>, name: &str, data: &[u8]) {
        let header = raw_tar_header(name, data.len() as u64, b'0', None);
        bytes.extend_from_slice(&header);
        bytes.extend_from_slice(data);
        let padding = (512 - (data.len() % 512)) % 512;
        bytes.extend_from_slice(&vec![0u8; padding]);
    }

    #[test]
    fn test_tar_total_size_rejected() {
        let mut bytes = Vec::new();
        for i in 0..3 {
            push_entry(&mut bytes, &format!("part{}.bin", i), &[b'x'; 400]);
        }
        let opts = ExtractOptions {
            guard: Guard {
                max_total: 1000,
                ..Guard::default()
            },
            ..ExtractOptions::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let err = extract_stream(Cursor::new(bytes), dir.path(), &opts).unwrap_err();
        assert!(
            err.contains("Total uncompressed size exceeds maximum"),
            "unexpected error: {}",
            err
        );
    }

    #[test]
    fn test_tar_parent_component_rejected() {
        let mut bytes = raw_tar_header("../evil.txt", 0, b'0', None).to_vec();
        bytes.extend_from_slice(&[0u8; 1024]);
        let dir = tempfile::tempdir().unwrap();
        let err =
            extract_stream(Cursor::new(bytes), dir.path(), &ExtractOptions::default()).unwrap_err();
        assert!(err.contains("parent directory references"), "{}", err);
    }

    #[test]
    fn test_tar_drive_letter_rejected() {
        let mut bytes = raw_tar_header("C:/evil.txt", 0, b'0', None).to_vec();
        bytes.extend_from_slice(&[0u8; 1024]);
        let dir = tempfile::tempdir().unwrap();
        let err =
            extract_stream(Cursor::new(bytes), dir.path(), &ExtractOptions::default()).unwrap_err();
        assert!(err.contains("drive letter"), "{}", err);
    }

    #[test]
    fn test_tar_symlink_and_hardlink_skipped() {
        let mut bytes = Vec::new();
        let mut symlink = tar_header("link", 0, tar::EntryType::Symlink);
        symlink.set_link_name("../outside").unwrap();
        symlink.set_cksum();
        bytes.extend_from_slice(&header_bytes(&symlink));
        let mut hardlink = tar_header("hard", 0, tar::EntryType::Link);
        hardlink.set_link_name("link").unwrap();
        hardlink.set_cksum();
        bytes.extend_from_slice(&header_bytes(&hardlink));
        bytes.extend_from_slice(&[0u8; 1024]);

        let dir = tempfile::tempdir().unwrap();
        let (count, skipped) =
            extract_stream(Cursor::new(bytes), dir.path(), &ExtractOptions::default()).unwrap();
        assert_eq!((count, skipped), (0, 0));
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
    }

    #[test]
    fn test_tar_double_leading_slash_normalized_inside_dest() {
        // P2-5：`//evil.txt` 与 zip 侧归一化对齐 → 解到 dest/evil.txt（仍在 dest 内）
        let mut bytes = raw_tar_header("//evil.txt", 5, b'0', None).to_vec();
        bytes.extend_from_slice(b"hello");
        bytes.extend_from_slice(&vec![0u8; 512 - 5]);
        bytes.extend_from_slice(&[0u8; 1024]);
        let dir = tempfile::tempdir().unwrap();
        let (count, skipped) =
            extract_stream(Cursor::new(bytes), dir.path(), &ExtractOptions::default()).unwrap();
        assert_eq!((count, skipped), (1, 0));
        assert_eq!(
            std::fs::read(dir.path().join("evil.txt")).unwrap(),
            b"hello"
        );
    }

    #[test]
    fn test_tar_append_preserves_existing_and_adds_new() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path();
        let archive = work.join("append.tar");
        std::fs::write(work.join("one.txt"), b"first").unwrap();
        std::fs::write(work.join("two.txt"), b"second").unwrap();

        create(
            &[work.join("one.txt").to_string_lossy().to_string()],
            &archive,
            work,
            &CreateOptions::default(),
        )
        .unwrap();
        append(
            &[work.join("two.txt").to_string_lossy().to_string()],
            &archive,
            work,
        )
        .unwrap();

        let entries = list_stream(File::open(&archive).unwrap()).unwrap();
        let names: Vec<String> = entries.iter().map(|e| e.name.clone()).collect();
        assert_eq!(names, vec!["one.txt".to_string(), "two.txt".to_string()]);

        let out = work.join("out");
        let (count, skipped) = extract_stream(
            File::open(&archive).unwrap(),
            &out,
            &ExtractOptions::default(),
        )
        .unwrap();
        assert_eq!((count, skipped), (2, 0));
        assert_eq!(std::fs::read(out.join("one.txt")).unwrap(), b"first");
        assert_eq!(std::fs::read(out.join("two.txt")).unwrap(), b"second");
    }
}

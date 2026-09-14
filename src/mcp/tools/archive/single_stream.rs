//! 单文件压缩流实现（gz / xz / bz2 / zst）：create / extract / list。
//!
//! 单流格式没有「条目/目录」概念：list 返回一条 `StreamMeta`（大小需解码计数，
//! 受 `Guard` 上限约束）；append 不适用（调用方给出明确报错）。

use rmcp::model::CallToolResult;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

use super::atomic_write::AtomicWriteFile;
use super::detect::ArchiveFormat;
use super::guard::Guard;
use super::path_safety::safe_extract_path;
use super::{codec, success, CreateOptions, ExtractOptions, StreamMeta};

pub(super) fn create(
    format: ArchiveFormat,
    sources: &[String],
    archive_path: &Path,
    working_dir: &Path,
    level: u32,
    opts: &CreateOptions,
) -> Result<CallToolResult, String> {
    if sources.len() != 1 {
        return Err(format!(
            "Single-file format '{}' requires exactly one source file",
            format.as_str()
        ));
    }
    let src = &sources[0];
    let src_path =
        crate::utils::file_utils::ensure_path_within_working_dir(Path::new(src), working_dir)
            .map_err(|e| e.to_string())?;
    if !src_path.is_file() {
        return Err(format!(
            "Source '{}' is not a file; single-file formats accept exactly one file",
            src
        ));
    }
    let src_name = src_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_string();
    if opts.is_excluded(&src_name) {
        return Err(format!(
            "Source '{}' is excluded by the exclude patterns",
            src
        ));
    }
    opts.check_budget(src_path.metadata().map(|m| m.len()).unwrap_or(0))?;

    let file =
        File::create(archive_path).map_err(|e| format!("Failed to create archive file: {}", e))?;
    let mut encoder = codec::make_encoder(format, file, level)?;
    let mut input =
        File::open(&src_path).map_err(|e| format!("Failed to open '{}': {}", src, e))?;
    std::io::copy(&mut input, &mut encoder)
        .map_err(|e| format!("Failed to compress '{}': {}", src, e))?;
    encoder.finish()?;

    Ok(success(format!(
        "Archive created successfully: {}",
        archive_path.display()
    )))
}

pub(super) fn list(
    format: ArchiveFormat,
    archive_path: &Path,
    guard: &Guard,
) -> Result<CallToolResult, String> {
    let meta =
        std::fs::metadata(archive_path).map_err(|e| format!("Failed to open archive: {}", e))?;
    let size = count_decoded(format, archive_path, guard)?;
    let entry = StreamMeta {
        // ARCNET-05: the single entry is named after the extracted output (the
        // archive file name with its compression suffix stripped), so `list`
        // and `extract` agree on the entry name.
        name: output_name(archive_path),
        size,
        compressed_size: Some(meta.len()),
        last_modified: format_time(meta.modified().ok()),
    };
    let json = serde_json::to_string_pretty(&vec![entry])
        .map_err(|e| format!("Failed to serialize entries: {}", e))?;
    Ok(success(json))
}

pub(super) fn extract(
    format: ArchiveFormat,
    archive_path: &Path,
    dest: &Path,
    opts: &ExtractOptions,
) -> Result<CallToolResult, String> {
    let guard = &opts.guard;
    std::fs::create_dir_all(dest)
        .map_err(|e| format!("Failed to create destination directory: {}", e))?;
    let dest_canonical = std::fs::canonicalize(dest)
        .map_err(|e| format!("Failed to canonicalize destination: {}", e))?;
    let archive_canonical = std::fs::canonicalize(archive_path)
        .map_err(|e| format!("Failed to open archive: {}", e))?;

    let mut out_name = output_name(archive_path);
    if !opts.matches_include(&out_name) {
        return Ok(success(format!(
            "Extracted 0 entries to {} (entry '{}' filtered out by include)",
            dest.display(),
            out_name
        )));
    }
    let mut out_path = safe_extract_path(dest, &dest_canonical, &out_name)?;
    // 防止解压输出与归档文件本身重合（截断输入）
    if out_path.exists() {
        if let Ok(real) = std::fs::canonicalize(&out_path) {
            if real == archive_canonical {
                out_name = format!("{}.out", out_name);
                out_path = safe_extract_path(dest, &dest_canonical, &out_name)?;
            }
        }
    }
    if !opts.overwrite && out_path.exists() {
        return Ok(success(format!(
            "Extracted 0 entries to {} (1 existing file skipped, overwrite=false)",
            dest.display()
        )));
    }

    let file = File::open(archive_path).map_err(|e| format!("Failed to open archive: {}", e))?;
    let mut decoder = codec::make_decoder(format, file)?;
    // 条目级临时文件 + 成功后原子改名：损坏/截断不截断既有文件。
    let mut out = AtomicWriteFile::create(&out_path)?;
    let written = copy_limited(&mut decoder, out.file_mut(), guard, &out_name)?;
    out.persist()?;

    Ok(success(format!(
        "Extracted 1 entry to {} ({} bytes)",
        dest.display(),
        written
    )))
}

/// 解压输出文件名：去掉已知压缩后缀；无后缀时用归档文件名（重合时再加 `.out`）。
fn output_name(archive_path: &Path) -> String {
    let file_name = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("extracted");
    let lower = file_name.to_ascii_lowercase();
    for suffix in [".gz", ".xz", ".bz2", ".zst"] {
        if lower.ends_with(suffix) && file_name.len() > suffix.len() {
            return file_name[..file_name.len() - suffix.len()].to_string();
        }
    }
    file_name.to_string()
}

fn count_decoded(format: ArchiveFormat, archive_path: &Path, guard: &Guard) -> Result<u64, String> {
    let file = File::open(archive_path).map_err(|e| format!("Failed to open archive: {}", e))?;
    let mut decoder = codec::make_decoder(format, file)?;
    let mut buf = [0u8; 8192];
    let mut total: u64 = 0;
    loop {
        let n = decoder
            .read(&mut buf)
            .map_err(|e| format!("Failed to read archive: {}", e))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > guard.max_total {
            return Err(format!(
                "Total uncompressed size exceeds maximum ({} > max {}). Possible ZIP bomb.",
                total, guard.max_total
            ));
        }
    }
    Ok(total)
}

fn copy_limited<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    guard: &Guard,
    name: &str,
) -> Result<u64, String> {
    let mut buf = [0u8; 8192];
    let mut written: u64 = 0;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Failed to read archive: {}", e))?;
        if n == 0 {
            break;
        }
        written = written.saturating_add(n as u64);
        if written > guard.max_entry {
            return Err(format!(
                "Entry '{}' exceeds maximum uncompressed size ({} > max {}). Possible ZIP bomb.",
                name, written, guard.max_entry
            ));
        }
        if written > guard.max_total {
            return Err(format!(
                "Total uncompressed size exceeds maximum ({} > max {}). Possible ZIP bomb.",
                written, guard.max_total
            ));
        }
        writer
            .write_all(&buf[..n])
            .map_err(|e| format!("Failed to write file: {}", e))?;
    }
    Ok(written)
}

fn format_time(time: Option<std::time::SystemTime>) -> String {
    match time {
        Some(time) => {
            let dt: chrono::DateTime<chrono::Local> = time.into();
            dt.format("%Y-%m-%dT%H:%M:%S (local time)").to_string()
        }
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_output_name_strips_known_suffix() {
        assert_eq!(output_name(Path::new("data.txt.gz")), "data.txt");
        assert_eq!(output_name(Path::new("data.tar.xz")), "data.tar");
        assert_eq!(output_name(Path::new("blob.bz2")), "blob");
        assert_eq!(output_name(Path::new("blob.zst")), "blob");
        assert_eq!(output_name(Path::new("plain")), "plain");
    }

    /// ARCNET-05: `list` must report the same entry name that `extract` writes
    /// to disk (the archive name with the compression suffix stripped).
    #[tokio::test]
    async fn arcnet05_list_name_matches_extract_output_name() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path();
        let archive = work.join("payload.txt.gz");
        std::fs::write(work.join("payload.txt"), b"stream payload").unwrap();
        create(
            ArchiveFormat::Gz,
            &[work.join("payload.txt").to_string_lossy().to_string()],
            &archive,
            work,
            6,
            &CreateOptions::default(),
        )
        .unwrap();

        let listed = list(ArchiveFormat::Gz, &archive, &Guard::default()).unwrap();
        let text = listed.content[0].as_text().unwrap().text.clone();
        let parsed: Vec<serde_json::Value> = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed[0]["name"], "payload.txt");

        let dest = work.join("out");
        extract(
            ArchiveFormat::Gz,
            &archive,
            &dest,
            &ExtractOptions::default(),
        )
        .unwrap();
        assert!(dest.join("payload.txt").exists());
        assert!(!dest.join("payload.txt.gz").exists());
    }

    #[test]
    fn test_single_stream_extract_avoids_overwriting_archive() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path();
        // 归档文件名无压缩后缀，且 destination 就是归档所在目录 → 输出名冲突
        let archive = work.join("plain");
        std::fs::write(work.join("src.bin"), b"payload").unwrap();
        create(
            ArchiveFormat::Gz,
            &[work.join("src.bin").to_string_lossy().to_string()],
            &archive,
            work,
            6,
            &CreateOptions::default(),
        )
        .unwrap();

        extract(
            ArchiveFormat::Gz,
            &archive,
            work,
            &ExtractOptions::default(),
        )
        .unwrap();
        assert!(work.join("plain.out").exists());
        assert_eq!(std::fs::read(work.join("plain.out")).unwrap(), b"payload");
        // 归档本身仍可再次解压
        extract(
            ArchiveFormat::Gz,
            &archive,
            work,
            &ExtractOptions::default(),
        )
        .unwrap();
    }
}

//! tar 家族压缩格式实现（tar.gz / tgz / tar.zst / tar.xz / tar.bz2）：
//! 用 `codec` 的编码器/解码器包裹 tar 流，复用 `tar.rs` 的逐条目安全逻辑。

use rmcp::model::CallToolResult;
use std::fs::File;
use std::path::Path;

use super::detect::ArchiveFormat;
use super::{codec, success, tar, ArchiveListEntry, CreateOptions, ExtractOptions};

pub(super) fn create(
    format: ArchiveFormat,
    sources: &[String],
    archive_path: &Path,
    working_dir: &Path,
    level: u32,
    opts: &CreateOptions,
) -> Result<CallToolResult, String> {
    let file =
        File::create(archive_path).map_err(|e| format!("Failed to create archive file: {}", e))?;
    let encoder = codec::make_encoder(format, file, level)?;
    let encoder = tar::create_stream(encoder, sources, working_dir, opts)?;
    encoder.finish()?;
    Ok(success(format!(
        "Archive created successfully: {}",
        archive_path.display()
    )))
}

pub(super) fn list_entries(
    format: ArchiveFormat,
    archive_path: &Path,
) -> Result<Vec<ArchiveListEntry>, String> {
    let file = File::open(archive_path).map_err(|e| format!("Failed to open archive: {}", e))?;
    let decoder = codec::make_decoder(format, file)?;
    tar::list_stream(decoder)
}

pub(super) fn extract(
    format: ArchiveFormat,
    archive_path: &Path,
    dest: &Path,
    opts: &ExtractOptions,
) -> Result<CallToolResult, String> {
    let file = File::open(archive_path).map_err(|e| format!("Failed to open archive: {}", e))?;
    let decoder = codec::make_decoder(format, file)?;
    let (count, skipped_existing) = tar::extract_stream(decoder, dest, opts)?;
    Ok(success(super::extract_summary(
        count,
        skipped_existing,
        dest,
    )))
}

pub(super) fn append(
    format: ArchiveFormat,
    sources: &[String],
    archive_path: &Path,
    working_dir: &Path,
    level: u32,
) -> Result<CallToolResult, String> {
    if !archive_path.exists() {
        return create(
            format,
            sources,
            archive_path,
            working_dir,
            level,
            &CreateOptions::default(),
        );
    }

    let parent = archive_path.parent().unwrap_or(Path::new("."));
    let temp_file = tempfile::Builder::new()
        .suffix(".tar.tmp")
        .tempfile_in(parent)
        .map_err(|e| format!("Failed to create temp file: {}", e))?;
    let temp_path = temp_file.path().to_path_buf();

    let make_reader = || -> Result<codec::Decoder<File>, String> {
        let file =
            File::open(archive_path).map_err(|e| format!("Failed to open archive: {}", e))?;
        codec::make_decoder(format, file)
    };
    let writer =
        File::create(&temp_path).map_err(|e| format!("Failed to create temp file: {}", e))?;
    let encoder = codec::make_encoder(format, writer, level)?;
    let encoder = tar::append_stream(make_reader, encoder, sources, working_dir)?;
    encoder.finish()?;
    tar::replace_archive(temp_file, &temp_path, archive_path)?;

    Ok(success(format!(
        "Archive appended successfully: {}",
        archive_path.display()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn test_tar_gz_append_keeps_existing_and_adds_new() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path();
        let archive = work.join("append.tar.gz");
        fs::write(work.join("one.txt"), b"first").unwrap();
        fs::write(work.join("two.txt"), b"second").unwrap();

        create(
            ArchiveFormat::TarGz,
            &[work.join("one.txt").to_string_lossy().to_string()],
            &archive,
            work,
            6,
            &CreateOptions::default(),
        )
        .unwrap();
        append(
            ArchiveFormat::TarGz,
            &[work.join("two.txt").to_string_lossy().to_string()],
            &archive,
            work,
            6,
        )
        .unwrap();

        let decoder =
            codec::make_decoder(ArchiveFormat::TarGz, File::open(&archive).unwrap()).unwrap();
        let entries = tar::list_stream(decoder).unwrap();
        let names: Vec<String> = entries.iter().map(|e| e.name.clone()).collect();
        assert_eq!(names, vec!["one.txt".to_string(), "two.txt".to_string()]);

        let out = work.join("out");
        let decoder =
            codec::make_decoder(ArchiveFormat::TarGz, File::open(&archive).unwrap()).unwrap();
        let (count, skipped) =
            tar::extract_stream(decoder, &out, &ExtractOptions::default()).unwrap();
        assert_eq!((count, skipped), (2, 0));
        assert_eq!(fs::read(out.join("one.txt")).unwrap(), b"first");
        assert_eq!(fs::read(out.join("two.txt")).unwrap(), b"second");
    }
}

//! 归档格式判定：magic 字节优先，其次扩展名，最后 ustar 头检查。
//!
//! 判定规则（方案 §4.2）：
//! 1. magic：zip / gzip / xz / bzip2 / zstd / 7z；压缩流再用解压后前 512 字节的
//!    `ustar` 头区分「tar 家族」与「单文件压缩流」；
//! 2. 无 magic → 扩展名（`.tar` / `.tgz` / `.tar.gz` / …）；
//! 3. 两者皆无 → offset 257 处的 `ustar` 头检查 → tar；仍无 → 报错。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use super::codec;

/// 支持矩阵中的具体格式（`SevenZ` 为 P2 预留，当前仅用于给出明确报错）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ArchiveFormat {
    Zip,
    Tar,
    TarGz,
    TarZst,
    TarXz,
    TarBz2,
    Gz,
    Xz,
    Bz2,
    Zst,
    SevenZ,
}

impl ArchiveFormat {
    /// 规范名称（用于错误信息与工具描述）。
    pub(super) fn as_str(self) -> &'static str {
        match self {
            ArchiveFormat::Zip => "zip",
            ArchiveFormat::Tar => "tar",
            ArchiveFormat::TarGz => "tar.gz",
            ArchiveFormat::TarZst => "tar.zst",
            ArchiveFormat::TarXz => "tar.xz",
            ArchiveFormat::TarBz2 => "tar.bz2",
            ArchiveFormat::Gz => "gz",
            ArchiveFormat::Xz => "xz",
            ArchiveFormat::Bz2 => "bz2",
            ArchiveFormat::Zst => "zst",
            ArchiveFormat::SevenZ => "7z",
        }
    }

    /// 是否为 tar 家族（tar / tar.gz / tar.zst / tar.xz / tar.bz2）。
    pub(super) fn is_tar_family(self) -> bool {
        matches!(
            self,
            ArchiveFormat::Tar
                | ArchiveFormat::TarGz
                | ArchiveFormat::TarZst
                | ArchiveFormat::TarXz
                | ArchiveFormat::TarBz2
        )
    }

    /// 是否为单文件压缩流（gz / xz / bz2 / zst）。
    pub(super) fn is_single_stream(self) -> bool {
        matches!(
            self,
            ArchiveFormat::Gz | ArchiveFormat::Xz | ArchiveFormat::Bz2 | ArchiveFormat::Zst
        )
    }
}

/// 当前批次支持的格式清单（错误信息用）。
pub(super) const SUPPORTED_FORMATS: &str =
    "zip, 7z, tar, tar.gz, tgz, tar.zst, tar.xz, tar.bz2, gz, xz, bz2, zst";

/// 统一「格式不支持」错误文案（方案 §4.3）。
pub(super) fn unsupported_format_message(name: &str) -> String {
    format!(
        "Format '{}' is not supported yet. Supported: {}",
        name, SUPPORTED_FORMATS
    )
}

/// 解析格式名（大小写不敏感，接受常见别名）。
pub(super) fn parse_format_name(name: &str) -> Option<ArchiveFormat> {
    match name.trim().to_ascii_lowercase().as_str() {
        "zip" => Some(ArchiveFormat::Zip),
        "tar" => Some(ArchiveFormat::Tar),
        "tar.gz" | "tgz" => Some(ArchiveFormat::TarGz),
        "tar.zst" | "tzst" => Some(ArchiveFormat::TarZst),
        "tar.xz" | "txz" => Some(ArchiveFormat::TarXz),
        "tar.bz2" | "tbz2" | "tbz" => Some(ArchiveFormat::TarBz2),
        "gz" | "gzip" => Some(ArchiveFormat::Gz),
        "xz" => Some(ArchiveFormat::Xz),
        "bz2" | "bzip2" => Some(ArchiveFormat::Bz2),
        "zst" | "zstd" => Some(ArchiveFormat::Zst),
        "7z" | "sevenz" => Some(ArchiveFormat::SevenZ),
        _ => None,
    }
}

/// create 的格式解析：未提供 `format` 时保持历史行为（ZIP）；显式 `auto` 不支持。
pub(super) fn parse_create_format(explicit: Option<&str>) -> Result<ArchiveFormat, String> {
    match explicit {
        None => Ok(ArchiveFormat::Zip),
        Some(name) if name.trim().eq_ignore_ascii_case("auto") => Err(format!(
            "Format 'auto' is not supported for create; specify an explicit format ({})",
            SUPPORTED_FORMATS
        )),
        Some(name) => parse_format_name(name).ok_or_else(|| unsupported_format_message(name)),
    }
}

/// extract/list/append 的格式判定（`explicit` 为 `None` 或 `auto` 时自动探测）。
pub(super) fn detect(path: &Path, explicit: Option<&str>) -> Result<ArchiveFormat, String> {
    if let Some(name) = explicit {
        if !name.trim().eq_ignore_ascii_case("auto") {
            return parse_format_name(name).ok_or_else(|| unsupported_format_message(name));
        }
    }

    let mut file = File::open(path).map_err(|e| format!("Failed to open archive: {}", e))?;
    let mut magic = [0u8; 8];
    let read =
        read_up_to(&mut file, &mut magic).map_err(|e| format!("Failed to read archive: {}", e))?;
    let magic = &magic[..read];

    if magic.starts_with(b"PK") {
        return Ok(ArchiveFormat::Zip);
    }
    if magic.starts_with(&[0x1F, 0x8B]) {
        return Ok(peek_tar_or_single(
            path,
            ArchiveFormat::TarGz,
            ArchiveFormat::Gz,
        ));
    }
    if magic.starts_with(&[0xFD, b'7', b'z', b'X', b'Z', 0x00]) {
        return Ok(peek_tar_or_single(
            path,
            ArchiveFormat::TarXz,
            ArchiveFormat::Xz,
        ));
    }
    if magic.starts_with(b"BZh") {
        return Ok(peek_tar_or_single(
            path,
            ArchiveFormat::TarBz2,
            ArchiveFormat::Bz2,
        ));
    }
    if magic.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) {
        return Ok(peek_tar_or_single(
            path,
            ArchiveFormat::TarZst,
            ArchiveFormat::Zst,
        ));
    }
    if magic.starts_with(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]) {
        return Ok(ArchiveFormat::SevenZ);
    }
    if let Some(format) = format_from_extension(path) {
        return Ok(format);
    }
    if is_ustar(path)? {
        return Ok(ArchiveFormat::Tar);
    }
    Err(format!(
        "Unable to detect archive format for '{}'. Specify the 'format' parameter. Supported: {}",
        path.display(),
        SUPPORTED_FORMATS
    ))
}

/// 扩展名回退判定（复合后缀优先于单后缀）。
fn format_from_extension(path: &Path) -> Option<ArchiveFormat> {
    let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        Some(ArchiveFormat::TarGz)
    } else if name.ends_with(".tar.zst") {
        Some(ArchiveFormat::TarZst)
    } else if name.ends_with(".tar.xz") {
        Some(ArchiveFormat::TarXz)
    } else if name.ends_with(".tar.bz2") {
        Some(ArchiveFormat::TarBz2)
    } else if name.ends_with(".tar") {
        Some(ArchiveFormat::Tar)
    } else if name.ends_with(".zip") {
        Some(ArchiveFormat::Zip)
    } else if name.ends_with(".gz") {
        Some(ArchiveFormat::Gz)
    } else if name.ends_with(".xz") {
        Some(ArchiveFormat::Xz)
    } else if name.ends_with(".bz2") {
        Some(ArchiveFormat::Bz2)
    } else if name.ends_with(".zst") {
        Some(ArchiveFormat::Zst)
    } else if name.ends_with(".7z") {
        Some(ArchiveFormat::SevenZ)
    } else {
        None
    }
}

/// 解压前 512 字节，检查 offset 257 处是否为 `ustar` 魔数。
///
/// 解压失败（截断/损坏）按「非 tar」处理，交由后续单流解码报出真实错误。
fn peek_tar_or_single(
    path: &Path,
    tar_format: ArchiveFormat,
    single_format: ArchiveFormat,
) -> ArchiveFormat {
    let mut probe = [0u8; 512];
    let read = File::open(path)
        .ok()
        .and_then(|file| codec::make_decoder(tar_format, file).ok())
        .and_then(|mut decoder| read_up_to(&mut decoder, &mut probe).ok())
        .unwrap_or(0);
    if read >= 262 && &probe[257..262] == b"ustar" {
        tar_format
    } else {
        single_format
    }
}

fn is_ustar(path: &Path) -> Result<bool, String> {
    let mut file = File::open(path).map_err(|e| format!("Failed to open archive: {}", e))?;
    file.seek(SeekFrom::Start(257))
        .map_err(|e| format!("Failed to read archive: {}", e))?;
    let mut buf = [0u8; 5];
    match file.read_exact(&mut buf) {
        Ok(()) => Ok(&buf == b"ustar"),
        Err(_) => Ok(false),
    }
}

fn read_up_to<R: Read>(reader: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_temp(dir: &Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// 512 字节最小 tar 头（ustar 魔数位于 offset 257）。
    fn ustar_header(name: &str) -> [u8; 512] {
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[100..108].copy_from_slice(b"0000644\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        header[124..136].copy_from_slice(b"00000000000\0");
        header[136..148].copy_from_slice(b"00000000000\0");
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        header
    }

    #[test]
    fn test_parse_format_name() {
        assert_eq!(parse_format_name("ZIP"), Some(ArchiveFormat::Zip));
        assert_eq!(parse_format_name("tar.gz"), Some(ArchiveFormat::TarGz));
        assert_eq!(parse_format_name("tgz"), Some(ArchiveFormat::TarGz));
        assert_eq!(parse_format_name("tar.zst"), Some(ArchiveFormat::TarZst));
        assert_eq!(parse_format_name("tar.xz"), Some(ArchiveFormat::TarXz));
        assert_eq!(parse_format_name("tar.bz2"), Some(ArchiveFormat::TarBz2));
        assert_eq!(parse_format_name("gzip"), Some(ArchiveFormat::Gz));
        assert_eq!(parse_format_name("zstd"), Some(ArchiveFormat::Zst));
        assert_eq!(parse_format_name("7z"), Some(ArchiveFormat::SevenZ));
        assert_eq!(parse_format_name("rar"), None);
    }

    #[test]
    fn test_parse_create_format_defaults_to_zip() {
        assert_eq!(parse_create_format(None).unwrap(), ArchiveFormat::Zip);
        assert_eq!(
            parse_create_format(Some("tar")).unwrap(),
            ArchiveFormat::Tar
        );
        assert!(parse_create_format(Some("auto")).is_err());
        assert!(parse_create_format(Some("rar")).is_err());
    }

    #[test]
    fn test_detect_zip_magic() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_temp(dir.path(), "a.bin", b"PK\x03\x04rest");
        assert_eq!(detect(&path, None).unwrap(), ArchiveFormat::Zip);
    }

    #[test]
    fn test_detect_sevenz_magic() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_temp(dir.path(), "a.bin", &[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]);
        assert_eq!(detect(&path, None).unwrap(), ArchiveFormat::SevenZ);
    }

    #[test]
    fn test_detect_gzip_single_stream() {
        let dir = tempfile::tempdir().unwrap();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(b"just some text, not a tar").unwrap();
        let bytes = encoder.finish().unwrap();
        let path = write_temp(dir.path(), "a.bin", &bytes);
        assert_eq!(detect(&path, None).unwrap(), ArchiveFormat::Gz);
    }

    #[test]
    fn test_detect_gzip_tar() {
        let dir = tempfile::tempdir().unwrap();
        let mut raw = Vec::new();
        raw.extend_from_slice(&ustar_header("hello.txt"));
        raw.extend_from_slice(&[0u8; 512]);
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&raw).unwrap();
        let bytes = encoder.finish().unwrap();
        let path = write_temp(dir.path(), "a.bin", &bytes);
        assert_eq!(detect(&path, None).unwrap(), ArchiveFormat::TarGz);
    }

    #[test]
    fn test_detect_ustar_at_offset() {
        let dir = tempfile::tempdir().unwrap();
        let mut raw = Vec::new();
        raw.extend_from_slice(&ustar_header("hello.txt"));
        raw.extend_from_slice(&[0u8; 1024]);
        let path = write_temp(dir.path(), "a.bin", &raw);
        assert_eq!(detect(&path, None).unwrap(), ArchiveFormat::Tar);
    }

    #[test]
    fn test_detect_by_extension_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_temp(dir.path(), "plain.tar", b"not-really-a-tar");
        assert_eq!(detect(&path, None).unwrap(), ArchiveFormat::Tar);
        let path = write_temp(dir.path(), "backup.tar.zst", b"junk");
        assert_eq!(detect(&path, None).unwrap(), ArchiveFormat::TarZst);
    }

    #[test]
    fn test_detect_explicit_overrides_magic() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_temp(dir.path(), "a.zip", b"PK\x03\x04rest");
        assert_eq!(detect(&path, Some("tar")).unwrap(), ArchiveFormat::Tar);
        assert!(detect(&path, Some("rar")).is_err());
    }

    #[test]
    fn test_detect_unknown_format_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_temp(dir.path(), "a.bin", b"random bytes that match nothing");
        let err = detect(&path, None).unwrap_err();
        assert!(err.contains("Unable to detect archive format"), "{}", err);
    }
}

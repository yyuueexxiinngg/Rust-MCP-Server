//! 压缩流编解码器统一封装：gz / zst / xz / bz2。
//!
//! 方案文件清单未列本模块，属实施微调（`tar_compressed.rs` 与 `single_stream.rs`
//! 共用同一组编解码器，`detect.rs` 也需要用解码器做 ustar 探测），避免三处重复。

use std::io::{self, BufReader, Read, Write};

use super::detect::ArchiveFormat;

/// 压缩级别归一化（对外统一 1-9）。
pub(super) fn normalized_level(level: u32) -> u32 {
    level.clamp(1, 9)
}

/// zstd 级别换算：沿用 1-9（zstd 合法范围 1-22）。
fn zstd_level(level: u32) -> i32 {
    normalized_level(level) as i32
}

/// 读取端解码器（多成员流也一并解出）。
pub(super) enum Decoder<R: Read> {
    Gz(Box<flate2::read::MultiGzDecoder<R>>),
    Zst(zstd::stream::read::Decoder<'static, BufReader<R>>),
    Xz(Box<lzma_rust2::XzReader<R>>),
    Bz(bzip2::read::MultiBzDecoder<R>),
}

impl<R: Read> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Decoder::Gz(d) => d.read(buf),
            Decoder::Zst(d) => d.read(buf),
            Decoder::Xz(d) => d.read(buf),
            Decoder::Bz(d) => d.read(buf),
        }
    }
}

/// 写入端编码器。
pub(super) enum Encoder<W: Write> {
    Gz(flate2::write::GzEncoder<W>),
    Zst(zstd::stream::write::Encoder<'static, W>),
    Xz(Box<lzma_rust2::XzWriter<W>>),
    Bz(bzip2::write::BzEncoder<W>),
}

impl<W: Write> Write for Encoder<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Encoder::Gz(e) => e.write(buf),
            Encoder::Zst(e) => e.write(buf),
            Encoder::Xz(e) => e.write(buf),
            Encoder::Bz(e) => e.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Encoder::Gz(e) => e.flush(),
            Encoder::Zst(e) => e.flush(),
            Encoder::Xz(e) => e.flush(),
            Encoder::Bz(e) => e.flush(),
        }
    }
}

impl<W: Write> Encoder<W> {
    /// 结束压缩流并返回底层写入器（必须调用，否则尾部数据不完整）。
    pub(super) fn finish(self) -> Result<W, String> {
        match self {
            Encoder::Gz(e) => e
                .finish()
                .map_err(|e| format!("Failed to finalize archive: {}", e)),
            Encoder::Zst(e) => e
                .finish()
                .map_err(|e| format!("Failed to finalize archive: {}", e)),
            Encoder::Xz(e) => (*e)
                .finish()
                .map_err(|e| format!("Failed to finalize archive: {}", e)),
            Encoder::Bz(e) => e
                .finish()
                .map_err(|e| format!("Failed to finalize archive: {}", e)),
        }
    }
}

/// 按格式构造解码器（tar 家族与单流格式共用同一编解码器）。
pub(super) fn make_decoder<R: Read>(
    format: ArchiveFormat,
    reader: R,
) -> Result<Decoder<R>, String> {
    match format {
        ArchiveFormat::Gz | ArchiveFormat::TarGz => Ok(Decoder::Gz(Box::new(
            flate2::read::MultiGzDecoder::new(reader),
        ))),
        ArchiveFormat::Zst | ArchiveFormat::TarZst => zstd::stream::read::Decoder::new(reader)
            .map(Decoder::Zst)
            .map_err(|e| format!("Failed to read archive: {}", e)),
        ArchiveFormat::Xz | ArchiveFormat::TarXz => Ok(Decoder::Xz(Box::new(
            lzma_rust2::XzReader::new(reader, true),
        ))),
        ArchiveFormat::Bz2 | ArchiveFormat::TarBz2 => {
            Ok(Decoder::Bz(bzip2::read::MultiBzDecoder::new(reader)))
        }
        other => Err(format!(
            "Format '{}' is not a compressed stream",
            other.as_str()
        )),
    }
}

/// 按格式构造编码器。
pub(super) fn make_encoder<W: Write>(
    format: ArchiveFormat,
    writer: W,
    level: u32,
) -> Result<Encoder<W>, String> {
    let level = normalized_level(level);
    match format {
        ArchiveFormat::Gz | ArchiveFormat::TarGz => Ok(Encoder::Gz(flate2::write::GzEncoder::new(
            writer,
            flate2::Compression::new(level),
        ))),
        ArchiveFormat::Zst | ArchiveFormat::TarZst => {
            zstd::stream::write::Encoder::new(writer, zstd_level(level))
                .map(Encoder::Zst)
                .map_err(|e| format!("Failed to create archive: {}", e))
        }
        ArchiveFormat::Xz | ArchiveFormat::TarXz => {
            lzma_rust2::XzWriter::new(writer, lzma_rust2::XzOptions::with_preset(level))
                .map(|writer| Encoder::Xz(Box::new(writer)))
                .map_err(|e| format!("Failed to create archive: {}", e))
        }
        ArchiveFormat::Bz2 | ArchiveFormat::TarBz2 => {
            let compression = bzip2::Compression::try_new(level).ok_or_else(|| {
                format!("Invalid bzip2 compression level {} (expected 1-9)", level)
            })?;
            Ok(Encoder::Bz(bzip2::write::BzEncoder::new(
                writer,
                compression,
            )))
        }
        other => Err(format!(
            "Format '{}' is not a compressed stream",
            other.as_str()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(format: ArchiveFormat, payload: &[u8]) {
        let mut encoder = make_encoder(format, Vec::new(), 6).unwrap();
        encoder.write_all(payload).unwrap();
        let compressed = encoder.finish().unwrap();
        assert!(!compressed.is_empty());

        let mut decoder = make_decoder(format, compressed.as_slice()).unwrap();
        let mut out = Vec::new();
        decoder.read_to_end(&mut out).unwrap();
        assert_eq!(out, payload, "roundtrip failed for {}", format.as_str());
    }

    #[test]
    fn test_codec_roundtrip_all_formats() {
        let payload = b"hello codec \xE4\xB8\xAD\xE6\x96\x87 payload".repeat(50);
        for format in [
            ArchiveFormat::Gz,
            ArchiveFormat::Zst,
            ArchiveFormat::Xz,
            ArchiveFormat::Bz2,
        ] {
            roundtrip(format, &payload);
        }
    }

    #[test]
    fn test_make_decoder_rejects_non_stream_format() {
        assert!(make_decoder(ArchiveFormat::Zip, io::empty()).is_err());
        assert!(make_encoder(ArchiveFormat::Tar, Vec::new(), 6).is_err());
    }

    #[test]
    fn test_bzip2_level_clamped_to_valid_range() {
        assert!(make_encoder(ArchiveFormat::Bz2, Vec::new(), 0).is_ok());
        assert!(make_encoder(ArchiveFormat::Bz2, Vec::new(), 99).is_ok());
    }
}

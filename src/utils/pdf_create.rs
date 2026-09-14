//! 纯 Rust markdown → PDF 创建（第六轮 r6-pdf-cd；方案 §4.4 D1/D2 + §5.4）。
//!
//! 引擎 = `pdfrs`（F1 已定案；库内 markdown 解析 + 子集字体嵌入 + 压缩），
//! **不依赖任何外部程序**（LibreOffice 路径已在 r6-pdf-cd 移除）。
//!
//! 中文字体经 `PDFRS_UNICODE_FONT_PATH` 注入（pdfrs 无公开字体 API，§5.4）；
//! 该变量**只由 [`init_creation_font_env`] 在 `main` 体开头设置一次**，此后
//! 进程内永不修改 —— 本模块的请求路径不写环境变量（修正轮 P2-3）。
use std::path::{Path, PathBuf};

use pdfrs::elements::parse_markdown;
use pdfrs::optimization::{
    CompressionLevel, OptimizationProfile, OptimizationSettings, OptimizedPdfGenerator,
};
use pdfrs::pdf_generator::PageLayout;

use crate::utils::image_utils::MEDIA_IMAGE_MAX_BYTES;

/// 无可用字体时的固定文案（方案 §2.7 创建条款）。
pub const NO_FONT_TEXT: &str = "No CJK font available for PDF creation; install a CJK font \
(e.g. Microsoft YaHei / SimSun) or set PDFRS_UNICODE_FONT_PATH.";

/// §5.4-1：进程启动早期一次性设置 pdfrs 的字体环境变量。
///
/// 调用点固定在 `main` 体开头、任何 `tokio::spawn` / 服务器任务 / 子进程启动
/// 之前；已由用户显式设置（且指向存在的文件）则不覆盖。此后进程生命周期内
/// 永不修改 —— 设置点早于一切并发 env 读，故不存在竞态。
pub fn init_creation_font_env() {
    if crate::utils::pdf_font::env_font_path().is_some() {
        return;
    }
    if let Ok((path, _)) = crate::utils::pdf_font::detect_system_font() {
        std::env::set_var(crate::utils::pdf_font::PDFRS_FONT_ENV, path.as_os_str());
    }
}

/// 用 markdown 生成 PDF（`operation="create"` 的 PDF 分支，方案 §2.8）。
///
/// `working_dir` 用于 markdown 图片引用的工作目录限制（修正轮 P2-1）。
pub fn create_pdf_from_markdown(
    markdown: &str,
    path: &Path,
    working_dir: &Path,
) -> Result<(), String> {
    let image_base = path.parent().map(Path::to_path_buf);
    create_pdf(markdown, path, working_dir, image_base.as_deref())
}

/// Body of [`create_pdf_from_markdown`]（`image_base` 单独传入便于测试）。
fn create_pdf(
    markdown: &str,
    path: &Path,
    working_dir: &Path,
    image_base: Option<&Path>,
) -> Result<(), String> {
    // ① markdown 图片：工作目录限制 + 尺寸门（P2-1/P2-2），先于任何读取。
    validate_markdown_images(markdown, image_base, working_dir)?;

    // ② 字体前置检查（D1-5）：需要 Unicode 字体而环境变量未指向可用字体 →
    //    响亮报错，绝不产出缺字文档。环境变量是 pdfrs 的唯一字体通道（§5.4）。
    if crate::utils::pdf_font::needs_unicode_font(markdown) {
        let Some(font) = crate::utils::pdf_font::creation_font() else {
            if let Some(raw) = crate::utils::pdf_font::env_font_raw() {
                return Err(format!(
                    "{} is set to '{}', but that is not a usable font file.",
                    crate::utils::pdf_font::PDFRS_FONT_ENV,
                    raw
                ));
            }
            return Err(NO_FONT_TEXT.to_string());
        };
        let display = font.display().to_string();
        let bytes = crate::utils::pdf_font::read_font_file(&font)?;
        crate::utils::pdf_font::require_glyf_outlines(&bytes, 0, &display)?;
        let missing = crate::utils::pdf_font::font_missing_chars(&bytes, 0, markdown);
        if !missing.is_empty() {
            return Err(crate::utils::pdf_font::creation_missing_chars_error(
                &missing,
            ));
        }
    }

    // ③ 生成（子集字体 + 中等压缩；相对图片路径按输出文件所在目录解析）。
    let elements = parse_markdown(markdown);
    let settings = OptimizationSettings::new()
        .with_compression(CompressionLevel::Medium)
        .with_subset_fonts(true);
    let mut generator = OptimizedPdfGenerator::new(OptimizationProfile::custom(settings))
        .with_font("Helvetica")
        .with_font_size(12.0)
        .with_layout(PageLayout::portrait());
    if let Some(base) = image_base {
        generator = generator.with_image_base_dir(base.to_path_buf());
    }
    let bytes = generator
        .generate_bytes(&elements)
        .map_err(|e| format!("Failed to create PDF from markdown: {}", e))?;

    // ④ D1-1 自检：产物必须可解析且至少一页（读不回的文件视为失败）。
    let document = lopdf::Document::load_mem(&bytes)
        .map_err(|e| format!("Created PDF failed to parse: {}", e))?;
    if document.get_pages().is_empty() {
        return Err("Created PDF has no pages.".to_string());
    }

    atomic_write(path, &bytes).map_err(|e| format!("Failed to write PDF: {}", e))
}

/// pdfrs 的图片行正则（逐字同款，`pdfrs/src/elements.rs:70`）：整行锚定，
/// 目标组 `[^\)]+` **含空白**。
fn image_line_regex() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"^!\[([^\]]*)\]\(([^\)]+)\)$").expect("static image regex")
    })
}

/// markdown 中被 **pdfrs 实际当作图片元素**的行目标。
///
/// R1：与 pdfrs 的解析口径对齐——`line.trim()` 后整行匹配同一个正则、取整个
/// 目标段（含空格）；并跳过 pdfrs 不会解析为图片的上下文（``` 代码块、`$$`
/// 数学块），避免"代码块内 `![…](…)` 被误拒"。此前用
/// `split_whitespace().next()` 只取首个 token，会让含空格的目标与 pdfrs 不一致
/// （尺寸门/越界校验可被绕过）。
fn markdown_image_targets(markdown: &str) -> Vec<String> {
    let regex = image_line_regex();
    let mut targets = Vec::new();
    let mut in_code_block = false;
    let mut in_math_block = false;
    for line in markdown.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("$$") {
            if in_code_block {
                continue;
            }
            // `$$ expr $$` 单行数学块不切换状态（与 pdfrs 的 `rest.ends_with("$$")` 同）。
            if rest.trim().ends_with("$$") {
                continue;
            }
            in_math_block = !in_math_block;
            continue;
        }
        if in_math_block {
            continue;
        }
        if trimmed.starts_with("```") {
            in_code_block = !in_code_block;
            continue;
        }
        if in_code_block {
            continue;
        }
        if let Some(captures) = regex.captures(trimmed) {
            targets.push(captures[2].to_string());
        }
    }
    targets
}

/// 校验 markdown 图片引用：本地路径必须落在工作目录内且不超尺寸门（P2-1/P2-2）。
///
/// 错误文案只回显 markdown 里原样书写的目标，不回显解析后的绝对路径。
fn validate_markdown_images(
    markdown: &str,
    image_base: Option<&Path>,
    working_dir: &Path,
) -> Result<(), String> {
    for target in markdown_image_targets(markdown) {
        // URL / data URI 不是本地文件读取（pdfrs 会自行报"图片缺失"），此处不判定。
        if target.contains("://") || target.starts_with("data:") {
            continue;
        }
        let candidate = if Path::new(&target).is_absolute() {
            PathBuf::from(&target)
        } else if let Some(base) = image_base {
            base.join(&target)
        } else {
            PathBuf::from(&target)
        };
        if crate::utils::file_utils::ensure_path_within_working_dir(&candidate, working_dir)
            .is_err()
        {
            return Err(format!(
                "Image reference '{}' is restricted to the working directory.",
                target
            ));
        }
        if let Ok(metadata) = std::fs::metadata(&candidate) {
            if metadata.is_file() && metadata.len() > MEDIA_IMAGE_MAX_BYTES {
                return Err(format!(
                    "Image '{}' is {}, exceeding the maximum image size ({}).",
                    target,
                    crate::utils::file_utils::format_file_size(metadata.len()),
                    crate::utils::file_utils::format_file_size(MEDIA_IMAGE_MAX_BYTES)
                ));
            }
        }
    }
    Ok(())
}

/// Atomically write `data` to `path` (same-directory temp file + rename).
fn atomic_write(path: &Path, data: &[u8]) -> Result<(), std::io::Error> {
    use std::io::Write;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(data)?;
    let temp_path = temp.into_temp_path();
    std::fs::rename(&temp_path, path)?;
    Ok(())
}

/// Test-only helpers for the `PDFRS_UNICODE_FONT_PATH` environment variable.
///
/// R3：所有需要设/清该变量的测试（本模块与 `office::create`）共用**同一把锁**，
/// 避免默认并行 `cargo test` 下的跨模块 env 竞争。
#[cfg(test)]
pub(crate) mod test_env {
    use std::path::Path;

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Sets `PDFRS_UNICODE_FONT_PATH` for the test body and restores it after
    /// (production sets the variable exactly once at startup, so tests emulate
    /// that contract).
    pub(crate) struct EnvFontGuard {
        previous: Option<String>,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl EnvFontGuard {
        pub(crate) fn set(font: Option<&Path>) -> Self {
            let lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
            let previous = std::env::var(crate::utils::pdf_font::PDFRS_FONT_ENV).ok();
            match font {
                Some(path) => {
                    std::env::set_var(crate::utils::pdf_font::PDFRS_FONT_ENV, path.as_os_str())
                }
                None => std::env::remove_var(crate::utils::pdf_font::PDFRS_FONT_ENV),
            }
            Self {
                previous,
                _lock: lock,
            }
        }
    }

    impl Drop for EnvFontGuard {
        fn drop(&mut self) {
            match &self.previous {
                Some(value) => std::env::set_var(crate::utils::pdf_font::PDFRS_FONT_ENV, value),
                None => std::env::remove_var(crate::utils::pdf_font::PDFRS_FONT_ENV),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_env::EnvFontGuard;
    use super::*;

    /// A comprehensive document: headings, lists, table, code block, page break
    /// and (Chinese + Latin) mixed text — the D1 corpus.
    const SPIKE_MARKDOWN: &str = "# PDF 创建验证\n\n\
        中文段落：纯 Rust 引擎生成，无外部程序依赖。\n\n\
        ## 列表\n\n- 第一项：字体子集嵌入\n- Second item: subset fonts\n- 第三项\n\n\
        ## 表格\n\n| 列一 | Column 2 |\n| --- | --- |\n| 中文 | value |\n\n\
        ## 代码\n\n```rust\nfn main() { println!(\"你好\"); }\n```\n\n\
        分页前的段落。\n\n\\pagebreak\n\n第二页：Mixed 中英混排文本 123。\n";

    fn detected_font() -> Option<PathBuf> {
        crate::utils::pdf_font::detect_system_font()
            .ok()
            .map(|(path, _)| path)
    }

    /// D1-1/D1-2: the created PDF parses, has pages, and reads every Chinese
    /// character back through our own reader.
    #[test]
    fn test_create_pdf_from_markdown_chinese_roundtrip() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("spike.pdf");
        let Some(font) = detected_font() else {
            // D1-5 on a fontless machine: the loud error is the contract.
            let _guard = EnvFontGuard::set(None);
            let error = create_pdf(SPIKE_MARKDOWN, &path, temp_dir.path(), None).unwrap_err();
            assert_eq!(error, NO_FONT_TEXT);
            assert!(!path.exists());
            return;
        };
        let _guard = EnvFontGuard::set(Some(&font));

        create_pdf_from_markdown(SPIKE_MARKDOWN, &path, temp_dir.path()).expect("create PDF");
        assert!(path.exists());
        assert!(!NO_FONT_TEXT.contains("LibreOffice"));

        let data = std::fs::read(&path).unwrap();
        // D1-1: parseable and non-empty page tree.
        let document = lopdf::Document::load_mem(&data).expect("created PDF parses");
        assert!(!document.get_pages().is_empty(), "created PDF has pages");
        // D1-2: every Chinese fragment comes back through our own reader.
        let (text, _) = crate::utils::office_extract::extract_pdf_text_with_stats(&data, None)
            .expect("created PDF reads back");
        for fragment in [
            "PDF 创建验证",
            "中文段落",
            "无外部程序依赖",
            "第一项：字体子集嵌入",
            "第三项",
            "列一",
            "中文",
            "你好",
        ] {
            assert!(text.contains(fragment), "missing {fragment:?} in: {text}");
        }
        eprintln!(
            "D1 spike: pdf={} bytes, pages={}, font={}",
            data.len(),
            document.get_pages().len(),
            font.display()
        );
    }

    /// An empty markdown still produces a readable, non-empty PDF.
    #[test]
    fn test_create_pdf_from_markdown_empty_document() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("empty.pdf");
        create_pdf_from_markdown("", &path, temp_dir.path())
            .expect("create PDF from empty markdown");
        let data = std::fs::read(&path).unwrap();
        let document = lopdf::Document::load_mem(&data).expect("created PDF parses");
        assert!(
            !document.get_pages().is_empty(),
            "empty markdown still yields a page"
        );
    }

    /// D1-2b: `PDFRS_UNICODE_FONT_PATH` pointing at a TTC (`msyh.ttc`) or a
    /// plain TTF (`simhei.ttf`) is parsed by pdfrs and renders Chinese that our
    /// reader reads back.
    #[test]
    fn test_create_pdf_honors_env_font_path_for_ttc_and_ttf() {
        let fonts_dir = std::path::Path::new("C:/Windows/Fonts");
        let mut exercised = Vec::new();
        for candidate in ["msyh.ttc", "simhei.ttf"] {
            let font = fonts_dir.join(candidate);
            if !font.is_file() {
                continue;
            }
            let _guard = EnvFontGuard::set(Some(&font));
            let temp_dir = tempfile::TempDir::new().unwrap();
            let path = temp_dir.path().join("env-font.pdf");
            create_pdf_from_markdown("# 环境变量注入\n\n中文渲染验证。\n", &path, temp_dir.path())
                .expect("create PDF with env font");
            let data = std::fs::read(&path).unwrap();
            let (text, _) = crate::utils::office_extract::extract_pdf_text_with_stats(&data, None)
                .expect("read back");
            assert!(text.contains("中文渲染验证"), "{candidate}: {text}");
            exercised.push((candidate.to_string(), data.len()));
        }
        assert!(!exercised.is_empty(), "no candidate font on this system");
        eprintln!("D1-2b: env font paths exercised: {exercised:?}");
    }

    /// D1-5 + P2-3: no font available (env unset) fails loudly and writes
    /// nothing; a set-but-unusable env value gets its own message; Latin-only
    /// markdown keeps working without a font.
    #[test]
    fn test_create_pdf_without_font_fails_loudly() {
        let temp_dir = tempfile::TempDir::new().unwrap();

        let guard = EnvFontGuard::set(None);
        let path = temp_dir.path().join("no-font.pdf");
        let error = create_pdf("中文内容", &path, temp_dir.path(), None).unwrap_err();
        assert_eq!(error, NO_FONT_TEXT, "{error}");
        assert!(!path.exists(), "no document may be produced");

        let latin = temp_dir.path().join("latin.pdf");
        create_pdf("Plain ASCII document.", &latin, temp_dir.path(), None)
            .expect("latin-only creation");
        assert!(latin.exists());
        drop(guard);

        // Set-but-missing env value → dedicated message (P3-5).
        let bogus = temp_dir.path().join("no-such-font.ttf");
        let _guard = EnvFontGuard::set(Some(&bogus));
        let path = temp_dir.path().join("bogus.pdf");
        let error = create_pdf("中文内容", &path, temp_dir.path(), None).unwrap_err();
        assert!(
            error.contains("is set to") && error.contains("not a usable font file"),
            "{error}"
        );
        assert!(!path.exists());
        drop(_guard);

        // Set-but-not-a-font (file exists) → the parse error is more specific.
        let not_a_font = temp_dir.path().join("not-a-font.ttf");
        std::fs::write(&not_a_font, b"nope").unwrap();
        let _guard = EnvFontGuard::set(Some(&not_a_font));
        let error = create_pdf("中文内容", &path, temp_dir.path(), None).unwrap_err();
        assert!(
            error.contains("is not a valid TrueType/OpenType font"),
            "{error}"
        );
        assert!(!path.exists());
    }

    /// A font that exists but lacks the needed glyphs is reported loudly.
    #[test]
    fn test_create_pdf_missing_glyphs_listed() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("glyph.pdf");
        let Some(font) = detected_font() else {
            return;
        };
        let _guard = EnvFontGuard::set(Some(&font));
        let error = create_pdf("中文 \u{10FFFF}", &path, temp_dir.path(), None).unwrap_err();
        assert!(
            error.contains("No usable font for character(s)") && error.contains("Microsoft YaHei"),
            "{error}"
        );
        assert!(!path.exists());
    }

    /// P2-4: a CFF/OTF font (no `glyf` table) is rejected explicitly, both for
    /// `font_file` and for the creation font.
    #[test]
    fn test_create_pdf_rejects_cff_font() {
        let candidates = [
            Path::new("C:/Windows/Fonts/SourceHanSansJP-Normal.otf"),
            Path::new("C:/Windows/Fonts/ROGFonts-Regular.otf"),
        ];
        let Some(otf) = candidates.iter().find(|path| path.is_file()) else {
            return;
        };
        let error =
            crate::utils::pdf_font::load_font(Some(otf)).expect_err("CFF font must be rejected");
        assert!(error.contains("CFF/OpenType outlines"), "{error}");
        assert!(error.contains("glyf"), "{error}");

        // The creation path applies the same gate to the env font.
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("cff.pdf");
        let _guard = EnvFontGuard::set(Some(otf));
        let error = create_pdf("中文内容", &path, temp_dir.path(), None).unwrap_err();
        assert!(error.contains("CFF/OpenType outlines"), "{error}");
        assert!(!path.exists());
    }

    /// D1-3 evidence helper: the creation path spawns no process at all.
    #[test]
    fn test_create_pdf_uses_no_external_program() {
        let source = include_str!("pdf_create.rs");
        let command = concat!("std::process", "::Command");
        assert!(
            !source.contains(command),
            "creation must not spawn a process"
        );

        // The request path must not touch the process environment (P2-3): the
        // only production `set_var` lives in the startup injection.
        let production = source
            .split("#[cfg(test)]")
            .next()
            .expect("production part of the module");
        let set_var = concat!("set", "_var");
        assert_eq!(
            production.matches(set_var).count(),
            1,
            "only init_creation_font_env may set the environment"
        );

        // The r6-pdf-cd batch removed the LibreOffice fallback entirely.
        let create_face = include_str!("../mcp/tools/office/create.rs");
        assert!(
            !create_face.contains("find_libreoffice"),
            "the PDF creation path must not call LibreOffice anymore"
        );
        assert!(
            !create_face.contains("LibreOffice is required to create PDF"),
            "the old install-LibreOffice error text must be gone"
        );
    }

    /// A missing image reference is a loud error, not a silently incomplete PDF.
    #[test]
    fn test_create_pdf_missing_image_fails_loudly() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("image.pdf");
        let error = create_pdf(
            "# Title\n\n![missing](does-not-exist.png)\n",
            &path,
            temp_dir.path(),
            Some(temp_dir.path()),
        )
        .unwrap_err();
        assert!(error.contains("Failed to create PDF"), "{error}");
        assert!(!path.exists());
    }

    /// P2-1: image targets outside the working directory are rejected with the
    /// path as written (no absolute-path echo).
    #[test]
    fn test_create_pdf_rejects_images_outside_working_dir() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let working_dir = temp_dir.path().join("sandbox");
        std::fs::create_dir_all(&working_dir).unwrap();
        let outside = temp_dir.path().join("outside.png");
        std::fs::write(&outside, b"not an image").unwrap();

        let path = working_dir.join("doc.pdf");
        for (label, markdown, echo_check) in [
            (
                "relative escape",
                "# T\n\n![x](../../outside.png)\n".to_string(),
                true,
            ),
            (
                "absolute",
                format!("# T\n\n![x]({})\n", outside.display()),
                false,
            ),
        ] {
            let error = create_pdf(&markdown, &path, &working_dir, Some(&working_dir)).unwrap_err();
            assert!(
                error.contains("is restricted to the working directory"),
                "{label}: {error}"
            );
            if echo_check {
                // A relative reference must not leak the resolved absolute path.
                assert!(
                    !error.contains(&temp_dir.path().to_string_lossy().to_string()),
                    "{label}: the absolute path must not be echoed: {error}"
                );
            }
            assert!(!path.exists(), "{label}");
        }
    }

    /// R3①: a valid image inside the working directory still works (P2-1 must
    /// not break the normal path) — the image is embedded in the PDF.
    #[test]
    fn test_create_pdf_accepts_valid_image_in_working_dir() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let image = temp_dir.path().join("pixel.png");
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            2,
            2,
            image::Rgb([0, 128, 255]),
        ));
        img.save_with_format(&image, image::ImageFormat::Png)
            .expect("write PNG fixture");

        let path = temp_dir.path().join("with-image.pdf");
        create_pdf(
            "# With image\n\n![pixel](pixel.png)\n",
            &path,
            temp_dir.path(),
            Some(temp_dir.path()),
        )
        .expect("valid image must be accepted");
        let data = std::fs::read(&path).unwrap();
        let document = lopdf::Document::load_mem(&data).expect("created PDF parses");
        assert!(!document.get_pages().is_empty());
        assert!(
            document.objects.values().any(|object| {
                object
                    .as_stream()
                    .ok()
                    .and_then(|stream| stream.dict.get(b"Subtype").ok())
                    .and_then(|subtype| subtype.as_name().ok())
                    .is_some_and(|name| name == b"Image")
            }),
            "the referenced image must be embedded"
        );
    }

    /// R1: the image target is taken exactly like pdfrs does — whole line,
    /// `[^\)]+` (spaces included) — so the size gate cannot be bypassed by a
    /// space, and `![…](…)` inside a fenced code block is not rejected.
    #[test]
    fn test_create_pdf_image_target_matches_pdfrs_line_regex() {
        let temp_dir = tempfile::TempDir::new().unwrap();

        // A space in the file name must not hide the file from the size gate.
        let spaced = temp_dir.path().join("big image.png");
        let file = std::fs::File::create(&spaced).unwrap();
        file.set_len(MEDIA_IMAGE_MAX_BYTES + 1).unwrap();
        drop(file);
        let path = temp_dir.path().join("spaced.pdf");
        let error = create_pdf(
            "# T\n\n![x](big image.png)\n",
            &path,
            temp_dir.path(),
            Some(temp_dir.path()),
        )
        .unwrap_err();
        assert!(
            error.contains("exceeding the maximum image size") && error.contains("big image.png"),
            "{error}"
        );
        assert!(!path.exists());

        // A path escape hidden behind a space-separated first token: pdfrs
        // resolves the whole `a ../../../outside.png` target, which really does
        // leave the working directory once the `a ..` directory exists.
        let sandbox = temp_dir.path().join("sandbox");
        std::fs::create_dir_all(sandbox.join("a ..")).unwrap();
        let outside_image = temp_dir.path().join("outside.png");
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            2,
            2,
            image::Rgb([1, 2, 3]),
        ));
        img.save_with_format(&outside_image, image::ImageFormat::Png)
            .unwrap();
        let escaped = sandbox.join("a ../../../outside.png");
        let resolved = std::fs::canonicalize(&escaped).expect("fixture must resolve");
        let canonical_temp = std::fs::canonicalize(temp_dir.path()).unwrap();
        let canonical_sandbox = std::fs::canonicalize(&sandbox).unwrap();
        assert!(
            resolved.starts_with(&canonical_temp) && !resolved.starts_with(&canonical_sandbox),
            "fixture must really escape the working directory: {resolved:?}"
        );
        let escaped_pdf = sandbox.join("escaped.pdf");
        let error = create_pdf(
            "# T\n\n![x](a ../../../outside.png)\n",
            &escaped_pdf,
            &sandbox,
            Some(&sandbox),
        )
        .unwrap_err();
        assert!(
            error.contains("is restricted to the working directory")
                && error.contains("a ../../../outside.png"),
            "{error}"
        );
        assert!(!escaped_pdf.exists());

        // An image-looking line inside a fenced code block is not an image for
        // pdfrs, so it must not be rejected (no false positive).
        let path = temp_dir.path().join("code.pdf");
        create_pdf(
            "# T\n\n```text\n![x](does-not-exist.png)\n```\n\nbody\n",
            &path,
            temp_dir.path(),
            Some(temp_dir.path()),
        )
        .expect("code-block content must not be validated as an image");
        assert!(path.exists());

        // Same for inline math blocks.
        let path = temp_dir.path().join("math.pdf");
        create_pdf(
            "# T\n\n$$\n![x](does-not-exist.png)\n$$\n\nbody\n",
            &path,
            temp_dir.path(),
            Some(temp_dir.path()),
        )
        .expect("math-block content must not be validated as an image");
        assert!(path.exists());
    }

    /// P2-2: an image above the 8 MiB gate is rejected before being read.
    #[test]
    fn test_create_pdf_rejects_oversized_image() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("big.pdf");
        let image = temp_dir.path().join("big.png");
        let file = std::fs::File::create(&image).unwrap();
        file.set_len(MEDIA_IMAGE_MAX_BYTES + 1).unwrap();
        drop(file);

        let error = create_pdf(
            "# T\n\n![x](big.png)\n",
            &path,
            temp_dir.path(),
            Some(temp_dir.path()),
        )
        .unwrap_err();
        assert!(
            error.contains("exceeding the maximum image size"),
            "{error}"
        );
        assert!(!path.exists());
    }

    /// P2-2: an oversized font file is rejected by the metadata gate before any
    /// read (`font_file` path; the creation path shares `read_font_file`).
    #[test]
    fn test_font_file_size_gate() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let font = temp_dir.path().join("huge.ttf");
        let file = std::fs::File::create(&font).unwrap();
        file.set_len(crate::utils::pdf_font::MAX_FONT_FILE_BYTES + 1)
            .unwrap();
        drop(file);

        let error = crate::utils::pdf_font::read_font_file(&font).unwrap_err();
        assert!(error.contains("exceeding the maximum font size"), "{error}");
        assert!(error.contains("64.00 MB"), "{error}");
        assert!(
            crate::utils::pdf_font::load_font(Some(&font)).is_err(),
            "the gate must also apply to the font_file path"
        );
    }
}

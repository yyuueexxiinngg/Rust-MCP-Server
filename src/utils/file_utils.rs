use chrono::{DateTime, Local};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Strip Windows UNC prefix (`\\?\`) from path strings.
/// On non-Windows platforms this is a no-op.
pub fn strip_unc_prefix(path_str: &str) -> String {
    if let Some(stripped) = path_str.strip_prefix("\\\\?\\") {
        stripped.to_string()
    } else {
        path_str.to_string()
    }
}

/// Maximum bytes to read for text file info (10 MB).
const MAX_TEXT_FILE_INFO_BYTES: u64 = 10 * 1024 * 1024;

/// Information about a text file.
#[derive(Debug, Clone)]
pub struct TextFileInfo {
    pub char_count: usize,
    pub line_count: usize,
}

/// Try to read a file and decode it as UTF-8 text (async).
/// Returns `Some(TextFileInfo)` if successful, `None` if the file is binary or unreadable.
/// Large files are limited to `MAX_TEXT_FILE_INFO_BYTES` to avoid OOM.
pub async fn get_text_file_info(path: &Path) -> Option<TextFileInfo> {
    let metadata = tokio::fs::metadata(path).await.ok()?;
    let len = metadata.len();
    let bytes = if len > MAX_TEXT_FILE_INFO_BYTES {
        let mut file = tokio::fs::File::open(path).await.ok()?;
        let mut buf = vec![0u8; MAX_TEXT_FILE_INFO_BYTES as usize];
        let n = tokio::io::AsyncReadExt::read(&mut file, &mut buf)
            .await
            .ok()?;
        buf.truncate(n);
        buf
    } else {
        tokio::fs::read(path).await.ok()?
    };
    let text = String::from_utf8(bytes).ok()?;
    let char_count = text.chars().count();
    let line_count = text.lines().count();
    Some(TextFileInfo {
        char_count,
        line_count,
    })
}

/// Synchronous version of `get_text_file_info`.
/// Large files are limited to `MAX_TEXT_FILE_INFO_BYTES` to avoid OOM.
pub fn get_text_file_info_sync(path: &Path) -> Option<TextFileInfo> {
    let metadata = std::fs::metadata(path).ok()?;
    let len = metadata.len();
    let bytes = if len > MAX_TEXT_FILE_INFO_BYTES {
        use std::io::Read;
        let mut file = std::fs::File::open(path).ok()?;
        let mut buf = vec![0u8; MAX_TEXT_FILE_INFO_BYTES as usize];
        let n = file.read(&mut buf).ok()?;
        buf.truncate(n);
        buf
    } else {
        std::fs::read(path).ok()?
    };
    let text = String::from_utf8(bytes).ok()?;
    let char_count = text.chars().count();
    let line_count = text.lines().count();
    Some(TextFileInfo {
        char_count,
        line_count,
    })
}

/// Format file size to human readable string
pub fn format_file_size(size: u64) -> String {
    const UNITS: &[&str] = &["B", "KB", "MB", "GB", "TB"];
    if size == 0 {
        return "0 B".to_string();
    }
    let exp = (size as f64).log(1024.0).min(UNITS.len() as f64 - 1.0) as usize;
    let size = size as f64 / 1024_f64.powi(exp as i32);
    if exp == 0 {
        format!("{} {}", size as u64, UNITS[exp])
    } else {
        format!("{:.2} {}", size, UNITS[exp])
    }
}

/// Check if a path is within the working directory
pub fn is_path_within_working_dir(path: &Path, working_dir: &Path) -> bool {
    match (path.canonicalize(), working_dir.canonicalize()) {
        (Ok(canonical_path), Ok(canonical_working)) => {
            canonical_path.starts_with(&canonical_working)
        }
        _ => {
            // Fallback: normalize and check with absolute paths
            match (path.absolutize(), working_dir.absolutize()) {
                (Ok(abs_path), Ok(abs_working)) => {
                    let norm_path = normalize_path(&abs_path);
                    let norm_working = normalize_path(&abs_working);
                    norm_path.starts_with(&norm_working)
                }
                _ => false,
            }
        }
    }
}

/// Cross-platform path containment check (case-insensitive on Windows).
fn is_path_within(path: &Path, working_dir: &Path) -> bool {
    #[cfg(windows)]
    {
        if let (Some(ps), Some(ws)) = (path.as_os_str().to_str(), working_dir.as_os_str().to_str())
        {
            let ps_lower = ps.to_lowercase();
            let ws_lower = ws.to_lowercase();
            // Normalize trailing separator to avoid boundary false negatives
            // when working_dir ends with '\' (e.g., C:\work\ vs C:\work\file.txt).
            let ws_prefix = if ws_lower.ends_with('\\') {
                ws_lower.clone()
            } else {
                ws_lower.clone() + "\\"
            };
            return ps_lower == ws_lower || ps_lower.starts_with(&ws_prefix);
        }
    }
    path.starts_with(working_dir)
}

/// Ensure a path is within the working directory, returning its resolved form.
///
/// Existing paths are canonicalized (symlinks resolved) and prefix-checked.
/// Paths that do not exist yet — such as a new file whose parent directories
/// have not been created — are resolved by canonicalizing their closest existing
/// ancestor and validating every remaining component lexically, so the final
/// location is still guaranteed to be inside `working_dir`.
/// Relative paths are always resolved against `working_dir`; the process working
/// directory is never consulted.
pub fn ensure_path_within_working_dir(path: &Path, working_dir: &Path) -> Result<PathBuf, String> {
    // Get canonical working directory first
    let canonical_working = working_dir.canonicalize().map_err(|e| {
        format!(
            "Invalid working directory '{}': {}",
            working_dir.display(),
            e
        )
    })?;

    // Resolve the candidate: relative inputs are anchored at the working
    // directory (the process working directory is never consulted).
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        canonical_working.join(path)
    };

    // Existing path: canonicalize and prefix-check it.
    if let Ok(canonical_path) = candidate.canonicalize() {
        return if is_path_within(&canonical_path, &canonical_working) {
            Ok(canonical_path)
        } else {
            Err(format!(
                "Access denied: path '{}' is outside working directory '{}'",
                canonical_path.display(),
                canonical_working.display()
            ))
        };
    }

    // Nonexistent path: walk the closest existing ancestor (canonicalized) plus
    // the remaining components.
    resolve_nonexistent_path(&candidate, &canonical_working)
}

/// Resolve a path that does not exist yet: canonicalize its closest existing
/// ancestor and validate the remaining components lexically.
///
/// Every existing component is canonicalized before it is used, so a symlink or
/// junction cannot silently redirect the path outside `canonical_working`; a
/// component that cannot be resolved (dangling link) or inspected (permission
/// error) fails closed. The result is `Ok` only when the fully resolved location
/// is inside `canonical_working`.
///
/// Precondition: `candidate` is absolute (relative inputs are joined with the
/// working directory by the caller).
fn resolve_nonexistent_path(candidate: &Path, canonical_working: &Path) -> Result<PathBuf, String> {
    use std::path::Component;

    let comps: Vec<Component<'_>> = candidate.components().collect();
    if comps.is_empty() {
        // Defensive: an absolute path always has a prefix or root component.
        return Ok(canonical_working.to_path_buf());
    }

    #[cfg(windows)]
    {
        // Drive-relative form ("C:foo"): no root component, so the path resolves
        // against the process drive's current directory and cannot be validated
        // deterministically. Reject explicitly.
        if !candidate.is_absolute() && matches!(comps[0], Component::Prefix(_)) {
            return Err(format!(
                "Access denied: path '{}' is drive-relative (missing root); \
                 use an absolute path or a working-directory-relative path",
                candidate.display()
            ));
        }

        // Prefix conflicts (drive switch, cross-UNC, device namespace, mixed
        // drive/UNC namespaces) are rejected before any filesystem call, so they
        // cause neither a disk nor a network probe.
        match (
            component_prefix(candidate),
            component_prefix(canonical_working),
        ) {
            (Some(cand_prefix), Some(wd_prefix)) if prefix_conflicts(&cand_prefix, &wd_prefix) => {
                return Err(format!(
                    "Access denied: path '{}' has a prefix incompatible with the working directory",
                    candidate.display()
                ));
            }
            _ => {}
        }
    }

    let mut resolved = PathBuf::new();
    let mut seen_normal = false;

    for comp in comps {
        match comp {
            Component::Prefix(p) => {
                if seen_normal {
                    // Defensive: a path prefix may only appear at the very start.
                    return Err(format!(
                        "Access denied: path '{}' embeds an absolute prefix component",
                        candidate.display()
                    ));
                }
                resolved.push(p.as_os_str());
            }
            Component::RootDir => {
                if seen_normal {
                    // Defensive: a root component may only appear at the very start.
                    return Err(format!(
                        "Access denied: path '{}' embeds a root component",
                        candidate.display()
                    ));
                }
                resolved.push(comp.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                // Pop the previous normal component; never pop the prefix or root.
                if resolved.file_name().is_some() {
                    resolved.pop();
                }
            }
            Component::Normal(name) => {
                #[cfg(windows)]
                {
                    // Component character class check (drive/ADS injection),
                    // mirroring the archive path-safety rule.
                    if name.to_string_lossy().contains(':') {
                        return Err(format!(
                            "Access denied: path component '{}' contains ':'",
                            name.to_string_lossy()
                        ));
                    }
                }
                let next = resolved.join(name);
                match std::fs::symlink_metadata(&next) {
                    // Existing component: resolve it (symlink/junction targets too).
                    Ok(_) => match next.canonicalize() {
                        Ok(real) => resolved = real,
                        Err(e) => {
                            // Dangling link or unreadable target: fail closed rather
                            // than letting a later write follow it outside.
                            return Err(format!(
                                "Access denied: existing path component '{}' cannot be resolved: {}",
                                next.display(),
                                e
                            ));
                        }
                    },
                    // Missing component: keep it literally (a missing component
                    // cannot be a link); the caller is expected to create it.
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => resolved = next,
                    // Any other stat error (e.g. permission denied): fail closed.
                    Err(e) => {
                        return Err(format!(
                            "Access denied: path component '{}' cannot be inspected: {}",
                            next.display(),
                            e
                        ));
                    }
                }
                seen_normal = true;
            }
        }
    }

    if is_path_within(&resolved, canonical_working) {
        Ok(resolved)
    } else {
        Err(format!(
            "Access denied: path '{}' is outside working directory '{}'",
            resolved.display(),
            canonical_working.display()
        ))
    }
}

/// The Windows path prefix of `path`, if it has one.
#[cfg(windows)]
fn component_prefix(path: &Path) -> Option<std::path::Prefix<'_>> {
    match path.components().next()? {
        std::path::Component::Prefix(prefix) => Some(prefix.kind()),
        _ => None,
    }
}

/// Whether two Windows path prefixes cannot possibly address the same location.
///
/// - Device namespaces (`\\.\...`) always conflict.
/// - Different drive letters conflict (`Disk`/`VerbatimDisk` forms of the same
///   letter are compatible).
/// - Different UNC server/share pairs conflict.
/// - Mixed namespaces (drive vs UNC vs verbatim) conflict; this also keeps
///   hostile UNC inputs from triggering a network probe during the walk.
#[cfg(windows)]
fn prefix_conflicts(candidate: &std::path::Prefix<'_>, working: &std::path::Prefix<'_>) -> bool {
    use std::path::Prefix;

    match (candidate, working) {
        (Prefix::DeviceNS(_), _) | (_, Prefix::DeviceNS(_)) => true,
        (Prefix::Disk(a), Prefix::Disk(b))
        | (Prefix::Disk(a), Prefix::VerbatimDisk(b))
        | (Prefix::VerbatimDisk(a), Prefix::Disk(b))
        | (Prefix::VerbatimDisk(a), Prefix::VerbatimDisk(b)) => !a.eq_ignore_ascii_case(b),
        (Prefix::UNC(sa, ha), Prefix::UNC(sb, hb))
        | (Prefix::UNC(sa, ha), Prefix::VerbatimUNC(sb, hb))
        | (Prefix::VerbatimUNC(sa, ha), Prefix::UNC(sb, hb))
        | (Prefix::VerbatimUNC(sa, ha), Prefix::VerbatimUNC(sb, hb)) => {
            !(sa.eq_ignore_ascii_case(sb) && ha.eq_ignore_ascii_case(hb))
        }
        (Prefix::Verbatim(a), Prefix::Verbatim(b)) => a != b,
        _ => true,
    }
}

/// Format system time to local datetime string
pub fn format_datetime(time: SystemTime) -> String {
    let datetime: DateTime<Local> = time.into();
    datetime.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Get file extension
pub fn get_file_extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
}

/// Check if path is a text file based on extension
pub fn is_text_file(path: &Path) -> bool {
    const TEXT_EXTENSIONS: &[&str] = &[
        "txt",
        "md",
        "rs",
        "py",
        "js",
        "ts",
        "json",
        "yaml",
        "yml",
        "toml",
        "html",
        "css",
        "xml",
        "csv",
        "log",
        "conf",
        "config",
        "ini",
        "sh",
        "bash",
        "zsh",
        "ps1",
        "bat",
        "cmd",
        "c",
        "cpp",
        "h",
        "hpp",
        "java",
        "go",
        "rb",
        "php",
        "swift",
        "kt",
        "scala",
        "r",
        "m",
        "mm",
        "sql",
        "lua",
        "pl",
        "pm",
        // Extended for modern projects
        "vue",
        "svelte",
        "tsx",
        "jsx",
        "dart",
        "nix",
        "dockerfile",
        "gradle",
        "kts",
        "purs",
        "hs",
        "lhs",
        "elm",
        "erl",
        "hrl",
        "ex",
        "exs",
        "clj",
        "cljs",
        "edn",
        "tf",
        "hcl",
        "proto",
        "graphql",
        "gql",
        "prisma",
        "makefile",
        "mk",
        "cmake",
        "ninja",
        "patch",
        "diff",
        "lock",
        "sum",
        "mod",
    ];

    match get_file_extension(path) {
        Some(ext) => TEXT_EXTENSIONS.contains(&ext.as_str()),
        None => false,
    }
}

/// Maximum bytes sampled when sniffing unknown-extension files for text content.
const TEXT_SNIFF_SAMPLE_BYTES: u64 = 8192;

/// Check whether a file looks like text by sampling its content.
///
/// Content-based fallback for paths where [`is_text_file`] (extension
/// whitelist) returns `false`. Only the first [`TEXT_SNIFF_SAMPLE_BYTES`]
/// bytes are read. UTF-16 input (BOM or NUL-layout heuristic) counts as text;
/// otherwise the sample goes through [`sniff_text_bytes`]. IO errors (missing
/// file, unreadable path, directory on some platforms) conservatively report
/// `false` — an unreadable file is never treated as text.
pub fn is_probably_text_file(path: &Path) -> bool {
    use std::io::Read;
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(_) => return false,
    };
    let mut sample = Vec::with_capacity(TEXT_SNIFF_SAMPLE_BYTES as usize);
    if file
        .take(TEXT_SNIFF_SAMPLE_BYTES)
        .read_to_end(&mut sample)
        .is_err()
    {
        return false;
    }
    if detect_text_encoding(&sample) != TextEncoding::Utf8 {
        return true;
    }
    sniff_text_bytes(&sample)
}

/// Pure content sniff: decide whether `bytes` look like UTF-8 text.
///
/// Empty input counts as text; any NUL byte means binary; invalid UTF-8 in
/// the middle of the sample means binary, while an incomplete multi-byte
/// sequence at the very end is tolerated (the bounded sample may have cut a
/// character in half) and judged by the valid prefix. For valid UTF-8,
/// control characters other than tab/newline/CR/form-feed/escape must stay
/// at or below 30% of all characters.
fn sniff_text_bytes(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return true;
    }
    if bytes.contains(&0) {
        return false;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => has_acceptable_control_ratio(text),
        Err(e) if e.error_len().is_none() => {
            // Incomplete sequence at the end: judge the valid prefix only.
            let prefix = &bytes[..e.valid_up_to()];
            match std::str::from_utf8(prefix) {
                Ok(text) => has_acceptable_control_ratio(text),
                Err(_) => false,
            }
        }
        Err(_) => false,
    }
}

/// Control-character tolerance check used by [`sniff_text_bytes`].
/// Tab, newline, carriage return, form feed and escape are exempt.
fn has_acceptable_control_ratio(text: &str) -> bool {
    let mut total = 0usize;
    let mut control = 0usize;
    for ch in text.chars() {
        total += 1;
        if ch.is_control() && !matches!(ch, '\t' | '\n' | '\r' | '\x0C' | '\x1B') {
            control += 1;
        }
    }
    total == 0 || control * 100 <= total * 30
}

/// Text encoding detected for a file's raw bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEncoding {
    /// Plain UTF-8 (also the bucket for "nothing else detected").
    Utf8,
    /// UTF-16 little-endian (BOM, or the BOM-less NUL-layout heuristic).
    Utf16Le,
    /// UTF-16 big-endian (BOM, or the BOM-less NUL-layout heuristic).
    Utf16Be,
}

impl TextEncoding {
    /// Display label used by the Read footers.
    pub fn label(self) -> &'static str {
        match self {
            TextEncoding::Utf8 => "UTF-8",
            TextEncoding::Utf16Le => "UTF-16 LE",
            TextEncoding::Utf16Be => "UTF-16 BE",
        }
    }
}

/// Detect the text encoding of `bytes`.
///
/// Order: a leading BOM wins (`FF FE` → UTF-16LE, `FE FF` → UTF-16BE,
/// `EF BB BF` → UTF-8), then the BOM-less UTF-16 heuristic ([`sniff_bomless_utf16`]),
/// otherwise UTF-8 — for that bucket the existing [`sniff_text_bytes`] decision
/// (NUL bytes, invalid sequences, control-char ratio) stays in charge.
pub fn detect_text_encoding(bytes: &[u8]) -> TextEncoding {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return TextEncoding::Utf8;
    }
    if bytes.len() >= 2 {
        match (bytes[0], bytes[1]) {
            (0xFF, 0xFE) => return TextEncoding::Utf16Le,
            (0xFE, 0xFF) => return TextEncoding::Utf16Be,
            _ => {}
        }
    }
    sniff_bomless_utf16(bytes).unwrap_or(TextEncoding::Utf8)
}

/// BOM-less UTF-16 heuristic (B09).
///
/// The direction comes from the NUL distribution: UTF-16LE stores the high
/// byte second, so ASCII-heavy text puts NUL bytes on odd indices; UTF-16BE
/// mirrors that. CJK code units usually carry no NUL at all, so the older
/// "NULs strictly on one parity covering >= half the sample" rule missed
/// mixed CJK/ASCII files whose few code units with a zero low byte (e.g.
/// U+4E00 stores `00 4E`) put a stray NUL on the other parity. The relaxed
/// rule still demands that one parity carries at least half of the units and
/// that the stray side stays small (<= 1/4 of the dominant side), so binary
/// noise with balanced NULs is still rejected.
fn sniff_bomless_utf16(bytes: &[u8]) -> Option<TextEncoding> {
    if bytes.len() < 2 || !bytes.len().is_multiple_of(2) {
        return None;
    }
    let even_nuls = bytes.iter().step_by(2).filter(|b| **b == 0).count();
    let odd_nuls = bytes.iter().skip(1).step_by(2).filter(|b| **b == 0).count();

    let (encoding, dominant, minority) = if odd_nuls > even_nuls {
        (TextEncoding::Utf16Le, odd_nuls, even_nuls)
    } else if even_nuls > odd_nuls {
        (TextEncoding::Utf16Be, even_nuls, odd_nuls)
    } else {
        return None;
    };

    let units = bytes.len() / 2;
    // One parity must carry at least half of the units; a small minority on the
    // other parity is normal for CJK code units whose low byte is zero, while a
    // balanced split is binary noise.
    if dominant * 2 < units || minority * 4 > dominant {
        return None;
    }

    let (text, lossy) = decode_text(bytes, encoding);
    if lossy || !has_acceptable_control_ratio(&text) {
        return None;
    }
    Some(encoding)
}

/// Decode `bytes` as `encoding`, reporting whether decoding was lossy
/// (malformed sequences replaced with U+FFFD).
///
/// UTF-16 input carrying a BOM has it stripped by `encoding_rs`; UTF-8 input
/// with invalid sequences falls back to a lossy decode so the caller can turn
/// that into an explicit error.
pub fn decode_text(bytes: &[u8], encoding: TextEncoding) -> (String, bool) {
    match encoding {
        TextEncoding::Utf8 => match std::str::from_utf8(bytes) {
            Ok(text) => (text.to_string(), false),
            Err(_) => (String::from_utf8_lossy(bytes).into_owned(), true),
        },
        TextEncoding::Utf16Le => {
            let (text, _, had_errors) = encoding_rs::UTF_16LE.decode(bytes);
            (text.into_owned(), had_errors)
        }
        TextEncoding::Utf16Be => {
            let (text, _, had_errors) = encoding_rs::UTF_16BE.decode(bytes);
            (text.into_owned(), had_errors)
        }
    }
}

/// Check if a directory should be skipped during recursive traversal
/// (common build/output directories that waste time and context)
pub fn should_skip_dir(name: &str) -> bool {
    const SKIP_DIRS: &[&str] = &[
        ".git",
        "target",
        "node_modules",
        "__pycache__",
        ".venv",
        "venv",
        "dist",
        "build",
        ".idea",
        ".vscode",
        "out",
        "coverage",
        ".cargo",
    ];
    SKIP_DIRS.contains(&name)
}

/// Line ending style of a text file, detected over the whole content.
///
/// Only pure CRLF content is ever converted (see [`to_lf_view`] /
/// [`materialize_line_endings`]); mixed content is left untouched so the
/// original bytes are preserved verbatim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEndingStyle {
    /// Only bare `\n` (or no line endings at all).
    Lf,
    /// Every `\n` is preceded by `\r` (pure CRLF file).
    Crlf,
    /// Both CRLF sequences and bare `\n`/`\r` present — never converted.
    Mixed,
}

/// Detect the line ending style of `text` (pure function).
pub fn detect_line_ending_style(text: &str) -> LineEndingStyle {
    let bytes = text.as_bytes();
    let mut has_crlf = false;
    let mut has_other = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\r' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                    has_crlf = true;
                    i += 2;
                    continue;
                }
                has_other = true;
            }
            b'\n' => has_other = true,
            _ => {}
        }
        i += 1;
    }
    match (has_crlf, has_other) {
        (true, false) => LineEndingStyle::Crlf,
        (true, true) => LineEndingStyle::Mixed,
        _ => LineEndingStyle::Lf,
    }
}

/// Convert `text` to its LF view (pure function).
///
/// Only `LineEndingStyle::Crlf` input is rewritten (`\r\n` → `\n`);
/// `Lf` and `Mixed` input is returned unchanged.
pub fn to_lf_view(text: &str, style: LineEndingStyle) -> String {
    match style {
        LineEndingStyle::Crlf => text.replace("\r\n", "\n"),
        _ => text.to_string(),
    }
}

/// Materialize LF text back to `style` (pure function).
///
/// Only `LineEndingStyle::Crlf` input is rewritten (`\n` → `\r\n`);
/// `Lf` and `Mixed` input is returned unchanged. Any stray `\r\n` sequence
/// already present in `text` is normalized once so it never degrades into
/// `\r\r\n`.
pub fn materialize_line_endings(text: &str, style: LineEndingStyle) -> String {
    match style {
        LineEndingStyle::Crlf => text.replace("\r\n", "\n").replace('\n', "\r\n"),
        _ => text.to_string(),
    }
}

/// Maximum characters rendered for a single line before truncation (text mode).
pub const MAX_LINE_RENDER_CHARS: usize = 2_000;

/// Truncate a single line's content to `max_len` characters (pure function).
/// Returns the (possibly shortened) content and whether it was cut;
/// cut content gets a trailing `...` marker.
pub fn truncate_line_content(line: &str, max_len: usize) -> (String, bool) {
    if line.chars().count() <= max_len {
        (line.to_string(), false)
    } else {
        let cut: String = line.chars().take(max_len).collect();
        (format!("{}...", cut), true)
    }
}

/// Rendered output of a text-file region read.
#[derive(Debug, Clone)]
pub struct ReadFileOutput {
    /// Rendered text (lines with optional line-number prefixes).
    pub text: String,
    /// Number of lines rendered into `text`.
    pub lines_included: usize,
    /// True when rendering stopped early because `max_chars` was reached.
    pub truncated: bool,
    /// Total line count of the file.
    pub total_lines: usize,
    /// 1-based line number of the first rendered line.
    pub first_line_number: usize,
    /// 1-based line numbers whose content exceeded [`MAX_LINE_RENDER_CHARS`]
    /// and were rendered truncated with a `...` marker. Lines cut by the
    /// character budget before rendering are not listed here.
    pub truncated_lines: Vec<usize>,
    /// Zero-based column the first rendered line starts at (nonzero only for a
    /// `column_offset` fragment read).
    pub first_line_column: usize,
    /// Zero-based continuation column of the first per-line-truncated rendered
    /// line (its start column plus [`MAX_LINE_RENDER_CHARS`]), when any line was
    /// cut by the per-line limit.
    pub line_fragment_end: Option<usize>,
    /// Encoding detected for the file's raw bytes.
    pub encoding: TextEncoding,
    /// True when decoding replaced malformed sequences with U+FFFD.
    pub lossy_decoding: bool,
    /// `(1-based line number, rendered character length)` of the first line that
    /// did not fit `max_chars` when nothing was rendered at all.
    pub blocked_line: Option<(usize, usize)>,
}

/// Rendering result of one region, before it is wrapped into [`ReadFileOutput`].
struct RegionRender {
    text: String,
    lines_included: usize,
    truncated: bool,
    truncated_lines: Vec<usize>,
    fragment_end: Option<usize>,
    blocked_line: Option<(usize, usize)>,
}

impl RegionRender {
    fn empty() -> Self {
        Self {
            text: String::new(),
            lines_included: 0,
            truncated: false,
            truncated_lines: Vec::new(),
            fragment_end: None,
            blocked_line: None,
        }
    }
}

pub const MAX_READ_FILE_SIZE: u64 = 100 * 1024 * 1024; // 100 MB

pub async fn check_file_size(path: &Path) -> Result<(), String> {
    let metadata = tokio::fs::metadata(path)
        .await
        .map_err(|e| format!("Failed to read file metadata: {}", e))?;
    if metadata.len() > MAX_READ_FILE_SIZE {
        return Err(format!(
            "File size ({}) exceeds the {}-byte read limit. Use Bash (e.g. head/sed) or Glob to inspect it, or process it with a script.",
            format_file_size(metadata.len()),
            format_file_size(MAX_READ_FILE_SIZE)
        ));
    }
    Ok(())
}

/// Read a region of a text file with optional line-number prefix, per-line
/// truncation and character limit.
///
/// `start_line` is **1-based** and `end_line` is **inclusive** (both refer to
/// display line numbers; `start_line` must be >= 1 and `end_line >= start_line`
/// — callers own the explicit parameter validation). Out-of-range bounds are
/// clamped to the file; lines longer than [`MAX_LINE_RENDER_CHARS`] characters
/// are truncated with a `...` marker and reported in
/// [`ReadFileOutput::truncated_lines`]. `column_offset` skips that many
/// characters of the first rendered line only (a value past the end of the line
/// is an error).
///
/// Returns the rendered text, number of lines rendered, whether rendering was
/// cut by `max_chars`, the total line count of the file, the 1-based number of
/// the first rendered line, the per-line-truncated line numbers, and the
/// detected encoding.
pub async fn read_file_with_options(
    path: &Path,
    start_line: usize,
    end_line: usize,
    max_chars: usize,
    line_numbers: bool,
    column_offset: usize,
) -> Result<ReadFileOutput, String> {
    check_file_size(path).await?;
    let (content, encoding, lossy_decoding) = read_text_or_nul_error(path).await?;

    let lines: Vec<&str> = content.lines().collect();
    let total_lines = lines.len();

    let first_line_number = start_line.max(1);
    let start_idx = first_line_number.saturating_sub(1);
    let end_idx = end_line.min(total_lines);

    if column_offset > 0 {
        let line_len = lines
            .get(start_idx)
            .map(|line| line.chars().count())
            .unwrap_or(0);
        if column_offset > line_len {
            return Err(format!(
                "column_offset={} is past the end of line {} (length {} characters)",
                column_offset, first_line_number, line_len
            ));
        }
    }

    let render = if start_idx < end_idx {
        render_line_region(
            &lines[start_idx..end_idx],
            first_line_number,
            max_chars,
            line_numbers,
            column_offset,
        )
    } else {
        RegionRender::empty()
    };

    Ok(ReadFileOutput {
        text: render.text,
        lines_included: render.lines_included,
        truncated: render.truncated,
        total_lines,
        first_line_number,
        truncated_lines: render.truncated_lines,
        first_line_column: column_offset,
        line_fragment_end: render.fragment_end,
        encoding,
        lossy_decoding,
        blocked_line: render.blocked_line,
    })
}

/// Read the last `last_lines` lines of a text file (tail read).
///
/// Mirrors [`read_file_with_options`]: line numbers in the output are the real
/// 1-based file line numbers, per-line truncation applies, and `max_chars` may
/// cut the region short. `last_lines` is expected to be already capped by the
/// caller.
pub async fn read_file_tail(
    path: &Path,
    last_lines: usize,
    max_chars: usize,
    line_numbers: bool,
) -> Result<ReadFileOutput, String> {
    check_file_size(path).await?;
    let (content, encoding, lossy_decoding) = read_text_or_nul_error(path).await?;

    let lines: Vec<&str> = content.lines().collect();
    let total_lines = lines.len();

    let n = last_lines.min(total_lines);
    let start_idx = total_lines - n;
    let first_line_number = start_idx + 1;

    let render = render_line_region(
        &lines[start_idx..],
        first_line_number,
        max_chars,
        line_numbers,
        0,
    );

    Ok(ReadFileOutput {
        text: render.text,
        lines_included: render.lines_included,
        truncated: render.truncated,
        total_lines,
        first_line_number,
        truncated_lines: render.truncated_lines,
        first_line_column: 0,
        line_fragment_end: render.fragment_end,
        encoding,
        lossy_decoding,
        blocked_line: render.blocked_line,
    })
}

/// Read a file as text, detecting its encoding.
///
/// Returns the decoded text, the detected [`TextEncoding`], and whether
/// decoding was lossy. UTF-16 input (BOM or the NUL-layout heuristic) is
/// transcoded to UTF-8 for display; UTF-8 input with invalid byte sequences is
/// reported with conversion guidance instead of being silently mangled, and
/// decoded content that still contains NUL bytes is refused as binary.
pub async fn read_text_or_nul_error(path: &Path) -> Result<(String, TextEncoding, bool), String> {
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|e| format!("Failed to read file '{}': {}", path.display(), e))?;
    let encoding = detect_text_encoding(&bytes);
    let (content, lossy_decoding) = decode_text(&bytes, encoding);
    if encoding == TextEncoding::Utf8 && lossy_decoding {
        return Err(format!(
            "Cannot read '{}': the content is not valid UTF-8 (binary or unsupported encoding). Convert it to UTF-8 (e.g. `iconv -f GBK -t UTF-8`) and retry, or use mode=\"media\" for images.",
            path.display()
        ));
    }
    if content.contains('\0') {
        return Err(format!(
            "File '{}' is not readable as UTF-8 text: content contains NUL bytes. This is likely a binary file — use mode=\"media\" or Bash instead.",
            path.display()
        ));
    }
    Ok((content, encoding, lossy_decoding))
}

/// Render a slice of file lines with 1-based numbering, per-line truncation and
/// a total character budget.
///
/// `first_column` skips that many characters of the first rendered line.
/// Returns the rendered text (trailing newline trimmed), lines rendered, whether
/// the budget cut rendering short, the per-line-truncated line numbers, the
/// continuation column of the first per-line-truncated line, and the first line
/// that did not fit at all.
fn render_line_region(
    selected: &[&str],
    first_line_number: usize,
    max_chars: usize,
    line_numbers: bool,
    first_column: usize,
) -> RegionRender {
    let mut render = RegionRender::empty();
    let mut budget_used = 0usize;

    for (idx, line) in selected.iter().enumerate() {
        let line_num = first_line_number + idx;
        let start_column = if idx == 0 { first_column } else { 0 };
        let content = if start_column > 0 {
            line.chars().skip(start_column).collect::<String>()
        } else {
            (*line).to_string()
        };
        // B10: a lone CR (a carriage return that is not part of a CRLF pair) is
        // displayed as the two-character escape `\r` instead of leaking the raw
        // control byte into the output.
        let content = content.replace('\r', "\\r");
        let (line_text, line_cut) = truncate_line_content(&content, MAX_LINE_RENDER_CHARS);
        let formatted = if line_numbers {
            format!("{:4} | {}\n", line_num, line_text)
        } else {
            format!("{}\n", line_text)
        };

        if budget_used + formatted.len() > max_chars {
            render.truncated = true;
            if idx == 0 {
                render.blocked_line = Some((line_num, line_text.chars().count()));
            }
            break;
        }

        // Register only lines actually rendered: a line cut by the budget
        // before rendering must not appear in the truncated-lines footer.
        if line_cut {
            render.truncated_lines.push(line_num);
            if render.fragment_end.is_none() {
                render.fragment_end = Some(start_column + MAX_LINE_RENDER_CHARS);
            }
        }

        budget_used += formatted.len();
        render.text.push_str(&formatted);
        render.lines_included += 1;
    }

    if render.text.ends_with('\n') {
        render.text.pop();
    }

    render
}

/// Normalize a path by resolving `.` and `..` components without touching the filesystem.
/// Unlike `canonicalize()`, this does not require the path to exist.
fn normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => result.push(prefix.as_os_str()),
            Component::RootDir => result.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                // Only pop normal components, never pop root or prefix
                if result.file_name().is_some() {
                    result.pop();
                }
            }
            Component::Normal(part) => result.push(part),
        }
    }
    result
}

/// Resolve a path to its canonical or absolute form without enforcing working directory restriction.
/// Used by read-only tools that are allowed to access any path on the filesystem.
///
/// Relative paths are resolved against `working_dir` (the process working
/// directory is never consulted), matching [`ensure_path_within_working_dir`].
pub fn resolve_path(path: &Path, working_dir: &Path) -> Result<PathBuf, String> {
    // Absolute paths never depend on the working directory: canonicalize when
    // possible, otherwise keep the literal form.
    if path.is_absolute() {
        return Ok(path.canonicalize().unwrap_or_else(|_| path.to_path_buf()));
    }

    // Relative path: anchor at the canonical working directory, then
    // canonicalize the joined result when it exists. The working directory is
    // canonicalized inside this branch only, so a working directory that has
    // become invalid at runtime never affects absolute inputs.
    let canonical_working = working_dir.canonicalize().map_err(|e| {
        format!(
            "Invalid working directory '{}': {}",
            working_dir.display(),
            e
        )
    })?;
    let candidate = canonical_working.join(path);
    Ok(candidate.canonicalize().unwrap_or(candidate))
}

/// Resolve a read path. Does not enforce working directory restriction
/// (User Decision 6-C: keep current behavior + document).
///
/// - If the path is absolute, uses it directly.
/// - If the path is relative, resolves it against `working_dir`.
/// - Verifies that the path exists; returns a clear error if it does not.
pub async fn resolve_read_path(path: &str, working_dir: &Path) -> Result<PathBuf, String> {
    let path_ref = Path::new(path);
    let resolved = resolve_path(path_ref, working_dir)?;
    if !resolved.exists() {
        return Err(format!("File '{}' does not exist", path));
    }
    Ok(resolved)
}

/// Resolve a write path. Enforces working directory restriction and auto-creates parent directories.
///
/// - Resolves the path (same rules as [`resolve_path`]).
/// - Validates the resolved path is within `working_dir` using [`ensure_path_within_working_dir`].
/// - Automatically creates parent directories with `tokio::fs::create_dir_all`.
pub async fn resolve_write_path(path: &str, working_dir: &Path) -> Result<PathBuf, String> {
    let path_ref = Path::new(path);
    let resolved = ensure_path_within_working_dir(path_ref, working_dir)?;
    if let Some(parent) = resolved.parent() {
        tokio::fs::create_dir_all(parent).await.map_err(|e| {
            format!(
                "Failed to create parent directories for '{}': {}",
                resolved.display(),
                e
            )
        })?;
    }
    Ok(resolved)
}

/// Safe path join that prevents directory traversal.
///
/// Joins `subpath` to `base` and normalizes the result. Returns `None` if the
/// normalized path would escape `base` (e.g. via `..` components).
///
/// **Note**: This check is purely lexical; it does not resolve symbolic links.
/// For filesystem-level safety, use [`ensure_path_within_working_dir`] instead.
pub fn safe_join(base: &Path, subpath: &str) -> Option<PathBuf> {
    let joined = base.join(subpath);
    let normalized = normalize_path(&joined);

    if normalized.starts_with(base) {
        Some(normalized)
    } else {
        None
    }
}

trait Absolutize {
    fn absolutize(&self) -> Result<PathBuf, std::io::Error>;
}

impl Absolutize for Path {
    fn absolutize(&self) -> Result<PathBuf, std::io::Error> {
        if self.is_absolute() {
            Ok(self.to_path_buf())
        } else {
            std::env::current_dir().map(|cwd| cwd.join(self))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn test_format_file_size() {
        assert_eq!(format_file_size(0), "0 B");
        assert_eq!(format_file_size(512), "512 B");
        assert_eq!(format_file_size(1024), "1.00 KB");
        assert_eq!(format_file_size(1536), "1.50 KB");
        assert_eq!(format_file_size(1024 * 1024), "1.00 MB");
    }

    #[test]
    fn test_is_text_file() {
        assert!(is_text_file(Path::new("test.txt")));
        assert!(is_text_file(Path::new("test.rs")));
        assert!(is_text_file(Path::new("test.json")));
        assert!(!is_text_file(Path::new("test.exe")));
        assert!(!is_text_file(Path::new("test.bin")));
    }

    #[test]
    fn test_detect_text_encoding_bom_and_heuristic() {
        assert_eq!(detect_text_encoding(b"plain utf-8"), TextEncoding::Utf8);
        assert_eq!(
            detect_text_encoding("\u{FEFF}bom utf-8".as_bytes()),
            TextEncoding::Utf8
        );
        assert_eq!(
            detect_text_encoding(&[0xFF, 0xFE, 0x61, 0x00]),
            TextEncoding::Utf16Le
        );
        assert_eq!(
            detect_text_encoding(&[0xFE, 0xFF, 0x00, 0x61]),
            TextEncoding::Utf16Be
        );

        // BOM-less ASCII-heavy UTF-16: NUL bytes strictly on one parity and
        // covering at least half of the sample.
        assert_eq!(
            detect_text_encoding(&[0x61, 0x00, 0x62, 0x00, 0x63, 0x00]),
            TextEncoding::Utf16Le
        );
        assert_eq!(
            detect_text_encoding(&[0x00, 0x61, 0x00, 0x62, 0x00, 0x63]),
            TextEncoding::Utf16Be
        );

        // Odd length, mixed parities and a low NUL density stay in UTF-8.
        assert_eq!(
            detect_text_encoding(&[0x61, 0x00, 0x62]),
            TextEncoding::Utf8
        );
        assert_eq!(
            detect_text_encoding(&[0x61, 0x00, 0x62, 0x00, 0x00, 0x00]),
            TextEncoding::Utf8
        );
        assert_eq!(
            detect_text_encoding(&[0x00u8, 0x01, 0x02, 0xFF]),
            TextEncoding::Utf8
        );

        // A UTF-16 sample whose decoded text is mostly control characters is
        // rejected (RK3: a binary payload must not ride the heuristic in).
        let mut controls = Vec::new();
        for _ in 0..4 {
            controls.extend_from_slice(&[0x07, 0x00]);
        }
        for _ in 0..2 {
            controls.extend_from_slice(&[0x61, 0x00]);
        }
        assert_eq!(detect_text_encoding(&controls), TextEncoding::Utf8);
    }

    #[test]
    fn test_decode_text_utf16_and_lossy() {
        let (text, lossy) =
            decode_text(&[0xFF, 0xFE, 0x68, 0x00, 0x69, 0x00], TextEncoding::Utf16Le);
        assert_eq!(text, "hi");
        assert!(!lossy);

        let (text, lossy) =
            decode_text(&[0xFE, 0xFF, 0x00, 0x68, 0x00, 0x69], TextEncoding::Utf16Be);
        assert_eq!(text, "hi");
        assert!(!lossy);

        // An unpaired high surrogate is malformed: replacement + lossy flag.
        let (text, lossy) = decode_text(&[0x00, 0xD8], TextEncoding::Utf16Le);
        assert_eq!(text, "\u{FFFD}");
        assert!(lossy);

        // Invalid UTF-8 falls back to a lossy decode so the caller can decide.
        let (text, lossy) = decode_text(&[0xD6, 0xD0], TextEncoding::Utf8);
        assert!(lossy);
        assert!(text.contains('\u{FFFD}'));
    }

    #[test]
    fn test_is_probably_text_file_accepts_utf16() -> Result<(), Box<dyn std::error::Error>> {
        let temp_dir = TempDir::new()?;

        let bomless_le = temp_dir.path().join("bomless-le.dat");
        fs::write(&bomless_le, [0x61, 0x00, 0x62, 0x00, 0x63, 0x00])?;
        assert!(is_probably_text_file(&bomless_le));

        let bom_be = temp_dir.path().join("bom-be.dat");
        fs::write(&bom_be, [0xFE, 0xFF, 0x00, 0x61])?;
        assert!(is_probably_text_file(&bom_be));

        // A tiny binary sample must not ride the UTF-16 heuristic in.
        let tiny_binary = temp_dir.path().join("tiny-binary.dat");
        fs::write(&tiny_binary, [0x00u8, 0x01, 0x02, 0xFF])?;
        assert!(!is_probably_text_file(&tiny_binary));

        Ok(())
    }

    #[test]
    fn test_sniff_text_bytes() {
        // Empty content counts as text.
        assert!(sniff_text_bytes(b""));

        // Plain ASCII and valid multi-byte UTF-8.
        assert!(sniff_text_bytes(b"plain ascii\nsecond line\r\n"));
        assert!(sniff_text_bytes("中文内容，UTF-8 测试".as_bytes()));

        // A NUL byte anywhere means binary.
        assert!(!sniff_text_bytes(b"abc\0def"));

        // Invalid UTF-8 in the middle means binary.
        assert!(!sniff_text_bytes(b"hello\xFFworld"));
        assert!(!sniff_text_bytes(&[0xE4, 0xBD, b'a']));

        // An incomplete multi-byte sequence at the very end is tolerated
        // (the bounded sample may have cut a character in half).
        let mut truncated = b"hello world ".to_vec();
        truncated.extend_from_slice(&[0xE4, 0xB8]);
        assert!(sniff_text_bytes(&truncated));
        assert!(sniff_text_bytes(&[0xE4]));
    }

    #[test]
    fn test_sniff_text_bytes_control_ratio() {
        // Tab, newline, CR, form feed and escape are exempt from the ratio.
        assert!(sniff_text_bytes("\t\n\r\x0C\x1B".repeat(40).as_bytes()));

        // 29% control characters pass, 31% fail, exactly 30% passes (strict >).
        let mut below = "a".repeat(71);
        below.push_str(&"\x07".repeat(29));
        assert!(sniff_text_bytes(below.as_bytes()));

        let mut above = "a".repeat(69);
        above.push_str(&"\x07".repeat(31));
        assert!(!sniff_text_bytes(above.as_bytes()));

        let mut exact = "a".repeat(70);
        exact.push_str(&"\x07".repeat(30));
        assert!(sniff_text_bytes(exact.as_bytes()));
    }

    #[test]
    fn test_is_probably_text_file() -> Result<(), Box<dyn std::error::Error>> {
        let temp_dir = TempDir::new()?;

        let dat_path = temp_dir.path().join("plain.dat");
        fs::write(&dat_path, "hello dat file\n")?;
        assert!(is_probably_text_file(&dat_path));

        let noext_path = temp_dir.path().join("hosts-copy-noext");
        fs::write(&noext_path, "127.0.0.1 localhost\r\n::1 localhost\r\n")?;
        assert!(is_probably_text_file(&noext_path));

        let binary_path = temp_dir.path().join("payload.dat");
        fs::write(&binary_path, [0u8, 1, 2, 3, 0xFF])?;
        assert!(!is_probably_text_file(&binary_path));

        // IO errors must not be reported as text.
        assert!(!is_probably_text_file(&temp_dir.path().join("missing.dat")));

        Ok(())
    }

    #[test]
    fn test_is_probably_text_file_bounded_sample() -> Result<(), Box<dyn std::error::Error>> {
        let temp_dir = TempDir::new()?;
        let path = temp_dir.path().join("big.dat");
        let mut content = vec![b'a'; TEXT_SNIFF_SAMPLE_BYTES as usize];
        content.push(0);
        fs::write(&path, &content)?;

        // Only the first TEXT_SNIFF_SAMPLE_BYTES are sampled, so a NUL byte
        // past the sample window is not seen.
        assert!(is_probably_text_file(&path));

        Ok(())
    }

    #[test]
    fn test_safe_join() {
        let base = Path::new("/home/user");

        assert_eq!(
            safe_join(base, "documents"),
            Some(PathBuf::from("/home/user/documents"))
        );

        assert_eq!(safe_join(base, ".."), None);

        assert_eq!(safe_join(base, "documents/../../etc/passwd"), None);
    }

    #[test]
    fn test_ensure_path_within_working_dir() -> Result<(), Box<dyn std::error::Error>> {
        let temp_dir = TempDir::new()?;
        let working_dir = temp_dir.path();

        // Create a test file
        let test_file = working_dir.join("test.txt");
        fs::write(&test_file, "test content")?;

        // Valid path
        let result = ensure_path_within_working_dir(&test_file, working_dir);
        assert!(result.is_ok());

        // Invalid path (outside working dir)
        let outside_path = Path::new("/etc/passwd");
        let result = ensure_path_within_working_dir(outside_path, working_dir);
        assert!(result.is_err());

        Ok(())
    }

    #[test]
    fn test_ensure_path_symlink_inside_allowed() {
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();
        let target = working_dir.join("target.txt");
        fs::write(&target, "target").unwrap();
        let link = working_dir.join("link.txt");

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target, &link).unwrap();
        }
        #[cfg(windows)]
        {
            let _ = std::os::windows::fs::symlink_file(&target, &link);
            if !link.exists() {
                // Symlink creation may require elevated privileges on Windows; skip
                return;
            }
        }

        let result = ensure_path_within_working_dir(&link, working_dir);
        assert!(
            result.is_ok(),
            "Symlink pointing inside working dir should be allowed"
        );
    }

    #[test]
    fn test_ensure_path_symlink_outside_rejected() {
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();
        let outside_dir = temp_dir.path().parent().unwrap().join("outside_dir");
        fs::create_dir_all(&outside_dir).unwrap();
        let outside_target = outside_dir.join("secret.txt");
        fs::write(&outside_target, "secret").unwrap();
        let link = working_dir.join("outside_link.txt");

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside_target, &link).unwrap();
        }
        #[cfg(windows)]
        {
            let _ = std::os::windows::fs::symlink_file(&outside_target, &link);
            if !link.exists() {
                return;
            }
        }

        let result = ensure_path_within_working_dir(&link, working_dir);
        assert!(
            result.is_err(),
            "Symlink pointing outside working dir should be rejected"
        );
    }

    #[test]
    fn test_ensure_path_symlink_chain() {
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();
        let outside_dir = temp_dir.path().parent().unwrap().join("outside_chain");
        fs::create_dir_all(&outside_dir).unwrap();
        let outside_target = outside_dir.join("final.txt");
        fs::write(&outside_target, "final").unwrap();

        let link1 = working_dir.join("link1.txt");
        let link2 = working_dir.join("link2.txt");

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside_target, &link1).unwrap();
            std::os::unix::fs::symlink(&link1, &link2).unwrap();
        }
        #[cfg(windows)]
        {
            let _ = std::os::windows::fs::symlink_file(&outside_target, &link1);
            let _ = std::os::windows::fs::symlink_file(&link1, &link2);
            if !link2.exists() {
                return;
            }
        }

        let result = ensure_path_within_working_dir(&link2, working_dir);
        assert!(
            result.is_err(),
            "Multi-level symlink chain escaping working dir should be rejected"
        );
    }

    #[test]
    fn test_ensure_path_symlink_directory_traversal() {
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();
        let outside_dir = temp_dir.path().parent().unwrap().join("outside_dir_test");
        fs::create_dir_all(&outside_dir).unwrap();
        let outside_target = outside_dir.join("secret.txt");
        fs::write(&outside_target, "secret").unwrap();

        // Create a directory symlink from working_dir/subdir -> outside_dir
        let subdir = working_dir.join("subdir");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside_dir, &subdir).unwrap();
        }
        #[cfg(windows)]
        {
            let _ = std::os::windows::fs::symlink_dir(&outside_dir, &subdir);
            if !subdir.exists() {
                // Symlink creation may require elevated privileges on Windows; skip
                return;
            }
        }

        // Try to access working_dir/subdir/secret.txt through the symlinked directory
        let path = subdir.join("secret.txt");
        let result = ensure_path_within_working_dir(&path, working_dir);
        assert!(
            result.is_err(),
            "Path through symlinked directory pointing outside working dir should be rejected"
        );
    }

    // ---- B1: line ending style pure functions ----

    #[test]
    fn test_detect_line_ending_style() {
        assert_eq!(detect_line_ending_style(""), LineEndingStyle::Lf);
        assert_eq!(detect_line_ending_style("a\nb\n"), LineEndingStyle::Lf);
        assert_eq!(detect_line_ending_style("single"), LineEndingStyle::Lf);
        assert_eq!(
            detect_line_ending_style("a\r\nb\r\n"),
            LineEndingStyle::Crlf
        );
        assert_eq!(detect_line_ending_style("a\r\n"), LineEndingStyle::Crlf);
        assert_eq!(
            detect_line_ending_style("a\r\nb\nc\r\n"),
            LineEndingStyle::Mixed
        );
        assert_eq!(detect_line_ending_style("a\nb\r\n"), LineEndingStyle::Mixed);
        // Lone \r with no \r\n anywhere: classified Lf (never converted, safe)
        assert_eq!(detect_line_ending_style("a\rb\n"), LineEndingStyle::Lf);
        assert_eq!(detect_line_ending_style("a\rb"), LineEndingStyle::Lf);
    }

    #[test]
    fn test_to_lf_view_and_materialize_roundtrip() {
        let crlf = "a\r\nb\r\n";
        let view = to_lf_view(crlf, LineEndingStyle::Crlf);
        assert_eq!(view, "a\nb\n");
        assert!(!view.contains('\r'));
        let materialized = materialize_line_endings(&view, LineEndingStyle::Crlf);
        assert_eq!(materialized, crlf);
        assert_eq!(materialized.as_bytes(), b"a\r\nb\r\n");

        // Lf and Mixed are never converted
        assert_eq!(to_lf_view(crlf, LineEndingStyle::Mixed), crlf);
        assert_eq!(
            materialize_line_endings("a\nb", LineEndingStyle::Mixed),
            "a\nb"
        );
        assert_eq!(
            materialize_line_endings("a\nb", LineEndingStyle::Lf),
            "a\nb"
        );

        // Stray \r\n in materialize input never degrades into \r\r\n
        let stray = materialize_line_endings("x\r\ny\nz", LineEndingStyle::Crlf);
        assert_eq!(stray, "x\r\ny\r\nz");
        assert!(!stray.contains("\r\r\n"));
    }

    // ---- A2: per-line truncation ----

    #[test]
    fn test_truncate_line_content() {
        let (short, cut) = truncate_line_content("hello", 10);
        assert_eq!(short, "hello");
        assert!(!cut);

        let long = "x".repeat(3000);
        let (cut_text, cut) = truncate_line_content(&long, MAX_LINE_RENDER_CHARS);
        assert!(cut);
        assert_eq!(cut_text.chars().count(), MAX_LINE_RENDER_CHARS + 3);
        assert!(cut_text.ends_with("..."));

        // Exactly at the limit: no truncation
        let exact = "y".repeat(MAX_LINE_RENDER_CHARS);
        let (exact_text, cut) = truncate_line_content(&exact, MAX_LINE_RENDER_CHARS);
        assert!(!cut);
        assert_eq!(exact_text, exact);
    }

    #[tokio::test]
    async fn test_read_file_with_options_one_based_inclusive(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let temp_dir = TempDir::new()?;
        let file_path = temp_dir.path().join("lines.txt");
        let content: String = (1..=10).map(|i| format!("line{}\n", i)).collect();
        fs::write(&file_path, &content)?;

        // 1-based inclusive: lines 2..=4
        let out = read_file_with_options(&file_path, 2, 4, 15000, true, 0).await?;
        assert_eq!(out.first_line_number, 2);
        assert_eq!(out.lines_included, 3);
        assert_eq!(out.total_lines, 10);
        assert!(out.text.contains("   2 | line2"));
        assert!(out.text.contains("   4 | line4"));
        assert!(!out.text.contains("line5"));
        assert!(!out.text.contains("line1\n"));

        Ok(())
    }

    #[tokio::test]
    async fn test_read_file_with_options_truncates_long_lines(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let temp_dir = TempDir::new()?;
        let file_path = temp_dir.path().join("long.txt");
        let long_line = "x".repeat(3000);
        fs::write(&file_path, format!("short\n{}\nshort2\n", long_line))?;

        let out = read_file_with_options(&file_path, 1, 10, 15000, true, 0).await?;
        assert_eq!(out.truncated_lines, vec![2]);
        assert!(out.text.contains("..."));
        assert!(out.text.lines().any(|l| l.contains("short2")));
        let rendered_long = out.text.lines().find(|l| l.contains("...")).unwrap();
        assert!(rendered_long.chars().count() <= 7 + MAX_LINE_RENDER_CHARS + 3);

        Ok(())
    }

    #[tokio::test]
    async fn test_read_file_with_options_budget_cut_line_not_marked_truncated(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let temp_dir = TempDir::new()?;
        let file_path = temp_dir.path().join("budget_cut.txt");
        let long_line = "x".repeat(3000);
        fs::write(&file_path, format!("short\n{}\nshort2\n", long_line))?;

        // A tight budget cuts the overlong line before it is rendered: it must
        // not be reported in truncated_lines (no content is shown for it).
        let out = read_file_with_options(&file_path, 1, 10, 100, true, 0).await?;
        assert!(out.truncated);
        assert_eq!(out.lines_included, 1);
        assert!(out.truncated_lines.is_empty());
        assert_eq!(out.text, "   1 | short");

        Ok(())
    }

    #[tokio::test]
    async fn test_read_file_tail_last_lines() -> Result<(), Box<dyn std::error::Error>> {
        let temp_dir = TempDir::new()?;
        let file_path = temp_dir.path().join("tail.txt");
        let content: String = (1..=10).map(|i| format!("line{}\n", i)).collect();
        fs::write(&file_path, &content)?;

        // Last 3 lines: real 1-based numbers 8, 9, 10
        let out = read_file_tail(&file_path, 3, 15000, true).await?;
        assert_eq!(out.first_line_number, 8);
        assert_eq!(out.lines_included, 3);
        assert_eq!(out.total_lines, 10);
        assert!(out.text.contains("   8 | line8"));
        assert!(out.text.contains("  10 | line10"));
        assert!(!out.text.contains("line7"));

        // Request more lines than the file has -> whole file
        let out = read_file_tail(&file_path, 500, 15000, true).await?;
        assert_eq!(out.first_line_number, 1);
        assert_eq!(out.lines_included, 10);

        Ok(())
    }

    #[tokio::test]
    async fn test_read_file_rejects_nul_bytes() -> Result<(), Box<dyn std::error::Error>> {
        let temp_dir = TempDir::new()?;
        let file_path = temp_dir.path().join("nul.txt");
        fs::write(&file_path, b"abc\x00def")?;

        let err = read_file_with_options(&file_path, 1, 10, 15000, true, 0)
            .await
            .expect_err("NUL content must be rejected");
        assert!(
            err.contains("not readable as UTF-8 text"),
            "unexpected error: {}",
            err
        );
        assert!(err.contains("mode=\"media\""));
        assert!(err.contains("Bash"));

        Ok(())
    }

    // ---- TD-3: missing-parent resolution / boundary matrix M1-M23 ----

    /// Create a directory link `link` -> `target`.
    ///
    /// On Windows a junction (`mklink /J`) is preferred because it needs no
    /// elevation; a directory symlink is tried as a fallback. Returns `false`
    /// when no link could be created, in which case the caller skips the test.
    fn create_dir_link(link: &Path, target: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let created = std::process::Command::new("cmd")
                .arg("/C")
                .arg("mklink")
                .arg("/J")
                .arg(link)
                .arg(target)
                .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map(|status| status.success())
                .unwrap_or(false);
            if !created {
                let _ = std::os::windows::fs::symlink_dir(target, link);
            }
            // Dangling links must be detected with symlink_metadata: `exists()` is
            // always false for a link whose target does not exist.
            fs::symlink_metadata(link).is_ok()
        }
    }

    #[test]
    fn test_ensure_missing_parent_relative_ok() -> Result<(), Box<dyn std::error::Error>> {
        // M1: both "out" and "sub.txt" do not exist.
        let temp_dir = TempDir::new()?;
        let working_dir = temp_dir.path();
        let canonical_working = working_dir.canonicalize()?;

        let result = ensure_path_within_working_dir(Path::new("out/sub.txt"), working_dir)?;
        assert!(
            result.starts_with(&canonical_working),
            "resolved path must sit below the canonical working dir, got {}",
            result.display()
        );
        assert!(
            result.ends_with(Path::new("out").join("sub.txt")),
            "unexpected tail: {}",
            result.display()
        );
        Ok(())
    }

    #[test]
    fn test_ensure_missing_multi_level_ok() -> Result<(), Box<dyn std::error::Error>> {
        // M2: several missing directory levels.
        let temp_dir = TempDir::new()?;
        let working_dir = temp_dir.path();
        let canonical_working = working_dir.canonicalize()?;

        let result = ensure_path_within_working_dir(Path::new("a/b/c/d.txt"), working_dir)?;
        assert!(result.starts_with(&canonical_working));
        assert!(result.ends_with(Path::new("a").join("b").join("c").join("d.txt")));
        Ok(())
    }

    #[test]
    fn test_ensure_missing_parent_absolute_ok() -> Result<(), Box<dyn std::error::Error>> {
        let temp_dir = TempDir::new()?;
        let working_dir = temp_dir.path();
        let canonical_working = working_dir.canonicalize()?;

        // M3: plain absolute path with a missing parent.
        let plain = working_dir.join("out2").join("sub.txt");
        let result = ensure_path_within_working_dir(&plain, working_dir)?;
        assert!(result.starts_with(&canonical_working));
        assert!(result.ends_with(Path::new("out2").join("sub.txt")));

        // M4: verbatim absolute form (the canonical Windows representation).
        let verbatim = canonical_working.join("out3").join("x");
        let result = ensure_path_within_working_dir(&verbatim, working_dir)?;
        assert!(result.starts_with(&canonical_working));
        assert!(result.ends_with(Path::new("out3").join("x")));
        Ok(())
    }

    #[test]
    fn test_ensure_missing_parent_single_level_ok() -> Result<(), Box<dyn std::error::Error>> {
        // M5: the direct parent is the (existing) working directory.
        let temp_dir = TempDir::new()?;
        let working_dir = temp_dir.path();
        let canonical_working = working_dir.canonicalize()?;

        let result = ensure_path_within_working_dir(Path::new("file.txt"), working_dir)?;
        assert!(result.starts_with(&canonical_working));
        assert!(result.ends_with("file.txt"));
        Ok(())
    }

    #[test]
    fn test_ensure_missing_parent_dotdot_escape_rejected() {
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();

        // M8/M9: '..' components that leave the working directory stay rejected.
        assert!(ensure_path_within_working_dir(Path::new("../evil.txt"), working_dir).is_err());
        assert!(
            ensure_path_within_working_dir(Path::new("out/../../evil.txt"), working_dir).is_err()
        );
    }

    #[test]
    fn test_ensure_missing_parent_dotdot_within_ok() -> Result<(), Box<dyn std::error::Error>> {
        // M10: '..' folding that stays inside the working directory.
        let temp_dir = TempDir::new()?;
        let working_dir = temp_dir.path();
        let canonical_working = working_dir.canonicalize()?;

        // The unique name is a leftover from the TD-3 era, when the relative
        // fast path consulted the process CWD; the unified semantics never do,
        // so the name is only a harmless fixture choice now.
        let name = format!("fu_td3_m10_{}.txt", std::process::id());
        let input = format!("out/../{}", name);
        let result = ensure_path_within_working_dir(Path::new(&input), working_dir)?;
        assert!(result.starts_with(&canonical_working));
        assert!(
            result.ends_with(Path::new(&name)),
            "unexpected: {}",
            result.display()
        );
        Ok(())
    }

    #[test]
    fn test_ensure_absolute_dotdot_tail_ok() -> Result<(), Box<dyn std::error::Error>> {
        // M11b: an absolute path ending in ".." (the "out" component does not
        // exist) folds back to the working directory itself. The input is built
        // by string concatenation on purpose: PathBuf::join would fold ".."
        // lexically and never exercise the walk's ParentDir branch.
        let temp_dir = TempDir::new()?;
        let working_dir = temp_dir.path();
        let canonical_working = working_dir.canonicalize()?;

        let sep = std::path::MAIN_SEPARATOR;
        let input = format!("{}{}out{}..", canonical_working.display(), sep, sep);
        let result = ensure_path_within_working_dir(Path::new(&input), working_dir)?;
        assert_eq!(result, canonical_working);
        Ok(())
    }

    #[test]
    fn test_ensure_relative_dotdot_resolves_against_working_dir() {
        // M11 contract update (P3-5): a raw relative "out/.." is now folded
        // against the working directory, not the process CWD. With "out"
        // missing, the missing component is folded away and the result is the
        // canonical working directory itself -- deterministic and independent
        // of the environment. The former assertion ("rejected, because the CWD
        // side wins") pinned the old environment-dependent behavior.
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();
        let canonical_working = working_dir.canonicalize().unwrap();

        let result = ensure_path_within_working_dir(Path::new("out/.."), working_dir)
            .expect("out/.. must resolve against the working directory");
        assert_eq!(result, canonical_working);
    }

    #[test]
    fn test_ensure_relative_prefers_working_dir_over_process_cwd() {
        // CWD shadowing (same name in both places): a relative input must take
        // the working-dir side. Cargo runs tests with CWD = crate root, where
        // Cargo.toml really exists; the working dir gets a same-named file, so
        // the old CWD-based fast path resolved to the crate root and rejected
        // the input. Relative inputs never consult the CWD.
        if !Path::new("Cargo.toml").exists() {
            return; // Test CWD is normally the crate root: nothing to shadow.
        }
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();
        let canonical_working = working_dir.canonicalize().unwrap();
        let wd_file = working_dir.join("Cargo.toml");
        fs::write(&wd_file, "shadow").unwrap();

        let result = ensure_path_within_working_dir(Path::new("Cargo.toml"), working_dir)
            .expect("relative input must resolve against the working directory");
        assert!(result.starts_with(&canonical_working));
        assert!(result.ends_with("Cargo.toml"));
        assert_ne!(result, Path::new("Cargo.toml").canonicalize().unwrap());
        assert_eq!(fs::read_to_string(&result).unwrap(), "shadow");
    }

    #[test]
    fn test_ensure_relative_ignores_process_cwd_missing_tail() {
        // CWD-only relative path (no same name in the working dir): the old
        // fast path resolved such inputs against the process CWD (the crate
        // root, where Cargo.toml exists) and rejected them as outside; the
        // unified semantics return the working-dir-side target instead.
        if !Path::new("Cargo.toml").exists() {
            return; // Test CWD is normally the crate root.
        }
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();
        let canonical_working = working_dir.canonicalize().unwrap();
        let crate_file = Path::new("Cargo.toml").canonicalize().unwrap();
        let before = fs::read("Cargo.toml").unwrap();

        let result = ensure_path_within_working_dir(Path::new("Cargo.toml"), working_dir)
            .expect("relative input must resolve against the working directory");
        assert!(result.starts_with(&canonical_working));
        assert!(result.ends_with("Cargo.toml"));
        assert_ne!(result, crate_file);
        assert_eq!(
            fs::read("Cargo.toml").unwrap(),
            before,
            "the crate-root Cargo.toml must be left untouched"
        );
    }

    #[test]
    fn test_ensure_relative_dotdot_escape_with_existing_wd_target_rejected() {
        // X1 contract pin: '..' folds against the working directory, so both
        // "../name" (even when that name exists inside the working dir) and a
        // bare ".." point outside it and must be rejected. The historical
        // old -> new difference for this shape only shows when the process CWD
        // is a strict subdirectory of the working dir; that differential is
        // covered by the post-implementation probe (plan section 1.6.4), while
        // this unit test pins the new contract at the default CWD.
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();
        fs::write(working_dir.join("x1.txt"), "pin").unwrap();

        assert!(ensure_path_within_working_dir(Path::new("../x1.txt"), working_dir).is_err());
        assert!(ensure_path_within_working_dir(Path::new(".."), working_dir).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn test_ensure_existing_ads_component_ok() {
        // X3: a wd-side ADS target that already exists is reached through the
        // working-dir-anchored fast path (the same behavior CWD == wd had
        // before); the result stays inside the working directory. Skipped when
        // the filesystem does not support ADS (non-NTFS).
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();
        let canonical_working = working_dir.canonicalize().unwrap();
        let out2 = working_dir.join("out2");
        fs::create_dir_all(&out2).unwrap();
        fs::write(out2.join("file.txt"), "ads host").unwrap();
        if fs::write(out2.join("file.txt:s1"), "stream").is_err() {
            return; // ADS unsupported on this filesystem: skip.
        }

        let result = ensure_path_within_working_dir(Path::new("out2/file.txt:s1"), working_dir)
            .expect("an existing working-dir-side ADS target must be allowed");
        assert!(
            result.starts_with(&canonical_working),
            "unexpected: {}",
            result.display()
        );
    }

    #[test]
    fn test_ensure_trailing_separator_ok() -> Result<(), Box<dyn std::error::Error>> {
        // M12: a trailing separator is ignored by component parsing.
        let temp_dir = TempDir::new()?;
        let working_dir = temp_dir.path();
        let canonical_working = working_dir.canonicalize()?;

        let result = ensure_path_within_working_dir(Path::new("out/sub/"), working_dir)?;
        assert!(result.starts_with(&canonical_working));
        assert!(result.ends_with(Path::new("out").join("sub")));
        Ok(())
    }

    #[test]
    fn test_ensure_symlink_dir_outside_missing_tail_rejected() {
        // M13: link pointing outside the working directory + nonexistent tail.
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();
        let outside_dir = TempDir::new().unwrap();

        let link = working_dir.join("link_outside");
        if !create_dir_link(&link, outside_dir.path()) {
            return; // Link creation unavailable: skip.
        }

        let err = ensure_path_within_working_dir(&link.join("new.txt"), working_dir)
            .expect_err("missing tail through an outside link must be rejected");
        assert!(err.contains("Access denied"), "unexpected error: {}", err);
    }

    #[test]
    fn test_ensure_symlink_dir_inside_missing_tail_ok() {
        // M14: link pointing inside the working directory + nonexistent tail.
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();
        let real_sub = working_dir.join("real_sub");
        fs::create_dir_all(&real_sub).unwrap();

        let link = working_dir.join("link_inside");
        if !create_dir_link(&link, &real_sub) {
            return; // Link creation unavailable: skip.
        }

        let result = ensure_path_within_working_dir(&link.join("new.txt"), working_dir)
            .expect("missing tail through an inside link should be allowed");
        assert!(
            result.ends_with(Path::new("real_sub").join("new.txt")),
            "unexpected: {}",
            result.display()
        );
    }

    #[test]
    fn test_ensure_dangling_link_rejected() {
        // M16: a link whose target does not exist must fail closed instead of
        // letting a later write follow it to an unknown location.
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();

        let link = working_dir.join("dangling_link");
        if !create_dir_link(&link, &working_dir.join("missing_target")) {
            return; // Link creation unavailable: skip.
        }

        let err = ensure_path_within_working_dir(&link.join("new.txt"), working_dir)
            .expect_err("a dangling link must fail closed");
        assert!(
            err.contains("cannot be resolved"),
            "unexpected error: {}",
            err
        );
    }

    #[test]
    fn test_ensure_existing_outside_still_rejected() {
        // M7: an existing file outside the working directory stays rejected.
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();
        let outside_dir = TempDir::new().unwrap();
        let outside_file = outside_dir.path().join("secret.txt");
        fs::write(&outside_file, "secret").unwrap();

        let result = ensure_path_within_working_dir(&outside_file, working_dir);
        assert!(
            result.is_err(),
            "outside file must be rejected, got {:?}",
            result
        );
    }

    #[cfg(windows)]
    #[test]
    fn test_ensure_drive_switch_rejected() {
        // M17: a path on another drive is rejected as a prefix conflict before
        // any filesystem call.
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();

        let missing = ('A'..='Z').find(|c| !Path::new(&format!("{}:\\", c)).exists());
        let Some(letter) = missing else {
            return; // Every drive letter exists on this machine: skip.
        };

        let path = PathBuf::from(format!("{}:\\evil.txt", letter));
        let err = ensure_path_within_working_dir(&path, working_dir)
            .expect_err("switching drives must be rejected");
        assert!(
            err.contains("prefix incompatible"),
            "unexpected error: {}",
            err
        );
    }

    #[cfg(windows)]
    #[test]
    fn test_ensure_drive_relative_rejected() {
        // M19: "C:foo" has a prefix but no root and resolves against the process
        // drive's current directory -> rejected explicitly.
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();

        let input = format!("C:fu_td3_m19_{}.txt", std::process::id());
        let err = ensure_path_within_working_dir(Path::new(&input), working_dir)
            .expect_err("drive-relative paths must be rejected");
        assert!(err.contains("drive-relative"), "unexpected error: {}", err);
    }

    #[cfg(windows)]
    #[test]
    fn test_ensure_colon_component_rejected() {
        // M20: a component containing ':' (drive/ADS injection) is rejected.
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();

        let err = ensure_path_within_working_dir(Path::new("out\\file.txt:stream"), working_dir)
            .expect_err("components containing ':' must be rejected");
        assert!(err.contains("contains ':'"), "unexpected error: {}", err);
    }

    #[cfg(windows)]
    #[test]
    fn test_ensure_unc_rejected() {
        // M18: a UNC path outside the working directory's server/share is
        // rejected as a prefix conflict, i.e. before the walk (the message is
        // the prefix one, not the containment one, so the zero-probe early
        // rejection is what fired).
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();

        let path = Path::new("\\\\srv_nonexistent\\share\\evil.txt");
        let err = ensure_path_within_working_dir(path, working_dir)
            .expect_err("cross-UNC paths must be rejected");
        assert!(
            err.contains("prefix incompatible"),
            "unexpected error: {}",
            err
        );
    }

    #[cfg(windows)]
    #[test]
    fn test_ensure_rooted_relative_rejected() {
        // M21: "\evil.txt" has a root but no prefix; joined to a verbatim
        // working directory it re-anchors at the current drive's root.
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();

        let err = ensure_path_within_working_dir(Path::new("\\evil.txt"), working_dir)
            .expect_err("rooted-relative paths must be rejected");
        assert!(err.contains("Access denied"), "unexpected error: {}", err);
    }

    #[cfg(windows)]
    #[test]
    fn test_ensure_case_insensitive_missing_tail_ok() {
        // M22: Windows path comparison is case-insensitive, so an upper-cased
        // working directory with a missing tail must still be accepted.
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();
        let canonical_working = working_dir.canonicalize().unwrap();
        let upper = canonical_working.to_string_lossy().to_uppercase();
        if !upper.is_ascii() {
            return; // Non-ASCII casing is not reliably reversible: skip.
        }

        let input = format!("{}\\OUT22\\x.txt", upper);
        let result = ensure_path_within_working_dir(Path::new(&input), working_dir)
            .expect("case-insensitive comparison should allow this path");
        assert!(
            result.ends_with(Path::new("OUT22").join("x.txt")),
            "unexpected: {}",
            result.display()
        );
    }

    #[test]
    fn test_ensure_invalid_working_dir_rejected() {
        // M23: a working directory that cannot be canonicalized is rejected up front.
        let temp_dir = TempDir::new().unwrap();
        let missing = temp_dir.path().join("does_not_exist_dir");

        let err = ensure_path_within_working_dir(Path::new("file.txt"), &missing)
            .expect_err("a missing working directory must be rejected");
        assert!(
            err.contains("Invalid working directory"),
            "unexpected error: {}",
            err
        );
    }

    #[tokio::test]
    async fn test_resolve_write_path_creates_missing_parents(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // End-to-end: resolve_write_path accepts a missing parent chain, creates
        // it and the file becomes writable/readable.
        let temp_dir = TempDir::new()?;
        let working_dir = temp_dir.path();

        let resolved = resolve_write_path("out/sub.txt", working_dir).await?;
        tokio::fs::write(&resolved, "hello td3").await?;
        assert_eq!(tokio::fs::read_to_string(&resolved).await?, "hello td3");
        assert_eq!(
            std::fs::read_to_string(working_dir.join("out").join("sub.txt"))?,
            "hello td3"
        );
        Ok(())
    }

    #[tokio::test]
    async fn test_resolve_write_path_rejects_escape() {
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();

        assert!(resolve_write_path("../evil.txt", working_dir)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn test_resolve_read_path_relative_only_at_cwd_not_found() {
        // B2 diff set: a relative path that exists only under the process CWD
        // (the crate root, where Cargo.toml exists) is no longer readable --
        // the read face anchors relative paths at `working_dir`, so such an
        // input reports not-found instead of returning the CWD-side file.
        if !Path::new("Cargo.toml").exists() {
            return; // Test CWD is normally the crate root.
        }
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();

        let err = resolve_read_path("Cargo.toml", working_dir)
            .await
            .expect_err("a CWD-only relative path must no longer resolve");
        assert!(err.contains("does not exist"), "unexpected error: {}", err);
    }

    #[tokio::test]
    async fn test_resolve_read_path_relative_prefers_working_dir() {
        // B2: with the same relative name present under both the CWD and the
        // working directory, the read face resolves to the working-dir copy.
        if !Path::new("Cargo.toml").exists() {
            return; // Test CWD is normally the crate root.
        }
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();
        let canonical_working = working_dir.canonicalize().unwrap();
        fs::write(working_dir.join("Cargo.toml"), "wd copy").unwrap();

        let resolved = resolve_read_path("Cargo.toml", working_dir)
            .await
            .expect("the working-dir copy must be readable");
        assert!(resolved.starts_with(&canonical_working));
        assert_eq!(fs::read_to_string(&resolved).unwrap(), "wd copy");
    }

    #[test]
    fn test_resolve_path_absolute_unchanged() {
        // B2 note: the absolute branch is literally unchanged -- an existing
        // absolute path canonicalizes, a missing one keeps its literal form,
        // and neither consults the working directory (a broken working_dir
        // argument must not affect absolute inputs).
        let temp_dir = TempDir::new().unwrap();
        let working_dir = temp_dir.path();
        let broken_working = working_dir.join("missing_dir");

        let existing = working_dir.join("abs.txt");
        fs::write(&existing, "abs").unwrap();
        let canonical_working = working_dir.canonicalize().unwrap();
        assert_eq!(
            resolve_path(&existing, &broken_working).unwrap(),
            canonical_working.join("abs.txt")
        );

        let missing = working_dir.join("missing.txt");
        assert_eq!(resolve_path(&missing, &broken_working).unwrap(), missing);
    }
}

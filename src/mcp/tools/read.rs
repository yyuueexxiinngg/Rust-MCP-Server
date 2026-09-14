use crate::tool_err;
use crate::utils::file_utils::{
    check_file_size, format_file_size, get_file_extension, is_probably_text_file, is_text_file,
    read_file_tail, read_file_with_options, read_text_or_nul_error, resolve_read_path,
    strip_unc_prefix, truncate_line_content, ReadFileOutput, TextEncoding, MAX_LINE_RENDER_CHARS,
    MAX_READ_FILE_SIZE,
};
use crate::utils::image_utils::{
    get_image_dimensions, get_image_dimensions_from_bytes, get_image_mime_type,
    normalize_to_provider_mime, MEDIA_IMAGE_MAX_BYTES,
};
use crate::utils::office_utils::{detect_office_format, OfficeFormat};
use base64::Engine;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;

const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico", "tiff", "tif",
];

/// Upper bound for negative `start_line` tail reads (abs value cap).
const TAIL_READ_MAX_LINES: usize = 500;

/// Default character budget for one text read (`max_chars` default).
const DEFAULT_MAX_CHARS: usize = 15_000;

/// Hard cap for `max_chars` requests (Kimi Code parity; larger requests are
/// truncated to this value and the footer says so).
const MAX_CHARS_LIMIT: usize = 500_000;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReadParams {
    /// The file path to read. Required unless `paths` is used for batch mode:
    /// the schema marks it optional (serde default) so a batch-only call can
    /// omit it; `file_read` rejects a call that provides neither.
    #[serde(default)]
    #[schemars(
        description = "The file path to read. Supports text files and images. Required unless 'paths' is used for batch mode."
    )]
    pub path: String,

    #[schemars(
        description = "Reading mode. Default: auto.\n- auto: auto-detect text or image\n- text: force plain text with line numbers/offset\n- media: return base64 image content for vision models. BMP/TIFF/ICO are auto-converted to PNG when decodable; SVG/AVIF/HEIC return conversion guidance instead of an image; single images over 8 MB are rejected with guidance"
    )]
    pub mode: Option<String>,

    #[schemars(
        description = "Starting line number, 1-based (1 = first line, default: 1). Negative values read from the end of the file (e.g. -100 reads the last 100 lines, abs value capped at 500); negative values cannot be combined with end_line or offset_chars. 0 is invalid (line numbers are 1-based)."
    )]
    pub start_line: Option<isize>,
    #[schemars(
        description = "Ending line number, 1-based and INCLUSIVE (the end line is included in the output; default: 500). Must be >= start_line."
    )]
    pub end_line: Option<usize>,
    #[schemars(description = "Character offset to start reading from (alternative to start_line)")]
    pub offset_chars: Option<usize>,
    #[schemars(
        description = "Zero-based character offset within the first displayed line (forward reads only). Use it to continue a line that the truncated-lines footer reports as cut; cannot be combined with a negative start_line or offset_chars."
    )]
    pub column_offset: Option<usize>,
    #[schemars(description = "Maximum characters to return (default: 15000, max: 500000)")]
    pub max_chars: Option<usize>,
    #[schemars(description = "Show line numbers in output (default: true)")]
    pub line_numbers: Option<bool>,
    #[schemars(
        description = "Line number to highlight (1-based; equals the displayed line number)"
    )]
    pub highlight_line: Option<usize>,
    #[schemars(
        description = "Output format for text mode: \"text\" (default) renders plain text with footer hints; \"json\" returns the legacy pretty-JSON structure (compat fallback). Not applicable to media mode (ignored)."
    )]
    pub output_format: Option<String>,

    #[schemars(description = "Batch mode: list of file paths to read concurrently.")]
    pub paths: Option<Vec<ReadItem>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReadItem {
    #[schemars(description = "The file path to read")]
    pub path: String,
    #[schemars(description = "Reading mode (same options as ReadParams.mode)")]
    pub mode: Option<String>,
    #[schemars(
        description = "Starting line number, 1-based (1 = first line, default: 1). Negative values read from the end of the file (abs value capped at 500); negative values cannot be combined with end_line or offset_chars. 0 is invalid (line numbers are 1-based)."
    )]
    pub start_line: Option<isize>,
    #[schemars(
        description = "Ending line number, 1-based and INCLUSIVE (default: 500). Must be >= start_line."
    )]
    pub end_line: Option<usize>,
    #[schemars(description = "Character offset to start reading from (alternative to start_line)")]
    pub offset_chars: Option<usize>,
    #[schemars(
        description = "Zero-based character offset within the first displayed line (forward reads only). Use it to continue a line that the truncated-lines footer reports as cut; cannot be combined with a negative start_line or offset_chars."
    )]
    pub column_offset: Option<usize>,
    #[schemars(description = "Maximum characters to return (default: 15000, max: 500000)")]
    pub max_chars: Option<usize>,
    #[schemars(description = "Show line numbers in output (default: true)")]
    pub line_numbers: Option<bool>,
    #[schemars(
        description = "Line number to highlight (1-based; equals the displayed line number)"
    )]
    pub highlight_line: Option<usize>,
    #[schemars(
        description = "Output format for text mode: \"text\" (default) renders plain text; \"json\" returns the legacy pretty-JSON structure. Not applicable to media mode (ignored)."
    )]
    pub output_format: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct ReadResult {
    pub(crate) path: String,
    pub(crate) success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) lines_displayed: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) total_lines: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) truncated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) page_count: Option<usize>,
    /// PDF text reads that were narrowed to one page (`page_index`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) page_index: Option<usize>,
}

/// Rendered output of a single Read call.
enum ReadSingleOutput {
    /// Flat plain-text rendering (text mode, `output_format="text"` default).
    Text(String),
    /// Structured content list (legacy JSON rendering, media or office modes).
    Contents(Vec<rmcp::model::ContentBlock>),
}

/// Validate `output_format`; returns true when the legacy JSON rendering is requested.
fn json_output_requested(output_format: Option<&str>) -> Result<bool, String> {
    match output_format {
        None => Ok(false),
        Some(f) if f.eq_ignore_ascii_case("text") => Ok(false),
        Some(f) if f.eq_ignore_ascii_case("json") => Ok(true),
        Some(other) => Err(format!(
            "Invalid output_format '{}': use \"text\" or \"json\"",
            other
        )),
    }
}

/// Render a ReadResult in the requested output form.
fn read_result_to_output(r: &ReadResult, json_output: bool) -> Result<ReadSingleOutput, String> {
    if json_output {
        let json = serde_json::to_string_pretty(r).map_err(|e| e.to_string())?;
        Ok(ReadSingleOutput::Contents(vec![
            rmcp::model::ContentBlock::text(json),
        ]))
    } else if !r.success {
        Ok(ReadSingleOutput::Text(format!(
            "Error: {}",
            r.error.as_deref().unwrap_or("unknown error")
        )))
    } else {
        Ok(ReadSingleOutput::Text(
            r.content.clone().unwrap_or_default(),
        ))
    }
}

fn flush_text_bundle(bundle: &mut String, out: &mut Vec<rmcp::model::ContentBlock>) {
    if !bundle.is_empty() {
        out.push(rmcp::model::ContentBlock::text(std::mem::take(bundle)));
    }
}

pub async fn file_read(
    params: Parameters<ReadParams>,
    working_dir: &Path,
) -> Result<CallToolResult, String> {
    let params = params.0;

    if let Some(ref paths) = params.paths {
        if !paths.is_empty() {
            const MAX_BATCH_FILES: usize = 10;
            if paths.len() > MAX_BATCH_FILES {
                return Err(format!(
                    "Batch read limit exceeded: requested {} files, maximum allowed is {}. Please read in smaller batches.",
                    paths.len(),
                    MAX_BATCH_FILES
                ));
            }
            let mut futures = Vec::new();
            let mut labels: Vec<String> = Vec::new();
            let mut json_flags: Vec<bool> = Vec::new();
            for item in paths {
                labels.push(item.path.clone());
                json_flags.push(json_output_requested(item.output_format.as_deref())?);
                futures.push(read_single(
                    &item.path,
                    item.mode.as_deref(),
                    item.start_line,
                    item.end_line,
                    item.offset_chars,
                    item.column_offset,
                    item.max_chars,
                    item.line_numbers,
                    item.highlight_line,
                    item.output_format.as_deref(),
                    working_dir,
                ));
            }
            let results = futures::future::join_all(futures).await;
            let mut out_contents: Vec<rmcp::model::ContentBlock> = Vec::new();
            let mut text_bundle = String::new();
            for ((label, json_flag), result) in labels.iter().zip(json_flags.iter()).zip(results) {
                match result {
                    Ok(ReadSingleOutput::Text(s)) => {
                        if !text_bundle.is_empty() {
                            text_bundle.push_str("\n\n");
                        }
                        text_bundle.push_str(&format!("=== {} ===\n{}", label, s));
                    }
                    Ok(ReadSingleOutput::Contents(contents)) => {
                        flush_text_bundle(&mut text_bundle, &mut out_contents);
                        out_contents.extend(contents);
                    }
                    Err(e) => {
                        if *json_flag {
                            flush_text_bundle(&mut text_bundle, &mut out_contents);
                            let partial = err_result("batch_item", e);
                            let json = serde_json::to_string_pretty(&partial).unwrap_or_default();
                            out_contents.push(rmcp::model::ContentBlock::text(json));
                        } else {
                            if !text_bundle.is_empty() {
                                text_bundle.push_str("\n\n");
                            }
                            text_bundle.push_str(&format!("=== {} ===\nError: {}", label, e));
                        }
                    }
                }
            }
            flush_text_bundle(&mut text_bundle, &mut out_contents);
            return Ok(CallToolResult::success(out_contents));
        }
    }

    // Validate output_format early; read_single re-validates internally
    json_output_requested(params.output_format.as_deref())?;
    // Batch mode is driven by `paths`; a single read needs a non-empty `path`
    // (the schema no longer requires it, so the check lives here).
    if params.path.is_empty() {
        return Err(
            "Missing 'path': pass 'path' for a single read or a non-empty 'paths' list for batch mode"
                .to_string(),
        );
    }
    let contents = read_single(
        &params.path,
        params.mode.as_deref(),
        params.start_line,
        params.end_line,
        params.offset_chars,
        params.column_offset,
        params.max_chars,
        params.line_numbers,
        params.highlight_line,
        params.output_format.as_deref(),
        working_dir,
    )
    .await?;

    match contents {
        ReadSingleOutput::Text(s) => Ok(CallToolResult::success(vec![
            rmcp::model::ContentBlock::text(s),
        ])),
        ReadSingleOutput::Contents(cs) => Ok(CallToolResult::success(cs)),
    }
}

#[allow(clippy::too_many_arguments)]
async fn read_single(
    path_str: &str,
    mode: Option<&str>,
    start_line: Option<isize>,
    end_line: Option<usize>,
    offset_chars: Option<usize>,
    column_offset: Option<usize>,
    max_chars: Option<usize>,
    line_numbers: Option<bool>,
    highlight_line: Option<usize>,
    output_format: Option<&str>,
    working_dir: &Path,
) -> Result<ReadSingleOutput, String> {
    let json_output = json_output_requested(output_format)?;
    tracing::info!(path = %path_str, mode = %mode.unwrap_or("auto"), "Reading file");
    let canonical_path = match resolve_read_path(path_str, working_dir).await {
        Ok(p) => p,
        Err(e) => return read_result_to_output(&err_result(path_str, e), json_output),
    };

    if !canonical_path.is_file() {
        return read_result_to_output(
            &err_result(path_str, format!("Path '{}' is not a file", path_str)),
            json_output,
        );
    }

    let path_ref: &Path = &canonical_path;
    let ext = get_file_extension(path_ref).unwrap_or_default();
    let mode = mode.unwrap_or("auto");

    let is_img = IMAGE_EXTENSIONS.contains(&ext.as_str());

    // --- mode: media ---
    if mode == "media" || (mode == "auto" && is_img) {
        return read_media_mode(path_ref, path_str)
            .await
            .map(ReadSingleOutput::Contents);
    }

    // --- mode: text ---
    if mode == "text" {
        return read_text_mode(
            path_ref,
            path_str,
            start_line,
            end_line,
            offset_chars,
            column_offset,
            max_chars,
            line_numbers,
            highlight_line,
            json_output,
        )
        .await;
    }

    // --- Office documents moved to the Office tool (D-17) ---
    let office_fmt = detect_office_format(&ext);
    if let Some((file_type, label)) = office_family(office_fmt) {
        return read_result_to_output(
            &err_result(
                path_str,
                format!(
                    "'{}' is a {} document. Office operations moved to the Office tool (v0.5+): \
                     call Office with operation=\"read\", file_type=\"{}\".",
                    path_str, label, file_type
                ),
            ),
            json_output,
        );
    }

    // --- Fallback: text ---
    if is_text_file(path_ref) || is_probably_text_file(path_ref) {
        if let Err(e) = check_file_size(path_ref).await {
            return read_result_to_output(&err_result(path_str, e), json_output);
        }
        return read_text_mode(
            path_ref,
            path_str,
            start_line,
            end_line,
            offset_chars,
            column_offset,
            max_chars,
            line_numbers,
            highlight_line,
            json_output,
        )
        .await;
    }

    read_result_to_output(
        &err_result(
            path_str,
            format!(
                "Cannot read '{}': the extension is not recognized and the content does not look like UTF-8 text (binary or unsupported encoding). Convert it to UTF-8 (e.g. `iconv -f GBK -t UTF-8`) and retry, or use mode=\"media\" for images.",
                path_str
            ),
        ),
        json_output,
    )
}

/// Map an office extension to `(Office.file_type, display label)` for the
/// migration redirect. `OfficeFormat::Unknown` yields `None`.
fn office_family(fmt: OfficeFormat) -> Option<(&'static str, &'static str)> {
    match fmt {
        OfficeFormat::Doc => Some(("docx", "DOC")),
        OfficeFormat::Docx => Some(("docx", "DOCX")),
        OfficeFormat::Ppt => Some(("pptx", "PPT")),
        OfficeFormat::Pptx => Some(("pptx", "PPTX")),
        OfficeFormat::Xls => Some(("xlsx", "XLS")),
        OfficeFormat::Xlsx => Some(("xlsx", "XLSX")),
        OfficeFormat::Pdf => Some(("pdf", "PDF")),
        OfficeFormat::Ipynb => Some(("ipynb", "IPYNB")),
        OfficeFormat::Unknown => None,
    }
}

// ---- Mode handlers ----

async fn read_media_mode(
    path_ref: &Path,
    original_path: &str,
) -> Result<Vec<rmcp::model::ContentBlock>, String> {
    tracing::info!(path = %path_ref.display(), mode = "media", "Processing media file");
    check_file_size(path_ref).await?;
    let mime = get_image_mime_type(path_ref).to_string();
    let path_buf = path_ref.to_path_buf();
    let dims = tokio::task::spawn_blocking(move || get_image_dimensions(&path_buf))
        .await
        .unwrap_or(None);
    let meta = tokio::fs::metadata(path_ref).await;
    let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let filename = path_ref
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "unknown".to_string());

    // D2: reject oversized images before reading/decoding them — a client
    // would silently drop an image part above its 10 MB limit, so turn the
    // failure into model-visible guidance instead.
    if size_bytes > MEDIA_IMAGE_MAX_BYTES {
        return Ok(vec![rmcp::model::ContentBlock::text(format!(
            "Image '{}' is {}, exceeding the {} single-image delivery limit used by mainstream \
             vision clients (they drop image parts above 10 MB). Resize or compress it first, \
             then retry mode=\"media\".",
            strip_unc_prefix(&path_ref.to_string_lossy()),
            format_file_size(size_bytes),
            format_file_size(MEDIA_IMAGE_MAX_BYTES),
        ))]);
    }

    let data = tokio::fs::read(path_ref)
        .await
        .map_err(|e| tool_err!(format!("read file '{}'", original_path), e))?;

    // D1: normalize to a provider-accepted format; on failure emit the
    // actionable guidance instead of an image block the client would discard.
    // D-I: the full decode/re-encode runs on the blocking pool, never on the
    // async runtime. The closure owns the data snapshot, so nothing borrowed
    // or locked crosses the await.
    let mime_for_norm = mime.clone();
    let path_for_norm = path_ref.to_path_buf();
    let normalized = tokio::task::spawn_blocking(move || {
        normalize_to_provider_mime(&data, &mime_for_norm, &path_for_norm).map(|(bytes, mime)| {
            let converted = bytes != data;
            (bytes, mime, converted)
        })
    })
    .await
    .unwrap_or_else(|e| Err(format!("Task error: {}", e)));
    let (bytes, delivered_mime, converted) = match normalized {
        Ok(v) => v,
        Err(e) => return Ok(vec![rmcp::model::ContentBlock::text(e)]),
    };
    let converted_from = if converted { Some(mime) } else { None };
    let dims = get_image_dimensions_from_bytes(&bytes).or(dims);

    let base64_data = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());

    let mut meta = serde_json::json!({
        "path": canonical_display,
        "filename": filename,
        "mime_type": delivered_mime.clone(),
        "delivered_format": delivered_mime.clone(),
        "size_bytes": size_bytes,
        "width": dims.map(|d| d.0),
        "height": dims.map(|d| d.1),
        "hint": "If this agent's model cannot display images, switch to a vision-capable model or request text output",
    });
    if let Some(orig) = converted_from {
        meta["converted_from"] = serde_json::json!(orig);
    }

    Ok(vec![
        rmcp::model::ContentBlock::image(base64_data, delivered_mime),
        rmcp::model::ContentBlock::text(meta.to_string()),
    ])
}

#[allow(clippy::too_many_arguments)]
async fn read_text_mode(
    path_ref: &Path,
    original_path: &str,
    start_line: Option<isize>,
    end_line: Option<usize>,
    offset_chars: Option<usize>,
    column_offset: Option<usize>,
    max_chars: Option<usize>,
    line_numbers: Option<bool>,
    highlight_line: Option<usize>,
    json_output: bool,
) -> Result<ReadSingleOutput, String> {
    tracing::info!(path = %path_ref.display(), mode = "text", "Reading text file");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    let requested_max_chars = max_chars.unwrap_or(DEFAULT_MAX_CHARS);
    let max_chars = requested_max_chars.min(MAX_CHARS_LIMIT);
    let line_numbers = line_numbers.unwrap_or(true);
    let is_text = is_text_file(path_ref);

    let err_read_result = |msg: String| ReadResult {
        path: canonical_display.clone(),
        success: false,
        error: Some(msg),
        content: None,
        lines_displayed: None,
        total_lines: None,
        truncated: None,
        format: Some("text".to_string()),
        page_count: None,
        page_index: None,
    };

    // --- parameter validation (1-based line semantics) ---
    if let Some(sl) = start_line {
        if sl == 0 {
            return read_result_to_output(
                &err_read_result(
                    "start_line is 1-based; use 1 for the first line (negative reads from the end)"
                        .to_string(),
                ),
                json_output,
            );
        }
        if sl < 0 && (end_line.is_some() || offset_chars.is_some()) {
            return read_result_to_output(
                &err_read_result(
                    "negative start_line cannot combine with end_line or offset_chars".to_string(),
                ),
                json_output,
            );
        }
    }
    if offset_chars.is_none() {
        if let (Some(sl), Some(el)) = (start_line, end_line) {
            if sl >= 1 && el < sl as usize {
                return read_result_to_output(
                    &err_read_result("end_line must be >= start_line".to_string()),
                    json_output,
                );
            }
        }
    }

    // --- column_offset validation (forward reads only) ---
    if column_offset.is_some() {
        if matches!(start_line, Some(sl) if sl < 0) {
            return read_result_to_output(
                &err_read_result(
                    "column_offset is only supported for forward reads (start_line must be >= 1)"
                        .to_string(),
                ),
                json_output,
            );
        }
        if offset_chars.is_some() {
            return read_result_to_output(
                &err_read_result("column_offset cannot be combined with offset_chars".to_string()),
                json_output,
            );
        }
    }

    let result = if let Some(offset) = offset_chars {
        if let Ok(meta) = tokio::fs::metadata(path_ref).await {
            if meta.len() > MAX_READ_FILE_SIZE {
                return read_result_to_output(
                    &err_read_result(format!(
                        "File too large ({}) for the {}-byte read limit. Use Bash (e.g. head/sed) to read part of it, or process it with a script.",
                        format_file_size(meta.len()),
                        format_file_size(MAX_READ_FILE_SIZE)
                    )),
                    json_output,
                );
            }
        }
        let (raw_content, encoding, lossy_decoding) = match read_text_or_nul_error(path_ref).await {
            Ok(v) => v,
            Err(e) => {
                let msg = if !is_text {
                    format!(
                        "File '{}' appears to be binary and cannot be read as text: {}",
                        original_path, e
                    )
                } else {
                    e
                };
                return read_result_to_output(&err_read_result(msg), json_output);
            }
        };

        // Normalize line endings so \r\n and \r are treated as \n for consistent offset/line math
        let file_content = raw_content.replace("\r\n", "\n").replace('\r', "\n");

        let total_chars = file_content.chars().count();
        let offset = offset.min(total_chars);
        let slice: String = file_content.chars().skip(offset).collect();

        let total_lines = file_content.lines().count();

        let prefix: String = file_content.chars().take(offset).collect();
        let line_count = prefix.lines().count();
        // 1-based number of the first displayed line
        let computed_start_line = if prefix.ends_with('\n') {
            line_count + 1
        } else {
            line_count.max(1)
        };

        let mut content = String::new();
        let mut chars_count = 0;
        let mut lines_included = 0;
        let mut truncated_val = false;
        let mut slice_char_pos = 0;
        let mut truncated_lines: Vec<usize> = Vec::new();
        let mut blocked_line: Option<(usize, usize)> = None;

        for (idx, line) in slice.lines().enumerate() {
            if idx > 0 {
                slice_char_pos += 1;
            }

            let line_num = computed_start_line + idx;
            let is_highlight = highlight_line == Some(line_num);
            let (line_text, line_cut) = truncate_line_content(line, MAX_LINE_RENDER_CHARS);
            let formatted = if line_numbers {
                if is_highlight {
                    format!(">>>{:4} | {}\n", line_num, line_text)
                } else {
                    format!("{:4} | {}\n", line_num, line_text)
                }
            } else if is_highlight {
                format!(">>> {}\n", line_text)
            } else {
                format!("{}\n", line_text)
            };

            if chars_count + formatted.len() > max_chars {
                truncated_val = true;
                if idx == 0 {
                    blocked_line = Some((line_num, line_text.chars().count()));
                }
                break;
            }
            // Register only lines actually rendered: a line cut by the budget
            // before rendering must not appear in the truncated-lines footer.
            if line_cut {
                truncated_lines.push(line_num);
            }
            chars_count += formatted.len();
            content.push_str(&formatted);
            lines_included += 1;
            slice_char_pos += line.chars().count();
        }
        if content.ends_with('\n') {
            content.pop();
        }

        let mut response = content;
        let zero_lines = lines_included == 0 && truncated_val;

        // Column at which the first displayed line's fragment starts: an
        // `offset_chars` landing mid-line means the fragment covers
        // [c0, c0 + MAX_LINE_RENDER_CHARS), so the continuation column is
        // c0 + MAX_LINE_RENDER_CHARS (S2 uses the same formula through
        // `line_fragment_end`).
        let first_line_column = prefix
            .rsplit('\n')
            .next()
            .map(|tail| tail.chars().count())
            .unwrap_or(0);
        let first_line_cut = truncated_lines.first() == Some(&computed_start_line);
        let fragment_end = if first_line_cut {
            first_line_column + MAX_LINE_RENDER_CHARS
        } else {
            MAX_LINE_RENDER_CHARS
        };

        if zero_lines {
            // The first candidate line alone exceeds the budget: the historical
            // start_line/offset_chars hints pointed back at that same line, so
            // emit explicit guidance instead of a looping hint.
            let (line_num, line_len) = blocked_line.unwrap_or((computed_start_line, 0));
            push_footer(
                &mut response,
                &format!(
                    "[Line {} ({} characters) does not fit in max_chars={}: raise max_chars (>= {}) or read the line in fragments with start_line={} column_offset=...]",
                    line_num, line_len, max_chars, line_len, line_num
                ),
            );
        } else if truncated_val {
            let next_start = if offset + slice_char_pos < total_chars {
                offset + slice_char_pos
            } else {
                offset + chars_count
            };
            let next_start_lines = computed_start_line + lines_included;
            let mut banner = format!(
                "[... Content truncated at {} characters. To continue, use ",
                max_chars
            );
            if first_line_cut {
                // Bind the column to the line it belongs to: `column_offset`
                // cannot be combined with `offset_chars`.
                banner.push_str(&format!(
                    "start_line={} column_offset={}, or offset_chars={}",
                    computed_start_line, fragment_end, next_start
                ));
            } else {
                banner.push_str(&format!(
                    "start_line={} or offset_chars={}",
                    next_start_lines, next_start
                ));
            }
            banner.push_str(" ...]");
            push_footer(&mut response, &banner);
        }

        let has_more = offset + slice_char_pos < total_chars;
        let hint = if has_more && !zero_lines {
            let hint_start_lines = computed_start_line + lines_included;
            let hint_offset = offset + slice_char_pos;
            Some(format!(
                "hint: start_line={} end_line={} or offset_chars={}",
                hint_start_lines,
                hint_start_lines + TAIL_READ_MAX_LINES - 1,
                hint_offset
            ))
        } else {
            None
        };
        push_footer(
            &mut response,
            &region_status_line(
                total_lines,
                computed_start_line,
                lines_included,
                max_chars,
                truncated_val,
                hint,
            ),
        );
        if !truncated_lines.is_empty() {
            push_footer(
                &mut response,
                &format!(
                    "[Lines {} were truncated (max {} characters per line)]\n[Continue line {} with column_offset={}]",
                    truncated_lines
                        .iter()
                        .map(|n| n.to_string())
                        .collect::<Vec<_>>()
                        .join(", "),
                    MAX_LINE_RENDER_CHARS,
                    truncated_lines[0],
                    fragment_end
                ),
            );
        }
        for note in [
            encoding_note(encoding, lossy_decoding),
            max_chars_cap_note(requested_max_chars, max_chars),
        ] {
            if !note.is_empty() {
                push_footer(&mut response, &note);
            }
        }

        ReadResult {
            path: canonical_display,
            success: true,
            error: None,
            content: Some(response),
            lines_displayed: Some(lines_included),
            total_lines: Some(total_lines),
            truncated: Some(truncated_val),
            format: Some("text".to_string()),
            page_count: None,
            page_index: None,
        }
    } else if matches!(start_line, Some(sl) if sl < 0) {
        // Tail read: negative start_line counts back from the end of the file
        let last_n = start_line
            .unwrap_or(-1)
            .unsigned_abs()
            .min(TAIL_READ_MAX_LINES);
        match read_file_tail(path_ref, last_n, max_chars, line_numbers).await {
            Ok(region) => compose_region_result(
                canonical_display,
                &region,
                highlight_line,
                line_numbers,
                max_chars,
                requested_max_chars,
            ),
            Err(e) => {
                let msg = if !is_text {
                    format!(
                        "File '{}' appears to be binary and cannot be read as text: {}",
                        original_path, e
                    )
                } else {
                    e
                };
                err_read_result(msg)
            }
        }
    } else {
        let start = start_line.map(|v| v as usize).unwrap_or(1);
        let end = end_line.unwrap_or(500);
        let column = column_offset.unwrap_or(0);
        match read_file_with_options(path_ref, start, end, max_chars, line_numbers, column).await {
            Ok(region) => compose_region_result(
                canonical_display,
                &region,
                highlight_line,
                line_numbers,
                max_chars,
                requested_max_chars,
            ),
            Err(e) => {
                let msg = if !is_text {
                    format!(
                        "File '{}' appears to be binary and cannot be read as text: {}",
                        original_path, e
                    )
                } else {
                    e
                };
                err_read_result(msg)
            }
        }
    };

    read_result_to_output(&result, json_output)
}

/// Highlight one displayed line (1-based) inside a rendered region.
fn apply_highlight(
    content: &str,
    highlight_line: Option<usize>,
    region: &ReadFileOutput,
    line_numbers: bool,
) -> String {
    let Some(hl) = highlight_line else {
        return content.to_string();
    };
    if hl < region.first_line_number || hl >= region.first_line_number + region.lines_included {
        return content.to_string();
    }
    let hl_idx = hl - region.first_line_number;
    let lines: Vec<&str> = content.lines().collect();
    let mut new_lines = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        if idx == hl_idx {
            if line_numbers {
                // Detect existing "NNNN | " or ">>>NNN | " prefix
                if let Some(pipe_pos) = line.find(" | ") {
                    if pipe_pos <= 6 {
                        new_lines.push(format!(">>>{}", line));
                        continue;
                    }
                }
                new_lines.push(format!(">>> {}", line));
            } else {
                new_lines.push(format!(">>> {}", line));
            }
        } else {
            new_lines.push(line.to_string());
        }
    }
    new_lines.join("\n")
}

/// Compose the response body for a region read (start_line or tail path):
/// highlight, truncation banner, always-on status line, per-line truncation
/// note (with its `column_offset` continuation) and the encoding notes.
fn compose_region_result(
    canonical_display: String,
    region: &ReadFileOutput,
    highlight_line: Option<usize>,
    line_numbers: bool,
    max_chars: usize,
    requested_max_chars: usize,
) -> ReadResult {
    let mut content = apply_highlight(&region.text, highlight_line, region, line_numbers);
    let zero_lines = region.lines_included == 0 && region.truncated;

    if zero_lines {
        // The first candidate line alone exceeds the budget: the historical
        // `hint: start_line=…` pointed back at that same line (loop), so emit
        // explicit guidance instead.
        let (line_num, line_len) = region.blocked_line.unwrap_or((region.first_line_number, 0));
        push_footer(
            &mut content,
            &format!(
                "[Line {} ({} characters) does not fit in max_chars={}: raise max_chars (>= {}) or read the line in fragments with start_line={} column_offset=...]",
                line_num, line_len, max_chars, line_len, line_num
            ),
        );
    } else if region.truncated {
        let next_start = region.first_line_number + region.lines_included;
        let mut banner = format!(
            "[... Content truncated at {} characters. To continue, use start_line={}",
            max_chars, next_start
        );
        if region.truncated_lines.first() == Some(&region.first_line_number) {
            if let Some(fragment_end) = region.line_fragment_end {
                banner.push_str(&format!(" column_offset={}", fragment_end));
            }
        }
        banner.push_str(" ...]");
        push_footer(&mut content, &banner);
    }

    let hint = if !zero_lines
        && (region.truncated
            || region.first_line_number + region.lines_included - 1 < region.total_lines)
    {
        let hint_start = region.first_line_number + region.lines_included;
        Some(format!(
            "hint: start_line={} end_line={}",
            hint_start,
            hint_start + TAIL_READ_MAX_LINES - 1
        ))
    } else {
        None
    };
    push_footer(
        &mut content,
        &region_status_line(
            region.total_lines,
            region.first_line_number,
            region.lines_included,
            max_chars,
            region.truncated,
            hint,
        ),
    );

    if !region.truncated_lines.is_empty() {
        let mut note = format!(
            "[Lines {} were truncated (max {} characters per line)]",
            region
                .truncated_lines
                .iter()
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join(", "),
            MAX_LINE_RENDER_CHARS
        );
        if let Some(fragment_end) = region.line_fragment_end {
            note.push_str(&format!(
                "\n[Continue line {} with column_offset={}]",
                region.truncated_lines[0], fragment_end
            ));
        }
        push_footer(&mut content, &note);
    }

    for note in [
        encoding_note(region.encoding, region.lossy_decoding),
        max_chars_cap_note(requested_max_chars, max_chars),
    ] {
        if !note.is_empty() {
            push_footer(&mut content, &note);
        }
    }

    ReadResult {
        path: canonical_display,
        success: true,
        error: None,
        content: Some(content),
        lines_displayed: Some(region.lines_included),
        total_lines: Some(region.total_lines),
        truncated: Some(region.truncated),
        format: Some("text".to_string()),
        page_count: None,
        page_index: None,
    }
}

/// Append one footer block, separated from existing content by a blank line.
fn push_footer(out: &mut String, block: &str) {
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(block);
}

/// Always-on status line for a rendered region (§2.3 C2 4c).
///
/// A whole-file read reports `[Read: lines 1-N of N, max_chars=…, end of file]`;
/// every other shape keeps the historical `[File info: …]` line, carries the
/// caller's hint when more lines remain, and names the end-of-file state.
fn region_status_line(
    total_lines: usize,
    first_line_number: usize,
    lines_included: usize,
    max_chars: usize,
    truncated: bool,
    hint: Option<String>,
) -> String {
    if lines_included > 0 && first_line_number == 1 && !truncated && lines_included == total_lines {
        return format!(
            "[Read: lines 1-{} of {}, max_chars={}, end of file]",
            total_lines, total_lines, max_chars
        );
    }
    let last_displayed = if lines_included == 0 {
        first_line_number.saturating_sub(1)
    } else {
        first_line_number + lines_included - 1
    };
    let end_of_file = !truncated && last_displayed >= total_lines;
    let mut line = format!(
        "[File info: total_lines={}, lines_displayed={}",
        total_lines, lines_included
    );
    if let Some(hint) = hint {
        line.push_str(", ");
        line.push_str(&hint);
    }
    line.push_str(if end_of_file {
        ", end of file]"
    } else {
        ", end of file: no]"
    });
    line
}

/// Encoding footer for a transcoded source encoding, plus the lossy warning.
/// Empty for plain UTF-8 without lossy decoding.
fn encoding_note(encoding: TextEncoding, lossy: bool) -> String {
    let mut note = String::new();
    if encoding != TextEncoding::Utf8 {
        note.push_str(&format!(
            "[Encoding: {} (transcoded to UTF-8 for display); Edit/Write expect UTF-8 — convert the file (e.g. iconv) before writing]",
            encoding.label()
        ));
    }
    if lossy {
        if !note.is_empty() {
            note.push('\n');
        }
        note.push_str("[Lossy UTF-16 decoding: malformed sequences were replaced with U+FFFD]");
    }
    note
}

/// Note for a `max_chars` request that was capped at [`MAX_CHARS_LIMIT`].
fn max_chars_cap_note(requested: usize, effective: usize) -> String {
    if requested > effective {
        format!(
            "[Requested max_chars={} was capped at the {}-character limit]",
            requested, effective
        )
    } else {
        String::new()
    }
}

// ---- Helpers ----

pub(crate) fn err_result(path_str: &str, error: String) -> ReadResult {
    ReadResult {
        path: path_str.to_string(),
        success: false,
        error: Some(error),
        content: None,
        lines_displayed: None,
        total_lines: None,
        truncated: None,
        format: None,
        page_count: None,
        page_index: None,
    }
}

pub(crate) fn text_result(path: String, text: String, format: &str) -> ReadResult {
    ReadResult {
        path,
        success: true,
        error: None,
        content: Some(text),
        lines_displayed: None,
        total_lines: None,
        truncated: None,
        format: Some(format.to_string()),
        page_count: None,
        page_index: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::file_utils::detect_text_encoding;
    use std::fs;
    use tempfile::TempDir;

    #[tokio::test]
    async fn test_file_read() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "Line 1\nLine 2\nLine 3").unwrap();

        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: Some(1),
            end_line: Some(2),
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: Some(true),
            highlight_line: None,
            output_format: None,
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());

        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                assert!(text.text.contains("Line 1"));
                assert!(text.text.contains("Line 2"));
                assert!(!text.text.contains("Line 3"));
                assert!(text.text.contains("total_lines=3"));
            }
        }
    }

    #[tokio::test]
    async fn test_file_read_unknown_extension_sniffed_as_text() {
        // P2-6: identical bytes with an unknown/no extension must read as text.
        let temp_dir = TempDir::new().unwrap();
        let dat_path = temp_dir.path().join("plain.dat");
        fs::write(&dat_path, "Line A\nLine B\nLine C").unwrap();
        let noext_path = temp_dir.path().join("hosts-copy-noext");
        fs::write(&noext_path, "Line D\nLine E\nLine F").unwrap();

        for (path, first, second, third) in [
            (&dat_path, "   1 | Line A", "   2 | Line B", "Line C"),
            (&noext_path, "   1 | Line D", "   2 | Line E", "Line F"),
        ] {
            let params = ReadParams {
                path: path.to_string_lossy().to_string(),
                mode: None, // auto
                start_line: None,
                end_line: Some(2),
                offset_chars: None,
                column_offset: None,
                max_chars: None,
                line_numbers: Some(true),
                highlight_line: None,
                output_format: None,
                paths: None,
            };

            let result = file_read(Parameters(params), temp_dir.path()).await;
            assert!(result.is_ok(), "path: {}", path.display());
            if let Ok(ref call_result) = result {
                if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                    assert!(text.text.contains(first), "got: {}", text.text);
                    assert!(text.text.contains(second), "got: {}", text.text);
                    assert!(!text.text.contains(third), "got: {}", text.text);
                    assert!(text.text.contains("total_lines=3"), "got: {}", text.text);
                } else {
                    panic!("expected text content for {}", path.display());
                }
            }
        }
    }

    #[tokio::test]
    async fn test_file_read_binary_unknown_extension_message() {
        let temp_dir = TempDir::new().unwrap();
        let bin_path = temp_dir.path().join("payload.dat");
        fs::write(&bin_path, [0x00u8, 0x01, 0x02, 0xFF]).unwrap();

        let params = ReadParams {
            path: bin_path.to_string_lossy().to_string(),
            mode: None, // auto
            start_line: None,
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: None,
            highlight_line: None,
            output_format: None,
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());

        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                assert!(
                    text.text.contains("does not look like UTF-8 text"),
                    "got: {}",
                    text.text
                );
                assert!(
                    !text.text.contains("use mode=\"text\" to force a text read"),
                    "the mode=text advice is not actionable: {}",
                    text.text
                );
                assert!(text.text.contains("mode=\"media\""), "got: {}", text.text);
            }
        }
    }

    #[tokio::test]
    async fn test_file_read_forced_text_mode_not_regressed() {
        // mode="text" must keep bypassing the sniff and still attempt the read.
        let temp_dir = TempDir::new().unwrap();
        let useful_path = temp_dir.path().join("useful-noext");
        fs::write(&useful_path, "forced read works").unwrap();
        let bin_path = temp_dir.path().join("payload.dat");
        fs::write(&bin_path, [0x00u8, 0x01, 0xFF]).unwrap();

        let ok_params = ReadParams {
            path: useful_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: None,
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: Some(true),
            highlight_line: None,
            output_format: None,
            paths: None,
        };
        let result = file_read(Parameters(ok_params), temp_dir.path()).await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                assert!(
                    text.text.contains("forced read works"),
                    "got: {}",
                    text.text
                );
            }
        }

        let bin_params = ReadParams {
            path: bin_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: None,
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: None,
            highlight_line: None,
            output_format: None,
            paths: None,
        };
        let result = file_read(Parameters(bin_params), temp_dir.path()).await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                assert!(
                    text.text.contains("appears to be binary"),
                    "got: {}",
                    text.text
                );
            }
        }
    }

    #[tokio::test]
    async fn test_file_read_highlight() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "Line 1\nLine 2\nLine 3").unwrap();

        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: Some(1),
            end_line: Some(10),
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: Some(true),
            highlight_line: Some(3),
            output_format: None,
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());

        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                // highlight_line is 1-based and equals the displayed line number
                assert!(text.text.contains(">>>   3 | Line 3"), "got: {}", text.text);
            }
        }
    }

    #[tokio::test]
    async fn test_file_read_not_found() {
        let temp_dir = TempDir::new().unwrap();
        let params = ReadParams {
            path: "/nonexistent/file.txt".to_string(),
            mode: None,
            start_line: None,
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: None,
            highlight_line: None,
            output_format: Some("json".to_string()),
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());

        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                // Legacy JSON structure preserved via explicit output_format="json"
                assert!(text.text.contains("\"success\": false"));
            }
        }
    }

    #[tokio::test]
    async fn test_file_read_not_found_text_form() {
        let temp_dir = TempDir::new().unwrap();
        let params = ReadParams {
            path: "/nonexistent/file.txt".to_string(),
            mode: None,
            start_line: None,
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: None,
            highlight_line: None,
            output_format: None,
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());

        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                // Default text form: single-line "Error: <msg>"
                assert!(text.text.starts_with("Error: "), "got: {}", text.text);
                assert!(text.text.contains("does not exist"));
                assert!(!text.text.contains("\"success\""));
            }
        }
    }

    #[tokio::test]
    async fn test_file_read_offset_chars() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "Hello\nWorld\nFoo").unwrap();

        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: None,
            end_line: None,
            offset_chars: Some(6),
            column_offset: None,
            max_chars: None,
            line_numbers: Some(true),
            highlight_line: None,
            output_format: None,
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                assert!(text.text.contains("World"));
                assert!(!text.text.contains("Hello"));
                // offset path line numbers are 1-based too (World is line 2)
                assert!(text.text.contains("   2 | World"), "got: {}", text.text);
            }
        }
    }

    #[tokio::test]
    async fn test_file_read_multiple() {
        let temp_dir = TempDir::new().unwrap();
        let file1 = temp_dir.path().join("a.txt");
        let file2 = temp_dir.path().join("b.txt");
        fs::write(&file1, "File A").unwrap();
        fs::write(&file2, "File B\nLine 2").unwrap();

        let params = ReadParams {
            path: String::new(),
            mode: None,
            start_line: None,
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: None,
            highlight_line: None,
            output_format: None,
            paths: Some(vec![
                ReadItem {
                    path: file1.to_string_lossy().to_string(),
                    start_line: Some(1),
                    end_line: Some(10),
                    offset_chars: None,
                    column_offset: None,
                    max_chars: None,
                    line_numbers: Some(true),
                    highlight_line: None,
                    output_format: None,
                    mode: Some("text".to_string()),
                },
                ReadItem {
                    path: file2.to_string_lossy().to_string(),
                    start_line: Some(1),
                    end_line: Some(10),
                    offset_chars: None,
                    column_offset: None,
                    max_chars: None,
                    line_numbers: Some(true),
                    highlight_line: None,
                    output_format: None,
                    mode: Some("text".to_string()),
                },
            ]),
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());

        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                // Text-form batch: results joined with === path === separators
                assert!(text
                    .text
                    .contains(&format!("=== {} ===", file1.to_string_lossy())));
                assert!(text
                    .text
                    .contains(&format!("=== {} ===", file2.to_string_lossy())));
                assert!(text.text.contains("File A"));
                assert!(text.text.contains("File B"));
            } else {
                panic!("batch text output should be a single text content");
            }
        }
    }

    #[tokio::test]
    async fn test_file_read_media_mode() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.png");
        let png_data = [
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H',
            b'D', b'R', 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x10, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE,
        ];
        fs::write(&file_path, png_data).unwrap();

        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: None,
            start_line: None,
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: None,
            highlight_line: None,
            output_format: None,
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());

        if let Ok(ref call_result) = result {
            // First content should be the image
            assert!(
                call_result
                    .content
                    .first()
                    .and_then(|c| c.as_image())
                    .is_some(),
                "First item should be image content"
            );
            // Second content should be text metadata
            if let Some(text) = call_result.content.get(1).and_then(|c| c.as_text()) {
                assert!(text.text.contains("image/png"));
                assert!(text.text.contains("16"));
            }
        }
    }

    // ---- ⑤-5: media Agent compatibility (D1/D2/D3) ----

    fn tiny_bmp_bytes() -> Vec<u8> {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            2,
            2,
            image::Rgb([255, 0, 0]),
        ));
        let mut cursor = std::io::Cursor::new(Vec::new());
        img.write_to(&mut cursor, image::ImageFormat::Bmp).unwrap();
        cursor.into_inner()
    }

    fn media_params(path: &std::path::Path, mode: &str) -> ReadParams {
        ReadParams {
            path: path.to_string_lossy().to_string(),
            mode: Some(mode.to_string()),
            start_line: None,
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: None,
            highlight_line: None,
            output_format: None,
            paths: None,
        }
    }

    #[tokio::test]
    async fn test_file_read_media_bmp_converts_to_png() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.bmp");
        fs::write(&file_path, tiny_bmp_bytes()).unwrap();

        let result = file_read(
            Parameters(media_params(&file_path, "media")),
            temp_dir.path(),
        )
        .await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            let img = call_result
                .content
                .first()
                .and_then(|c| c.as_image())
                .expect("first item should be image content");
            assert_eq!(img.mime_type, "image/png");
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(&img.data)
                .expect("image data must be valid base64");
            assert!(
                image::load_from_memory(&decoded).is_ok(),
                "delivered bytes must be a decodable image"
            );
            let meta = call_result
                .content
                .get(1)
                .and_then(|c| c.as_text())
                .expect("meta text");
            assert!(
                meta.text.contains("\"delivered_format\":\"image/png\""),
                "got: {}",
                meta.text
            );
            assert!(
                meta.text.contains("\"converted_from\":\"image/bmp\""),
                "got: {}",
                meta.text
            );
            assert!(meta.text.contains("\"hint\""), "got: {}", meta.text);
        }
    }

    #[tokio::test]
    async fn test_file_read_media_svg_returns_guidance() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.svg");
        fs::write(
            &file_path,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"></svg>"#,
        )
        .unwrap();

        let result = file_read(
            Parameters(media_params(&file_path, "media")),
            temp_dir.path(),
        )
        .await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            assert_eq!(
                call_result.content.len(),
                1,
                "SVG must not produce an image block"
            );
            assert!(
                call_result
                    .content
                    .first()
                    .and_then(|c| c.as_image())
                    .is_none(),
                "no image block for SVG"
            );
            let text = call_result
                .content
                .first()
                .and_then(|c| c.as_text())
                .expect("guidance text");
            assert!(text.text.contains("SVG"), "got: {}", text.text);
            assert!(text.text.contains("mode=\"text\""), "got: {}", text.text);
        }
    }

    #[tokio::test]
    async fn test_file_read_media_oversized_rejected() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("huge.png");
        let file = fs::File::create(&file_path).unwrap();
        file.set_len(MEDIA_IMAGE_MAX_BYTES + 1).unwrap();
        drop(file);

        let result = file_read(
            Parameters(media_params(&file_path, "media")),
            temp_dir.path(),
        )
        .await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            assert_eq!(
                call_result.content.len(),
                1,
                "oversized image must degrade to a single guidance text block"
            );
            assert!(call_result
                .content
                .first()
                .and_then(|c| c.as_image())
                .is_none());
            let text = call_result
                .content
                .first()
                .and_then(|c| c.as_text())
                .expect("guidance text");
            assert!(
                text.text.contains("single-image delivery limit"),
                "got: {}",
                text.text
            );
            assert!(text.text.contains("8.00 MB"), "got: {}", text.text);
        }
    }

    // ---- ⑤-6 4a: office files redirect to the Office tool ----

    #[tokio::test]
    async fn test_file_read_office_file_redirects_to_office_tool() {
        let temp_dir = TempDir::new().unwrap();
        let docx_path = temp_dir.path().join("doc.docx");
        fs::write(&docx_path, b"interception happens before parsing").unwrap();
        let pdf_path = temp_dir.path().join("doc.pdf");
        fs::write(&pdf_path, b"interception happens before parsing").unwrap();

        // auto mode on a .docx
        let result = file_read(
            Parameters(media_params(&docx_path, "auto")),
            temp_dir.path(),
        )
        .await
        .unwrap();
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .expect("guidance text")
            .text
            .clone();
        assert!(text.contains("moved to the Office tool"), "got: {text}");
        assert!(text.contains("file_type=\"docx\""), "got: {text}");
        assert!(text.contains("DOCX"), "got: {text}");

        // legacy office mode on a .pdf
        let result = file_read(
            Parameters(media_params(&pdf_path, "pdf_images")),
            temp_dir.path(),
        )
        .await
        .unwrap();
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .expect("guidance text")
            .text
            .clone();
        assert!(text.contains("moved to the Office tool"), "got: {text}");
        assert!(text.contains("file_type=\"pdf\""), "got: {text}");
    }

    // ---- I-2: 1-based semantics ----

    #[tokio::test]
    async fn test_file_read_start_line_zero_error() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "Line 1\nLine 2").unwrap();

        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: Some(0),
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: None,
            highlight_line: None,
            output_format: None,
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                assert!(text.text.starts_with("Error: "), "got: {}", text.text);
                assert!(
                    text.text.contains("start_line is 1-based"),
                    "got: {}",
                    text.text
                );
                assert!(
                    text.text.contains("use 1 for the first line"),
                    "got: {}",
                    text.text
                );
            }
        }
    }

    #[tokio::test]
    async fn test_file_read_end_before_start_error() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "Line 1\nLine 2\nLine 3").unwrap();

        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: Some(5),
            end_line: Some(3),
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: None,
            highlight_line: None,
            output_format: None,
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                assert!(
                    text.text.contains("end_line must be >= start_line"),
                    "got: {}",
                    text.text
                );
            }
        }
    }

    #[tokio::test]
    async fn test_file_read_end_line_inclusive() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        let content: String = (1..=10).map(|i| format!("line{}\n", i)).collect();
        fs::write(&file_path, &content).unwrap();

        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: Some(2),
            end_line: Some(5),
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: Some(true),
            highlight_line: None,
            output_format: None,
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                // end_line=5 includes line 5
                assert!(text.text.contains("| line5"), "got: {}", text.text);
                assert!(!text.text.contains("| line6"), "got: {}", text.text);
                assert!(!text.text.contains("| line1\n"), "got: {}", text.text);
            }
        }
    }

    #[tokio::test]
    async fn test_file_read_line_numbers_default_true() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "Line 1\nLine 2").unwrap();

        // No line_numbers param: default true
        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: None,
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: None,
            highlight_line: None,
            output_format: None,
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                assert!(text.text.contains("   1 | Line 1"), "got: {}", text.text);
            }
        }

        // Explicit false restores bare lines
        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: None,
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: Some(false),
            highlight_line: None,
            output_format: None,
            paths: None,
        };
        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                assert!(!text.text.contains(" | "), "got: {}", text.text);
                assert!(text.text.contains("Line 1"));
            }
        }
    }

    #[tokio::test]
    async fn test_file_read_migration_equivalence() {
        // Old defaults (0, 500 exclusive) == new defaults (1, 500 inclusive)
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        let content: String = (1..=600).map(|i| format!("line{}\n", i)).collect();
        fs::write(&file_path, &content).unwrap();

        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: None,
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: Some(true),
            highlight_line: None,
            output_format: None,
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                assert!(
                    text.text.contains("   1 | line1"),
                    "got first lines: {}",
                    &text.text[..200.min(text.text.len())]
                );
                assert!(text.text.contains("| line500"), "got: {}", text.text);
                assert!(!text.text.contains("| line501"), "got: {}", text.text);
                assert!(text.text.contains("total_lines=600"));
            }
        }
    }

    // ---- A3: negative start_line (tail read) ----

    #[tokio::test]
    async fn test_file_read_negative_tail() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        let content: String = (1..=10).map(|i| format!("line{}\n", i)).collect();
        fs::write(&file_path, &content).unwrap();

        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: Some(-3),
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: Some(true),
            highlight_line: None,
            output_format: None,
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                // Last 3 lines with real 1-based numbers 8, 9, 10
                assert!(text.text.contains("   8 | line8"), "got: {}", text.text);
                assert!(text.text.contains("   9 | line9"), "got: {}", text.text);
                assert!(text.text.contains("  10 | line10"), "got: {}", text.text);
                assert!(!text.text.contains("| line7"), "got: {}", text.text);
                assert!(text.text.contains("total_lines=10"));
            }
        }
    }

    #[tokio::test]
    async fn test_file_read_negative_tail_larger_than_file() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        let content: String = (1..=10).map(|i| format!("line{}\n", i)).collect();
        fs::write(&file_path, &content).unwrap();

        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: Some(-500),
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: Some(true),
            highlight_line: None,
            output_format: None,
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                assert!(text.text.contains("   1 | line1"), "got: {}", text.text);
                assert!(text.text.contains("  10 | line10"), "got: {}", text.text);
            }
        }
    }

    #[tokio::test]
    async fn test_file_read_negative_conflicts() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "Line 1\nLine 2").unwrap();

        // Negative start_line + end_line
        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: Some(-3),
            end_line: Some(5),
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: None,
            highlight_line: None,
            output_format: None,
            paths: None,
        };
        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = &result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                assert!(
                    text.text.contains(
                        "negative start_line cannot combine with end_line or offset_chars"
                    ),
                    "got: {}",
                    text.text
                );
            }
        }

        // Negative start_line + offset_chars
        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: Some(-3),
            end_line: None,
            offset_chars: Some(4),
            column_offset: None,
            max_chars: None,
            line_numbers: None,
            highlight_line: None,
            output_format: None,
            paths: None,
        };
        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                assert!(
                    text.text.contains(
                        "negative start_line cannot combine with end_line or offset_chars"
                    ),
                    "got: {}",
                    text.text
                );
            }
        }
    }

    // ---- A2: per-line truncation ----

    #[tokio::test]
    async fn test_file_read_long_line_truncated() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("long.txt");
        let long_line = "x".repeat(3000);
        fs::write(&file_path, format!("short\n{}\nshort2\n", long_line)).unwrap();

        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: None,
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: Some(true),
            highlight_line: None,
            output_format: None,
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                assert!(
                    text.text.contains("..."),
                    "long line should be cut: {}",
                    text.text
                );
                assert!(
                    text.text.contains("were truncated"),
                    "footer missing: {}",
                    text.text
                );
                assert!(
                    text.text.contains("[Lines 2 were truncated"),
                    "got: {}",
                    text.text
                );
                // Normal lines are unaffected
                assert!(text.text.contains("| short2"));
            }
        }
    }

    #[tokio::test]
    async fn test_file_read_offset_path_long_line_truncated() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("long2.txt");
        let long_line = "y".repeat(3000);
        fs::write(&file_path, format!("{}\nshort2\n", long_line)).unwrap();

        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: None,
            end_line: None,
            offset_chars: Some(0),
            column_offset: None,
            max_chars: None,
            line_numbers: Some(true),
            highlight_line: None,
            output_format: None,
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                assert!(
                    text.text.contains("were truncated"),
                    "footer missing: {}",
                    text.text
                );
                assert!(
                    text.text.contains("[Lines 1 were truncated"),
                    "got: {}",
                    text.text
                );
            }
        }
    }

    #[tokio::test]
    async fn test_file_read_offset_budget_cut_long_line_no_truncated_footer() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("long3.txt");
        let long_line = "z".repeat(3000);
        fs::write(&file_path, format!("short\n{}\nshort2\n", long_line)).unwrap();

        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: None,
            end_line: None,
            offset_chars: Some(0),
            column_offset: None,
            max_chars: Some(100),
            line_numbers: Some(true),
            highlight_line: None,
            output_format: None,
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                // The overlong line was cut by the character budget before
                // rendering: no "[Lines ... were truncated]" footer may appear.
                assert!(
                    text.text
                        .contains("[... Content truncated at 100 characters"),
                    "budget banner missing: {}",
                    text.text
                );
                assert!(
                    !text.text.contains("were truncated"),
                    "budget-cut line must not be reported as truncated: {}",
                    text.text
                );
            }
        }
    }

    // ---- A4: NUL binary sniffing ----

    #[tokio::test]
    async fn test_file_read_nul_binary_error() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("nul.txt");
        fs::write(&file_path, b"abc\x00def\n").unwrap();

        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: None,
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: None,
            highlight_line: None,
            output_format: None,
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                assert!(text.text.starts_with("Error: "), "got: {}", text.text);
                assert!(
                    text.text.contains("not readable as UTF-8 text"),
                    "got: {}",
                    text.text
                );
                assert!(text.text.contains("mode=\"media\""), "got: {}", text.text);
                assert!(text.text.contains("Bash"), "got: {}", text.text);
            }
        }
    }

    // ---- I-1: output_format text default / json fallback ----

    #[tokio::test]
    async fn test_file_read_text_form_default() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "Line 1\nLine 2").unwrap();

        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: Some(1),
            end_line: Some(1),
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: None,
            highlight_line: None,
            output_format: None,
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            let text = call_result
                .content
                .first()
                .and_then(|c| c.as_text())
                .expect("text content");
            // Flat rendering: content + footers, no JSON envelope
            assert!(text.text.contains("   1 | Line 1"), "got: {}", text.text);
            // Partial read carries the file-info footer (real 1-based hint)
            assert!(
                text.text
                    .contains("[File info: total_lines=2, lines_displayed=1"),
                "got: {}",
                text.text
            );
            assert!(
                text.text.contains("hint: start_line=2"),
                "got: {}",
                text.text
            );
            assert!(!text.text.contains("\"success\""), "got: {}", text.text);
            assert!(!text.text.contains("\"content\""), "got: {}", text.text);
        }
    }

    #[tokio::test]
    async fn test_file_read_json_fallback() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "Line 1\nLine 2").unwrap();

        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: Some(1),
            end_line: Some(2),
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: Some(true),
            highlight_line: None,
            output_format: Some("json".to_string()),
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        if let Ok(ref call_result) = result {
            let text = call_result
                .content
                .first()
                .and_then(|c| c.as_text())
                .expect("json content");
            // Legacy pretty-JSON structure intact
            assert!(
                text.text.contains("\"success\": true"),
                "got: {}",
                text.text
            );
            assert!(
                text.text.contains("\"total_lines\": 2"),
                "got: {}",
                text.text
            );
            assert!(text.text.contains("Line 1"), "got: {}", text.text);
        }
    }

    #[tokio::test]
    async fn test_file_read_invalid_output_format() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "Line 1").unwrap();

        let params = ReadParams {
            path: file_path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: None,
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: None,
            highlight_line: None,
            output_format: Some("xml".to_string()),
            paths: None,
        };

        let result = file_read(Parameters(params), temp_dir.path()).await;
        assert!(result.is_err());
        if let Err(e) = result {
            assert!(e.contains("Invalid output_format"), "got: {}", e);
        }
    }

    // ---- C1/C2: column_offset, status line and the zero-line guidance ----

    /// Base `ReadParams` for the text-mode tests below (defaults + text mode).
    fn text_params(path: &std::path::Path) -> ReadParams {
        ReadParams {
            path: path.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: None,
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: Some(true),
            highlight_line: None,
            output_format: None,
            paths: None,
        }
    }

    async fn read_text_of(params: ReadParams, dir: &std::path::Path) -> String {
        let result = file_read(Parameters(params), dir).await;
        assert!(result.is_ok());
        result
            .unwrap()
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn test_file_read_column_offset_continues_line_fragment() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("long.txt");
        let long_line = "x".repeat(3000);
        fs::write(&file_path, format!("short\n{}\n", long_line)).unwrap();

        let mut params = text_params(&file_path);
        params.start_line = Some(2);
        params.end_line = Some(2);
        params.column_offset = Some(2900);
        let text = read_text_of(params, temp_dir.path()).await;

        // Columns 2900..3000 of line 2: exactly 100 characters, no cut marker.
        assert!(
            text.contains(&format!("   2 | {}", "x".repeat(100))),
            "got: {text}"
        );
        assert!(!text.contains("..."), "fragment must not be cut: {text}");
        assert!(
            text.contains("[File info: total_lines=2, lines_displayed=1, end of file]"),
            "got: {text}"
        );

        // A whole-file read with a column offset on its first line keeps the
        // concise status line and renders the tail fragment of that line.
        let short_path = temp_dir.path().join("short-two.txt");
        fs::write(&short_path, "abcdef\nsecond\n").unwrap();
        let mut params = text_params(&short_path);
        params.column_offset = Some(3);
        let text = read_text_of(params, temp_dir.path()).await;
        assert!(text.contains("   1 | def"), "got: {text}");
        assert!(text.contains("   2 | second"), "got: {text}");
        assert!(
            text.contains("[Read: lines 1-2 of 2, max_chars=15000, end of file]"),
            "got: {text}"
        );
    }

    #[tokio::test]
    async fn test_file_read_column_offset_fragment_footer() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("long2.txt");
        let long_line = "x".repeat(3000);
        fs::write(&file_path, format!("short\n{}\n", long_line)).unwrap();

        let mut params = text_params(&file_path);
        params.start_line = Some(2);
        params.end_line = Some(2);
        params.column_offset = Some(500);
        let text = read_text_of(params, temp_dir.path()).await;

        assert!(text.contains("[Lines 2 were truncated"), "got: {text}");
        assert!(
            text.contains("[Continue line 2 with column_offset=2500]"),
            "got: {text}"
        );
    }

    #[tokio::test]
    async fn test_file_read_column_offset_out_of_range() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("short.txt");
        fs::write(&file_path, "short\n").unwrap();

        let mut params = text_params(&file_path);
        params.column_offset = Some(10);
        let text = read_text_of(params, temp_dir.path()).await;

        assert!(
            text.contains("column_offset=10 is past the end of line 1 (length 5 characters)"),
            "got: {text}"
        );
    }

    #[tokio::test]
    async fn test_file_read_column_offset_conflicts() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("conflict.txt");
        fs::write(&file_path, "a\nb\nc\n").unwrap();

        // Negative start_line (tail read) cannot carry a column offset.
        let mut params = text_params(&file_path);
        params.start_line = Some(-2);
        params.column_offset = Some(1);
        let text = read_text_of(params, temp_dir.path()).await;
        assert!(
            text.contains(
                "column_offset is only supported for forward reads (start_line must be >= 1)"
            ),
            "got: {text}"
        );

        // offset_chars is already a within-file offset: combining is rejected.
        let mut params = text_params(&file_path);
        params.offset_chars = Some(0);
        params.column_offset = Some(1);
        let text = read_text_of(params, temp_dir.path()).await;
        assert!(
            text.contains("column_offset cannot be combined with offset_chars"),
            "got: {text}"
        );
    }

    #[tokio::test]
    async fn test_file_read_zero_lines_region_path_guidance() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("one-long-line.txt");
        fs::write(&file_path, format!("{}\n", "x".repeat(3000))).unwrap();

        let mut params = text_params(&file_path);
        params.max_chars = Some(100);
        let text = read_text_of(params, temp_dir.path()).await;

        assert!(
            text.contains(
                "[Line 1 (2003 characters) does not fit in max_chars=100: raise max_chars (>= 2003) or read the line in fragments with start_line=1 column_offset=...]"
            ),
            "got: {text}"
        );
        // The historical looping hint (`hint: start_line=1`, pointing back at
        // the very line that did not fit) must be gone.
        assert!(!text.contains("hint: start_line="), "got: {text}");
    }

    #[tokio::test]
    async fn test_file_read_zero_lines_offset_path_guidance() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("one-long-line-offset.txt");
        fs::write(&file_path, format!("{}\n", "x".repeat(3000))).unwrap();

        let mut params = text_params(&file_path);
        params.offset_chars = Some(0);
        params.max_chars = Some(100);
        let text = read_text_of(params, temp_dir.path()).await;

        assert!(
            text.contains(
                "[Line 1 (2003 characters) does not fit in max_chars=100: raise max_chars (>= 2003) or read the line in fragments with start_line=1 column_offset=...]"
            ),
            "got: {text}"
        );
        assert!(!text.contains("hint:"), "got: {text}");
    }

    /// P2-2: the offset_chars path reports the real continuation column, which
    /// is the first displayed line's start column plus the per-line cap (the
    /// S2 site uses the same formula through `line_fragment_end`).
    #[tokio::test]
    async fn test_file_read_offset_path_continue_column_is_exact() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("mid-line-offset.txt");
        // The offset lands 50 characters into the first line, whose fragment is
        // then cut by MAX_LINE_RENDER_CHARS; a second long line triggers the
        // budget truncation so the banner is emitted too.
        fs::write(
            &file_path,
            format!(
                "{}{}\n{}\n",
                "a".repeat(50),
                "x".repeat(3000),
                "y".repeat(3000)
            ),
        )
        .unwrap();

        let mut params = text_params(&file_path);
        params.offset_chars = Some(50);
        params.max_chars = Some(3000);
        let text = read_text_of(params, temp_dir.path()).await;

        assert!(
            text.contains("[Continue line 1 with column_offset=2050]"),
            "got: {text}"
        );
        assert!(
            text.contains("use start_line=1 column_offset=2050, or offset_chars="),
            "the banner must bind column_offset to its start_line: {text}"
        );
        assert!(
            !text.contains("column_offset=2000"),
            "the hard-coded column must be gone: {text}"
        );
    }

    #[tokio::test]
    async fn test_file_read_status_line_shapes() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("three.txt");
        fs::write(&file_path, "a\nb\nc\n").unwrap();

        // Whole-file read: the concise [Read: …] status line, marked end of file.
        let text = read_text_of(text_params(&file_path), temp_dir.path()).await;
        assert!(
            text.contains("[Read: lines 1-3 of 3, max_chars=15000, end of file]"),
            "got: {text}"
        );

        // Partial page: the historical [File info: …] line now names the
        // end-of-file state and keeps the next-page hint.
        let mut params = text_params(&file_path);
        params.end_line = Some(2);
        let text = read_text_of(params, temp_dir.path()).await;
        assert!(
            text.contains(
                "[File info: total_lines=3, lines_displayed=2, hint: start_line=3 end_line=502, end of file: no]"
            ),
            "got: {text}"
        );
    }

    #[tokio::test]
    async fn test_file_read_max_chars_cap_note() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("small.txt");
        fs::write(&file_path, "a\nb\n").unwrap();

        let mut params = text_params(&file_path);
        params.max_chars = Some(MAX_CHARS_LIMIT + 1);
        let text = read_text_of(params, temp_dir.path()).await;

        assert!(
            text.contains(&format!(
                "[Requested max_chars={} was capped at the {}-character limit]",
                MAX_CHARS_LIMIT + 1,
                MAX_CHARS_LIMIT
            )),
            "got: {text}"
        );
        assert!(
            text.contains(&format!("max_chars={}", MAX_CHARS_LIMIT)),
            "got: {text}"
        );
    }

    // ---- C3: UTF-16 transcoding and encoding footers ----

    fn utf16_bytes(text: &str, little_endian: bool, bom: bool) -> Vec<u8> {
        let mut bytes = Vec::new();
        if bom {
            bytes.extend_from_slice(if little_endian {
                &[0xFF, 0xFE]
            } else {
                &[0xFE, 0xFF]
            });
        }
        for unit in text.encode_utf16() {
            let pair = if little_endian {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            };
            bytes.extend_from_slice(&pair);
        }
        bytes
    }

    #[tokio::test]
    async fn test_file_read_utf16le_bom_reports_encoding() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("utf16le.txt");
        fs::write(
            &file_path,
            utf16_bytes("hello utf16\nsecond line\n", true, true),
        )
        .unwrap();

        let text = read_text_of(text_params(&file_path), temp_dir.path()).await;
        assert!(text.contains("   1 | hello utf16"), "got: {text}");
        assert!(text.contains("   2 | second line"), "got: {text}");
        assert!(
            text.contains("[Encoding: UTF-16 LE (transcoded to UTF-8 for display); Edit/Write expect UTF-8 — convert the file (e.g. iconv) before writing]"),
            "got: {text}"
        );
        assert!(!text.contains("Lossy"), "got: {text}");
    }

    #[tokio::test]
    async fn test_file_read_utf16be_bom_reports_encoding() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("utf16be.txt");
        fs::write(
            &file_path,
            utf16_bytes("hello utf16\nsecond line\n", false, true),
        )
        .unwrap();

        let text = read_text_of(text_params(&file_path), temp_dir.path()).await;
        assert!(text.contains("   1 | hello utf16"), "got: {text}");
        assert!(text.contains("[Encoding: UTF-16 BE"), "got: {text}");
    }

    #[tokio::test]
    async fn test_file_read_bomless_utf16_heuristic() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("utf16-nobom.txt");
        fs::write(&file_path, utf16_bytes("bomless utf16 text\n", true, false)).unwrap();

        let text = read_text_of(text_params(&file_path), temp_dir.path()).await;
        assert!(text.contains("   1 | bomless utf16 text"), "got: {text}");
        assert!(text.contains("[Encoding: UTF-16 LE"), "got: {text}");
    }

    #[tokio::test]
    async fn test_file_read_utf16_lossy_warning() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("utf16-lossy.txt");
        // LE with BOM: 'h', lone high surrogate (malformed), 'i'.
        fs::write(&file_path, [0xFF, 0xFE, 0x68, 0x00, 0x00, 0xD8, 0x69, 0x00]).unwrap();

        let text = read_text_of(text_params(&file_path), temp_dir.path()).await;
        assert!(text.contains("[Encoding: UTF-16 LE"), "got: {text}");
        assert!(
            text.contains("[Lossy UTF-16 decoding: malformed sequences were replaced with U+FFFD]"),
            "got: {text}"
        );
    }

    #[tokio::test]
    async fn test_file_read_utf16_tail_path_reports_encoding() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("utf16-tail.txt");
        fs::write(
            &file_path,
            utf16_bytes("first\nsecond\nthird\n", true, true),
        )
        .unwrap();

        let mut params = text_params(&file_path);
        params.start_line = Some(-2);
        let text = read_text_of(params, temp_dir.path()).await;
        assert!(text.contains("   2 | second"), "got: {text}");
        assert!(text.contains("[Encoding: UTF-16 LE"), "got: {text}");
    }

    #[tokio::test]
    async fn test_file_read_utf16_offset_chars_path_reports_encoding() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("utf16-offset.txt");
        fs::write(
            &file_path,
            utf16_bytes("first\nsecond\nthird\n", true, true),
        )
        .unwrap();

        let mut params = text_params(&file_path);
        params.offset_chars = Some(0);
        let text = read_text_of(params, temp_dir.path()).await;
        assert!(text.contains("   1 | first"), "got: {text}");
        assert!(text.contains("[Encoding: UTF-16 LE"), "got: {text}");
    }

    #[tokio::test]
    async fn test_file_read_utf16_sniffed_as_text_without_mode() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("payload.dat");
        fs::write(&file_path, utf16_bytes("sniffed utf16\n", true, true)).unwrap();

        // Unknown extension + auto mode: the content sniff must accept UTF-16
        // instead of reporting a binary file.
        let mut params = text_params(&file_path);
        params.mode = None;
        let text = read_text_of(params, temp_dir.path()).await;
        assert!(text.contains("   1 | sniffed utf16"), "got: {text}");
        assert!(
            !text.contains("does not look like UTF-8 text"),
            "got: {text}"
        );
    }

    #[tokio::test]
    async fn test_file_read_gbk_content_reports_conversion_guidance() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("gbk.dat");
        fs::write(&file_path, [0xD6u8, 0xD0, 0xCE, 0xC4]).unwrap();

        // Auto mode: the content is not UTF-8/UTF-16 -> fallback guidance.
        let mut params = text_params(&file_path);
        params.mode = None;
        let text = read_text_of(params, temp_dir.path()).await;
        assert!(text.contains("iconv -f GBK -t UTF-8"), "got: {text}");
        assert!(
            !text.contains("use mode=\"text\" to force a text read"),
            "the mode=text advice is not actionable and must be gone: {text}"
        );

        // Forced text mode: the shared reader reports the same guidance.
        let text = read_text_of(text_params(&file_path), temp_dir.path()).await;
        assert!(text.contains("Cannot read"), "got: {text}");
        assert!(text.contains("iconv -f GBK -t UTF-8"), "got: {text}");
    }

    // ---- B09: BOM-less UTF-16 CJK heuristic ----

    #[test]
    fn b09_bomless_utf16_heuristic_accepts_cjk_samples() {
        // Mixed CJK + ASCII like the fulltest fixture: the LE sample has one
        // even-index NUL (U+4E00 "一" stores 00 4E) and many odd-index NULs,
        // so the old "strictly one parity" rule failed (B09).
        let text = "第一行：Hello 世界\nSecond line 的结束\n第3行 end\n";
        let mut le = Vec::new();
        let mut be = Vec::new();
        for unit in text.encode_utf16() {
            le.extend_from_slice(&unit.to_le_bytes());
            be.extend_from_slice(&unit.to_be_bytes());
        }
        assert_eq!(
            detect_text_encoding(&le),
            TextEncoding::Utf16Le,
            "LE sample: {le:?}"
        );
        assert_eq!(
            detect_text_encoding(&be),
            TextEncoding::Utf16Be,
            "BE sample: {be:?}"
        );

        // Pure CJK has no NUL bytes at all, so the parity heuristic cannot pick
        // a direction; the sample stays in the UTF-8 bucket (documented
        // limitation — the report's failing fixture was CJK + ASCII).
        let mut pure_le = Vec::new();
        for unit in "中文字符测试".encode_utf16() {
            pure_le.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(detect_text_encoding(&pure_le), TextEncoding::Utf8);

        // Binary noise must still be rejected: balanced NULs across parities.
        assert_eq!(detect_text_encoding(&[0u8; 8]), TextEncoding::Utf8);
        assert_eq!(
            detect_text_encoding(&[0x00u8, 0x01, 0x00, 0x02, 0x01, 0x00, 0x02, 0x00]),
            TextEncoding::Utf8
        );
        // A single stray NUL must not carry a small binary sample in.
        assert_eq!(
            detect_text_encoding(b"abc\x00def\n"),
            TextEncoding::Utf8
        );
    }

    // ---- B10: lone CR escape in the region rendering ----

    #[tokio::test]
    async fn b10_lone_cr_is_rendered_as_escape() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("mixed-eol.txt");
        fs::write(
            &file_path,
            b"line1-crlf\r\nline2-lf\nline3-lone-cr\rline4-after-cr\nline5-final\n",
        )
        .unwrap();

        let text = read_text_of(text_params(&file_path), temp_dir.path()).await;
        assert!(!text.contains('\r'), "raw CR leaked: {text:?}");
        assert!(
            text.contains("line3-lone-cr\\rline4-after-cr"),
            "got: {text:?}"
        );
    }

    // ---- A-W-03: batch mode is reachable without `path` ----

    #[test]
    fn aw03_read_schema_path_is_optional() {
        let schema = schemars::schema_for!(ReadParams);
        let value = serde_json::to_value(&schema).unwrap();
        let required = value["required"].as_array().cloned().unwrap_or_default();
        assert!(
            !required.iter().any(|v| v == "path"),
            "path must be optional so batch-only calls validate: {value}"
        );
    }

    #[tokio::test]
    async fn aw03_missing_path_reports_explicit_error() {
        let temp_dir = TempDir::new().unwrap();
        let mut params = text_params(&temp_dir.path().join("whatever.txt"));
        params.path = String::new();
        let err = file_read(Parameters(params), temp_dir.path()).await.unwrap_err();
        assert!(err.contains("Missing 'path'"), "got: {err}");
    }
}

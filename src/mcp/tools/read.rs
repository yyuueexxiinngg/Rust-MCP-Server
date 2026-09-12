use crate::tool_err;
use crate::utils::file_utils::{
    check_file_size, format_file_size, get_file_extension, is_probably_text_file, is_text_file,
    read_file_tail, read_file_with_options, resolve_read_path, strip_unc_prefix,
    truncate_line_content, ReadFileOutput, MAX_LINE_RENDER_CHARS, MAX_READ_FILE_SIZE,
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

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReadParams {
    #[schemars(description = "The file path to read. Supports text files and images.")]
    pub path: String,

    #[schemars(
        description = "Reading mode. Default: auto.\n- auto: auto-detect text or image\n- text: force plain text with line numbers/offset\n- media: return base64 image content for vision models. BMP/TIFF/ICO are auto-converted to PNG when decodable; SVG/AVIF/HEIC return conversion guidance instead of an image; single images over 8 MB are rejected with guidance\n\nOffice documents (DOCX/PPTX/XLSX/PDF/IPYNB) are handled by the Office tool: call Office with operation=\"read\" (read_mode text|images|with_images)."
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
    #[schemars(description = "Maximum characters to return (default: 15000)")]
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
    #[schemars(description = "Maximum characters to return (default: 15000)")]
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
    let contents = read_single(
        &params.path,
        params.mode.as_deref(),
        params.start_line,
        params.end_line,
        params.offset_chars,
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
                "Cannot read '{}': the extension is not recognized and the content does not look like UTF-8 text (binary or unsupported encoding). Use mode=\"text\" to force a text read, or mode=\"media\" for images.",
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
    max_chars: Option<usize>,
    line_numbers: Option<bool>,
    highlight_line: Option<usize>,
    json_output: bool,
) -> Result<ReadSingleOutput, String> {
    tracing::info!(path = %path_ref.display(), mode = "text", "Reading text file");
    let canonical_display = strip_unc_prefix(&path_ref.to_string_lossy());
    let max_chars = max_chars.unwrap_or(15000);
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

    let result = if let Some(offset) = offset_chars {
        if let Ok(meta) = tokio::fs::metadata(path_ref).await {
            if meta.len() > MAX_READ_FILE_SIZE {
                return read_result_to_output(
                    &err_read_result(format!(
                        "File too large ({} bytes). Use start_line/end_line instead of offset_chars for large files.",
                        meta.len()
                    )),
                    json_output,
                );
            }
        }
        let raw_content = match tokio::fs::read_to_string(path_ref).await {
            Ok(c) => c,
            Err(e) => {
                let msg = if !is_text {
                    format!(
                        "File '{}' appears to be binary and cannot be read as text: {}",
                        original_path, e
                    )
                } else {
                    tool_err!(format!("read file '{}'", path_ref.display()), e)
                };
                return read_result_to_output(&err_read_result(msg), json_output);
            }
        };

        // NUL bytes mean binary content — refuse instead of emitting garbled text
        if raw_content.contains('\0') {
            return read_result_to_output(
                &err_read_result(format!(
                    "File '{}' is not readable as UTF-8 text: content contains NUL bytes. This is likely a binary file — use mode=\"media\" or Bash instead.",
                    original_path
                )),
                json_output,
            );
        }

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
        if truncated_val {
            let next_start = if offset + slice_char_pos < total_chars {
                offset + slice_char_pos
            } else {
                offset + chars_count
            };
            let next_start_lines = computed_start_line + lines_included;
            response.push_str(&format!(
                "\n\n[... Content truncated at {} characters. To continue, use start_line={} or offset_chars={} ...]",
                max_chars, next_start_lines, next_start
            ));
        }

        let has_more = offset + slice_char_pos < total_chars;
        let is_partial = lines_included < total_lines;

        if is_partial || has_more {
            response.push_str(&format!(
                "\n\n[File info: total_lines={}, lines_displayed={}",
                total_lines, lines_included
            ));
            if has_more {
                let hint_start_lines = computed_start_line + lines_included;
                let hint_offset = offset + slice_char_pos;
                response.push_str(&format!(
                    ", hint: start_line={} end_line={} or offset_chars={}]",
                    hint_start_lines,
                    hint_start_lines + TAIL_READ_MAX_LINES - 1,
                    hint_offset
                ));
            } else {
                response.push(']');
            }
        }
        if !truncated_lines.is_empty() {
            response.push_str(&format!(
                "\n\n[Lines {} were truncated (max {} characters per line)]",
                truncated_lines
                    .iter()
                    .map(|n| n.to_string())
                    .collect::<Vec<_>>()
                    .join(", "),
                MAX_LINE_RENDER_CHARS
            ));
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
        match read_file_with_options(path_ref, start, end, max_chars, line_numbers).await {
            Ok(region) => compose_region_result(
                canonical_display,
                &region,
                highlight_line,
                line_numbers,
                max_chars,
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
/// highlight, truncation marker, file-info footer and per-line truncation note.
fn compose_region_result(
    canonical_display: String,
    region: &ReadFileOutput,
    highlight_line: Option<usize>,
    line_numbers: bool,
    max_chars: usize,
) -> ReadResult {
    let mut content = apply_highlight(&region.text, highlight_line, region, line_numbers);

    if region.truncated {
        let next_start = region.first_line_number + region.lines_included;
        content.push_str(&format!(
            "\n\n[... Content truncated at {} characters. To continue, use start_line={} ...]",
            max_chars, next_start
        ));
    }

    let last_displayed = if region.lines_included == 0 {
        region.first_line_number.saturating_sub(1)
    } else {
        region.first_line_number + region.lines_included - 1
    };
    let has_more = region.truncated || last_displayed < region.total_lines;
    let is_partial = region.lines_included < region.total_lines;

    if is_partial || has_more {
        content.push_str(&format!(
            "\n\n[File info: total_lines={}, lines_displayed={}",
            region.total_lines, region.lines_included
        ));
        if has_more {
            let hint_start = region.first_line_number + region.lines_included;
            content.push_str(&format!(
                ", hint: start_line={} end_line={}]",
                hint_start,
                hint_start + TAIL_READ_MAX_LINES - 1
            ));
        } else {
            content.push(']');
        }
    }

    if !region.truncated_lines.is_empty() {
        content.push_str(&format!(
            "\n\n[Lines {} were truncated (max {} characters per line)]",
            region
                .truncated_lines
                .iter()
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join(", "),
            MAX_LINE_RENDER_CHARS
        ));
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
                assert!(text.text.contains("mode=\"text\""), "got: {}", text.text);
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
}

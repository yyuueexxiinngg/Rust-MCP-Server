// Redirect following (manual per-hop re-validation + per-hop address pinning)
// is structurally derived from Kimi Code
// (packages/agent-core/src/tools/providers/local-fetch-url.ts), MIT License,
// Copyright (c) 2026 Moonshot AI; see THIRD_PARTY_NOTICES.md.
use crate::utils::html_utils::{html_entity_decode, strip_html_tags};
use crate::utils::http_utils::{shared_http_client, validate_url, ValidatedUrl, USER_AGENT};
use dom_smoothie::{Config, Readability};
use futures::stream::StreamExt;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WebFetchParams {
    #[schemars(description = "The URL to fetch")]
    pub url: String,
    #[schemars(description = "Maximum characters to return (default: 50000, max: 100000)")]
    pub max_chars: Option<usize>,
    #[schemars(description = "Content extraction mode: text (default), html, or markdown")]
    pub extract_mode: Option<String>,
}

/// F2: prepend the extract-mode/citation note (placed first so it survives
/// any later truncation) and make an empty body explicit instead of returning
/// an empty string.
///
/// P0-2: `passthrough` marks a text-mode response whose content type is plain
/// text, where the body is returned verbatim instead of HTML-stripped; the
/// note then says so.
///
/// P2-⑥: `article_fallback` marks a text-mode HTML response whose article
/// extraction ran but found nothing (blank page or a JavaScript-only shell);
/// an empty result then reports the JavaScript hint instead.
fn attach_body_note(
    extract_mode: &str,
    passthrough: bool,
    article_fallback: bool,
    text_content: &str,
) -> String {
    if text_content.trim().is_empty() {
        return if article_fallback {
            "No extractable content was found; the page may require JavaScript to render."
                .to_string()
        } else {
            "The response body is empty".to_string()
        };
    }
    let note = match extract_mode {
        "html" => {
            "The content below is the raw HTML response verbatim (extract_mode=html); cite as [title](url) if used"
        }
        _ if passthrough => {
            "The content below is the full response body verbatim (extract_mode=text, plain-text content type); cite as [title](url) if used"
        }
        // text and markdown share the same wording; extract_mode is
        // validated to be text|html|markdown upstream.
        _ => {
            "The content below is main text extracted from the page (extract_mode=text); cite as [title](url) if used"
        }
    };
    format!("{}\n\n{}", note, text_content)
}

/// P0-2: content types whose body is already plain text and must be returned
/// verbatim instead of being run through the HTML stripper.
fn is_passthrough_content_type(content_type: Option<&str>) -> bool {
    let Some(ct) = content_type else {
        return false;
    };
    let essence = ct
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    essence == "text/plain" || essence == "text/markdown"
}

/// P2-⑥: upper bound on the body size (bytes) handed to the article
/// extractor. Pages above this skip extraction and fall back to the plain HTML
/// stripper, which bounds the DOM expansion cost.
const MAX_EXTRACTION_BYTES: usize = 8 * 1024 * 1024;

/// P2-⑥: whether the content type denotes an HTML document (parameters
/// stripped, trimmed, case-insensitive).
fn is_html_content_type(content_type: Option<&str>) -> bool {
    let Some(ct) = content_type else {
        return false;
    };
    let essence = ct
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    essence == "text/html" || essence == "application/xhtml+xml"
}

/// P2-⑥: extract the page's main article text with the Readability port.
/// Every failure (unsupported document, no candidate, empty result) maps to
/// `None`, which is the caller's cue to fall back to `strip_html_tags`.
fn extract_article_text(html: &str) -> Option<String> {
    let mut readability = Readability::new(html, None, Some(Config::default())).ok()?;
    let article = readability.parse().ok()?;
    let text = article.text_content.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

/// P2-⑥: gate for running the article extractor. Text mode only, never for a
/// passthrough body, HTML content types only, and within the size cap. An
/// empty body still qualifies: its failed extraction selects the
/// JavaScript hint when the body stays empty.
fn should_attempt_extraction(
    extract_mode: &str,
    passthrough: bool,
    html_like: bool,
    body_len: usize,
) -> bool {
    extract_mode == "text" && !passthrough && html_like && body_len <= MAX_EXTRACTION_BYTES
}

/// P0-2: resolve the body representation for the requested mode. Plain-text
/// content types are returned verbatim in text mode; text-mode HTML bodies use
/// the extracted article when one is available and keep the previous
/// whole-page stripping otherwise; every other combination keeps the previous
/// behaviour.
fn extract_content(
    body: &str,
    extract_mode: &str,
    passthrough: bool,
    article: Option<&str>,
) -> Result<String, String> {
    match extract_mode {
        "html" => Ok(body.to_string()),
        "markdown" => Ok(html_to_markdown(body)),
        "text" => Ok(if passthrough {
            body.to_string()
        } else {
            article
                .map(str::to_string)
                .unwrap_or_else(|| strip_html_tags(body))
        }),
        other => Err(format!(
            "Unknown extract_mode: '{}'. Supported: text, html, markdown",
            other
        )),
    }
}

#[derive(Debug, Serialize)]
struct WebFetchOutput {
    url: String,
    title: String,
    text_content: String,
    content_length: usize,
    encoding: String,
    /// Present only when redirects were followed and the final URL differs
    /// from the normalized requested URL.
    #[serde(skip_serializing_if = "Option::is_none")]
    final_url: Option<String>,
}

#[derive(Clone, Copy)]
enum ListMarker {
    Bullet,
    Numbered(u32),
}

fn html_to_markdown(html: &str) -> String {
    let bytes = html.as_bytes();
    let mut result = String::new();
    let mut i = 0;
    let mut in_script_style = false;
    let mut list_stack: Vec<ListMarker> = Vec::new();
    let mut link_href: String = String::new();

    while i < html.len() {
        if bytes[i] == b'<' {
            if i + 7 <= bytes.len() && bytes[i..i + 7].eq_ignore_ascii_case(b"<script") {
                in_script_style = true;
                i += 7;
                continue;
            }
            if i + 6 <= bytes.len() && bytes[i..i + 6].eq_ignore_ascii_case(b"<style") {
                in_script_style = true;
                i += 6;
                continue;
            }
            if in_script_style {
                let end_script =
                    i + 9 <= bytes.len() && bytes[i..i + 9].eq_ignore_ascii_case(b"</script>");
                let end_style =
                    i + 8 <= bytes.len() && bytes[i..i + 8].eq_ignore_ascii_case(b"</style>");
                if end_script || end_style {
                    in_script_style = false;
                    if end_script {
                        i += 9;
                    } else {
                        i += 8;
                    }
                    continue;
                }
                i += 1;
                continue;
            }

            let mut tag_end = i + 1;
            while tag_end < html.len() && bytes[tag_end] != b'>' {
                tag_end += 1;
            }
            if tag_end >= html.len() {
                break;
            }
            let tag_content = &html[i + 1..tag_end];
            // Closing tags start with '/', which must not leak into the name
            // lookup: `</a>` used to resolve to an empty tag name, so the
            // closing branch (and its `](href)` output) never ran — that is
            // why markdown output lost link targets (ARCNET-02).
            let tag_name = tag_content
                .trim_start_matches('/')
                .split(|c: char| c.is_whitespace() || c == '/')
                .next()
                .unwrap_or("");
            let tag_name_lower = tag_name.to_lowercase();

            if tag_content.ends_with('/') {
                match tag_name_lower.as_str() {
                    "br" => result.push('\n'),
                    "hr" => {
                        if !result.ends_with("\n\n") {
                            result.push('\n');
                        }
                        result.push_str("---\n\n");
                    }
                    "img" => {
                        let alt = extract_attr(tag_content, "alt");
                        let src = extract_attr(tag_content, "src");
                        result.push_str(&format!("![{}]({})\n", alt, src));
                    }
                    "input" => {
                        result.push_str("[input]");
                    }
                    "meta" | "link" => {}
                    _ => {}
                }
                i = tag_end + 1;
                continue;
            }

            let is_closing = tag_content.starts_with('/');
            let clean_tag = tag_name_lower;

            match clean_tag.as_str() {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    let level = clean_tag.as_bytes()[1] - b'0';
                    if is_closing {
                        result.push('\n');
                    } else {
                        if !result.ends_with('\n') {
                            result.push('\n');
                        }
                        result.push_str(&"#".repeat(level as usize));
                        result.push(' ');
                    }
                }
                "p" => {
                    if is_closing {
                        result.push_str("\n\n");
                    } else if !result.ends_with('\n') {
                        result.push('\n');
                    }
                }
                "b" | "strong" => result.push_str("**"),
                "i" | "em" => result.push('*'),
                "a" => {
                    if is_closing {
                        result.push_str("](");
                        result.push_str(&link_href);
                        result.push(')');
                        link_href.clear();
                    } else {
                        link_href = extract_attr(tag_content, "href");
                        result.push('[');
                    }
                }
                "ul" => {
                    if is_closing {
                        list_stack.pop();
                        result.push('\n');
                    } else {
                        list_stack.push(ListMarker::Bullet);
                        if !result.ends_with('\n') {
                            result.push('\n');
                        }
                    }
                }
                "ol" => {
                    if is_closing {
                        list_stack.pop();
                        result.push('\n');
                    } else {
                        list_stack.push(ListMarker::Numbered(1));
                        if !result.ends_with('\n') {
                            result.push('\n');
                        }
                    }
                }
                "li" => {
                    if is_closing {
                        result.push('\n');
                    } else {
                        match list_stack.last_mut() {
                            Some(ListMarker::Numbered(n)) => {
                                result.push_str(&format!("{}. ", *n));
                                *n += 1;
                            }
                            Some(ListMarker::Bullet) => {
                                result.push_str("* ");
                            }
                            None => {
                                result.push_str("- ");
                            }
                        }
                    }
                }
                "pre" | "code" => {
                    result.push_str("\n```\n");
                }
                "blockquote" => {
                    if is_closing {
                        result.push('\n');
                    } else {
                        result.push_str("\n> ");
                    }
                }
                _ => {}
            }
            i = tag_end + 1;
        } else {
            if !in_script_style {
                let ch = html[i..].chars().next().unwrap();
                result.push(ch);
            }
            i += html[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        }
    }

    let decoded = html_entity_decode(&result);
    let mut cleaned = String::new();
    let mut prev_blank = false;
    for line in decoded.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !prev_blank {
                cleaned.push('\n');
                prev_blank = true;
            }
        } else {
            cleaned.push_str(trimmed);
            cleaned.push('\n');
            prev_blank = false;
        }
    }
    cleaned.trim().to_string()
}

fn extract_attr(tag: &str, attr_name: &str) -> String {
    let bytes = tag.as_bytes();
    let name_bytes = attr_name.as_bytes();
    let mut in_quotes = false;
    let mut quote_char = b'\0';
    let mut i = 0;
    while i + name_bytes.len() <= bytes.len() {
        let b = bytes[i];
        if in_quotes {
            if b == quote_char {
                in_quotes = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            in_quotes = true;
            quote_char = b;
            i += 1;
            continue;
        }
        if bytes[i..i + name_bytes.len()].eq_ignore_ascii_case(name_bytes) {
            let after = i + name_bytes.len();
            let before = i.checked_sub(1).and_then(|idx| bytes.get(idx));
            let is_word_start = before.is_none_or(|b| {
                !b.is_ascii_alphanumeric() && *b != b'-' && *b != b'_' && *b != b'.'
            });
            if !is_word_start {
                i += 1;
                continue;
            }
            if after == bytes.len()
                || bytes[after].is_ascii_whitespace()
                || bytes[after] == b'='
                || bytes[after] == b'/'
                || bytes[after] == b'>'
            {
                let mut j = after;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'=' {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() {
                        let delim = bytes[j];
                        if delim == b'"' || delim == b'\'' {
                            j += 1;
                            let start = j;
                            while j < bytes.len() && bytes[j] != delim {
                                j += 1;
                            }
                            return html_entity_decode(&tag[start..j]).trim().to_string();
                        } else {
                            let start = j;
                            while j < bytes.len()
                                && !bytes[j].is_ascii_whitespace()
                                && bytes[j] != b'>'
                            {
                                j += 1;
                            }
                            return html_entity_decode(&tag[start..j]).trim().to_string();
                        }
                    }
                }
            }
        }
        i += 1;
    }
    String::new()
}

static TITLE_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"<title[^>]*>(.*?)</title>").unwrap());

fn extract_title(html: &str) -> String {
    if let Some(cap) = TITLE_RE.captures(html) {
        let title = cap.get(1).map(|m| m.as_str()).unwrap_or("");
        return html_entity_decode(title).trim().to_string();
    }
    String::new()
}

fn detect_encoding(headers: &reqwest::header::HeaderMap, body: &[u8]) -> String {
    if let Some(content_type) = headers.get("content-type") {
        if let Ok(ct_str) = content_type.to_str() {
            let ct_lower = ct_str.to_lowercase();
            if let Some(pos) = ct_lower.find("charset") {
                let after = &ct_str[pos + 7..];
                let after = after.trim_start_matches([' ', '=']);
                let charset = after.split(';').next().unwrap_or("").trim();
                if !charset.is_empty() {
                    return charset.to_string();
                }
            }
        }
    }
    let mut encoding = "UTF-8".to_string();
    let body_slice: &[u8] = if body.len() > 1024 {
        &body[..1024]
    } else {
        body
    };
    if let Ok(text) = std::str::from_utf8(body_slice) {
        let text_lower = text.to_lowercase();
        if let Some(meta_pos) = text_lower.find("<meta") {
            let meta_end = text_lower[meta_pos..]
                .find('>')
                .unwrap_or(text.len() - meta_pos);
            let meta_text = &text_lower[meta_pos..meta_pos + meta_end];
            if let Some(charset_pos) = meta_text.find("charset") {
                let after = &meta_text[charset_pos + 7..];
                let after = after.trim_start_matches([' ', '=']);
                let charset = after
                    .split(['"', '\'', ';', ' ', '>'])
                    .next()
                    .unwrap_or("")
                    .trim();
                if !charset.is_empty() {
                    encoding = charset.to_uppercase();
                }
            }
        }
    }
    encoding
}

fn is_text_content_type(content_type: &str) -> bool {
    let ct = content_type.to_lowercase();
    ct.starts_with("text/")
        || ct.contains("application/json")
        || ct.contains("application/xml")
        || ct.contains("application/rss+xml")
        || ct.contains("application/atom+xml")
        || ct.contains("application/xhtml+xml")
        || ct.contains("application/javascript")
}

/// Hop budget for the manual redirect loop. Each hop costs a fresh validation
/// plus a fresh pinned client, so the budget stays small.
const MAX_REDIRECTS: usize = 5;

/// Total wall-clock budget for the whole redirect-following loop (initial
/// request, every followed hop and the final response headers). The per-hop
/// request/connect timeouts still apply; this bounds the accumulated
/// multi-hop latency that per-hop timeouts alone would not.
const REDIRECT_FOLLOW_TIMEOUT_SECS: u64 = 120;

/// Statuses the redirect loop follows. 300/304/305/306 are deliberately not
/// followed and fall through to the existing non-2xx error path.
fn is_redirect_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
}

/// One step of the redirect-following decision. Kept pure so the whole matrix
/// (missing/empty/malformed/relative Location, hop budget) is testable offline.
#[derive(Debug, PartialEq)]
enum HopDecision {
    /// 3xx with a resolvable Location and hop budget remaining.
    Follow(url::Url),
    /// 3xx with a Location, but the hop budget is exhausted.
    TooMany,
    /// Not a 3xx, or a 3xx without a usable Location: treat as the final
    /// response and run it through the regular status/body pipeline.
    StopFinal,
    /// 3xx whose Location could not be parsed/joined against the current URL.
    BadLocation(String),
}

fn plan_hop(
    status: reqwest::StatusCode,
    location: Option<&str>,
    base: &url::Url,
    hops: usize,
) -> HopDecision {
    if !is_redirect_status(status) {
        return HopDecision::StopFinal;
    }
    // Missing/empty Location is not an error: the response is handled like any
    // other non-2xx response (same wording as before this loop existed).
    let Some(location) = location.map(str::trim).filter(|value| !value.is_empty()) else {
        return HopDecision::StopFinal;
    };
    // Absolute, root-relative, path-relative and scheme-relative locations are
    // all supported; the joined target is fully re-validated on the next hop.
    let Ok(next) = base.join(location) else {
        return HopDecision::BadLocation(format!(
            "Redirect Location '{}' could not be resolved against '{}'",
            location, base
        ));
    };
    if hops >= MAX_REDIRECTS {
        return HopDecision::TooMany;
    }
    HopDecision::Follow(next)
}

fn location_header(response: &reqwest::Response) -> Option<&str> {
    response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|value| value.to_str().ok())
}

/// Build the client for one hop, pinning every address that hop's validation
/// resolved.
///
/// RED LINE: every followed hop must re-run `validate_url` and rebuild the
/// client here. Never switch to reqwest automatic redirect handling
/// (`redirect::Policy::limited` / `redirect::Policy::default`) — those follow
/// redirects internally and would bypass the per-hop SSRF validation. The
/// redirect path must keep `validate_url` as its single validation call point.
fn build_http_client(validated: &ValidatedUrl) -> Result<reqwest::Client, String> {
    if validated.pinned_addrs.is_empty() {
        Ok(shared_http_client().clone())
    } else {
        let mut builder = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(std::time::Duration::from_secs(30))
            .connect_timeout(std::time::Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none());
        if let Some(domain) = validated.url.host_str() {
            for addr in &validated.pinned_addrs {
                builder = builder.resolve(domain, *addr);
            }
        }
        builder
            .build()
            .map_err(|e| format!("Failed to build HTTP client: {}", e))
    }
}

/// `final_url` is reported only when at least one hop was followed and the
/// final URL differs from the normalized first-hop URL.
fn final_url_field(original: &url::Url, final_url: &url::Url, hops: usize) -> Option<String> {
    if hops > 0 && final_url != original {
        Some(final_url.to_string())
    } else {
        None
    }
}

pub async fn web_fetch(params: Parameters<WebFetchParams>) -> Result<CallToolResult, String> {
    let p = params.0;
    let url = p.url.trim().to_string();
    if url.is_empty() {
        return Err("URL must not be empty".to_string());
    }

    // First hop keeps the original validation error wording (no "Redirect to"
    // prefix): an invalid input URL reports exactly what it reported before.
    let validated = validate_url(&url).await?;

    let max_chars = p.max_chars.unwrap_or(50000).min(100000);

    // Baseline for the `final_url` field, captured before the loop moves
    // `validated` into its loop-local binding. The comparison uses the
    // normalized URL, not the raw input string.
    let original_url = validated.url.clone();
    let mut current = validated.url.clone();
    let mut hops = 0usize;

    // Manual redirect following. RED LINE: every hop re-runs the full
    // `validate_url` chain (scheme allowlist + localhost/private-IP/DNS
    // checks) and rebuilds a client pinning that hop's resolved addresses,
    // before any request is sent. Never replace this with automatic redirect
    // handling (`redirect::Policy::limited` / `redirect::Policy::default`),
    // which follows redirects internally and would skip the per-hop checks.
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(REDIRECT_FOLLOW_TIMEOUT_SECS),
        async {
            let mut validated = validated;
            loop {
                // Hop 0 reuses the validation above; every followed hop is
                // re-validated in full here (the single call point on the
                // redirect path).
                if hops > 0 {
                    validated = validate_url(current.as_str())
                        .await
                        .map_err(|e| format!("Redirect to '{}' refused: {}", current, e))?;
                }
                let client = build_http_client(&validated)?;
                let response = client
                    .get(validated.url.as_str())
                    .send()
                    .await
                    .map_err(|e| format!("HTTP request failed: {}", e))?;
                match plan_hop(
                    response.status(),
                    location_header(&response),
                    &current,
                    hops,
                ) {
                    HopDecision::Follow(next) => {
                        // The redirect response body is dropped, never buffered.
                        hops += 1;
                        current = next;
                    }
                    HopDecision::TooMany => {
                        return Err(format!(
                            "Too many redirects (limit {}) while fetching '{}'",
                            MAX_REDIRECTS, url
                        ));
                    }
                    HopDecision::BadLocation(err) => return Err(err),
                    HopDecision::StopFinal => return Ok(response),
                }
            }
        },
    )
    .await
    .map_err(|_| {
        format!(
            "Fetch timed out after redirects (limit {}s)",
            REDIRECT_FOLLOW_TIMEOUT_SECS
        )
    })??;

    if !response.status().is_success() {
        return Err(format!(
            "HTTP request failed with status {} {}",
            response.status().as_u16(),
            response.status().canonical_reason().unwrap_or("Unknown")
        ));
    }

    let response_headers = response.headers().clone();

    let content_type = response_headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());

    if let Some(ct) = content_type {
        if !is_text_content_type(ct) {
            return Err(format!(
                "Refusing to process non-text content type: {}. Use a dedicated tool for binary files.",
                ct
            ));
        }
    }

    let content_length_hint = response_headers
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);

    let max_response_bytes: u64 = 50 * 1024 * 1024;

    if content_length_hint > max_response_bytes {
        return Err(format!(
            "Response body too large: Content-Length {} exceeds {} MB limit",
            content_length_hint,
            max_response_bytes / (1024 * 1024)
        ));
    }

    let mut stream = response.bytes_stream();
    let mut body_bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("Failed to read response body chunk: {}", e))?;
        body_bytes.extend_from_slice(&chunk);
        if body_bytes.len() as u64 > max_response_bytes {
            return Err(format!(
                "Response body too large: exceeds {} MB limit",
                max_response_bytes / (1024 * 1024)
            ));
        }
    }

    let encoding_label = detect_encoding(&response_headers, &body_bytes);

    let body_text = if encoding_label.eq_ignore_ascii_case("utf-8") {
        String::from_utf8_lossy(&body_bytes).into_owned()
    } else {
        let enc = encoding_rs::Encoding::for_label(encoding_label.as_bytes())
            .unwrap_or(encoding_rs::UTF_8);
        let (cow, _, _had_errors) = enc.decode(&body_bytes);
        cow.into_owned()
    };

    let title = extract_title(&body_text);

    let extract_mode = p.extract_mode.as_deref().unwrap_or("text");
    let passthrough = extract_mode == "text" && is_passthrough_content_type(content_type);
    // P2-⑥: attempt the article extractor for text-mode HTML bodies. The
    // `article_fallback` flag records a failed attempt (never a skipped one)
    // so an empty result can report the JavaScript hint.
    let attempt_extraction = should_attempt_extraction(
        extract_mode,
        passthrough,
        is_html_content_type(content_type),
        body_text.len(),
    );
    let article = if attempt_extraction {
        extract_article_text(&body_text)
    } else {
        None
    };
    let article_fallback = attempt_extraction && article.is_none();
    let text_content = extract_content(&body_text, extract_mode, passthrough, article.as_deref())?;

    let content_length = text_content.chars().count();
    let text_content = if content_length > max_chars {
        let mut truncated: String = text_content.chars().take(max_chars).collect();
        truncated.push_str(&format!(
            "\n\n[... Content truncated: {} / {} characters ...]",
            max_chars, content_length
        ));
        truncated
    } else {
        text_content
    };

    let text_content = attach_body_note(extract_mode, passthrough, article_fallback, &text_content);

    let output = WebFetchOutput {
        url,
        title,
        text_content,
        content_length,
        encoding: encoding_label,
        final_url: final_url_field(&original_url, &current, hops),
    };

    let json = serde_json::to_string_pretty(&output).map_err(|e| e.to_string())?;
    Ok(CallToolResult::success(vec![
        rmcp::model::ContentBlock::text(json),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_strip_html_tags() {
        let html = "<html><head><title>Test</title></head><body><p>Hello</p><script>var x=1;</script><p>World</p></body></html>";
        let text = strip_html_tags(html);
        assert!(!text.contains("<"));
        assert!(!text.contains("var x=1"));
        assert!(text.contains("Hello"));
        assert!(text.contains("World"));
    }

    #[test]
    fn test_strip_html_tags_with_style() {
        let html = "<p>Before</p><style>body{color:red}</style><p>After</p>";
        let text = strip_html_tags(html);
        assert!(text.contains("Before"));
        assert!(!text.contains("body{color:red}"));
        assert!(text.contains("After"));
    }

    #[test]
    fn test_extract_title() {
        let html = "<html><head><title>Test Title</title></head><body></body></html>";
        let title = extract_title(html);
        assert_eq!(title, "Test Title");
    }

    #[test]
    fn test_extract_title_entities() {
        let html = "<html><head><title>Foo &amp; Bar</title></head><body></body></html>";
        let title = extract_title(html);
        assert_eq!(title, "Foo & Bar");
    }

    #[test]
    fn test_extract_attr_basic() {
        assert_eq!(
            extract_attr(r#"href="https://example.com""#, "href"),
            "https://example.com"
        );
        assert_eq!(extract_attr(r#"src='img.png'"#, "src"), "img.png");
        assert_eq!(
            extract_attr(r#"data-href="evil" href="good""#, "href"),
            "good"
        );
    }

    #[test]
    fn test_html_to_markdown_ordered_list() {
        let html = "<ol><li>First</li><li>Second</li><li>Third</li></ol>";
        let md = html_to_markdown(html);
        assert!(md.contains("1. First"));
        assert!(md.contains("2. Second"));
        assert!(md.contains("3. Third"));
    }

    /// ARCNET-02: `<a href>` must keep its target (and image links already did).
    #[test]
    fn arcnet02_markdown_keeps_link_targets() {
        let md = html_to_markdown(
            r#"<p>Read the <a href="https://iana.org/domains/example">Learn more</a> page.</p>"#,
        );
        assert!(md.contains("[Learn more](https://iana.org/domains/example)"), "got: {md}");

        let md = html_to_markdown(r#"<a href="/rel">rel</a> <img src="a.png" alt="pic" />"#);
        assert!(md.contains("[rel](/rel)"), "got: {md}");
        assert!(md.contains("![pic](a.png)"), "got: {md}");

        // Closing tags in general now resolve: paragraphs separate, bold closes.
        let md = html_to_markdown("<p>one</p><p>two</p>");
        assert!(md.contains("one"));
        assert!(md.contains("two"));
        assert_ne!(md, "onetwo");
    }

    #[test]
    fn test_attach_body_note() {
        // text mode: extraction note prefix
        let out = attach_body_note("text", false, false, "Hello world");
        assert!(out.starts_with(
            "The content below is main text extracted from the page (extract_mode=text); cite as [title](url) if used"
        ));
        assert!(out.ends_with("Hello world"));

        // markdown mode shares the text wording (plan F2 letter)
        let out = attach_body_note("markdown", false, false, "# Heading");
        assert!(out.starts_with(
            "The content below is main text extracted from the page (extract_mode=text); cite as [title](url) if used"
        ));
        assert!(out.ends_with("# Heading"));

        // html mode: verbatim wording
        let out = attach_body_note("html", false, false, "<html>raw</html>");
        assert!(out.starts_with(
            "The content below is the raw HTML response verbatim (extract_mode=html); cite as [title](url) if used"
        ));
        assert!(out.ends_with("<html>raw</html>"));

        // empty body: explicit message instead of the empty string
        let out = attach_body_note("text", false, false, "");
        assert_eq!(out, "The response body is empty");
        let out = attach_body_note("html", false, false, "  \n \t ");
        assert_eq!(out, "The response body is empty");
    }

    #[test]
    fn test_attach_body_note_passthrough_wording() {
        // P0-2: passthrough responses say the body is verbatim, not extracted
        let out = attach_body_note("text", true, false, "a < b");
        assert!(out.starts_with(
            "The content below is the full response body verbatim (extract_mode=text, plain-text content type); cite as [title](url) if used"
        ));
        assert!(out.ends_with("a < b"));
        assert!(!out.contains("main text extracted"));

        // html mode keeps its own wording even if the flag is set (text-only)
        let out = attach_body_note("html", true, false, "<html>raw</html>");
        assert!(out.starts_with(
            "The content below is the raw HTML response verbatim (extract_mode=html); cite as [title](url) if used"
        ));

        // empty body keeps the explicit message regardless of the flag
        assert_eq!(
            attach_body_note("text", true, false, "   "),
            "The response body is empty"
        );
    }

    #[test]
    fn test_attach_body_note_javascript_hint() {
        // failed article extraction + empty text: JavaScript hint replaces the
        // plain empty-body message
        let hint = "No extractable content was found; the page may require JavaScript to render.";
        assert_eq!(attach_body_note("text", false, true, ""), hint);
        assert_eq!(attach_body_note("text", false, true, "  \n \t "), hint);

        // failed extraction with non-empty fallback text keeps the standard note
        let out = attach_body_note("text", false, true, "stripped page text");
        assert!(out.starts_with(
            "The content below is main text extracted from the page (extract_mode=text); cite as [title](url) if used"
        ));
        assert!(out.ends_with("stripped page text"));

        // no failed attempt: the previous empty-body message is unchanged
        assert_eq!(
            attach_body_note("text", false, false, ""),
            "The response body is empty"
        );
        assert_eq!(
            attach_body_note("html", false, false, " "),
            "The response body is empty"
        );
        assert_eq!(
            attach_body_note("text", true, false, ""),
            "The response body is empty"
        );
    }

    #[test]
    fn test_is_passthrough_content_type() {
        assert!(is_passthrough_content_type(Some("text/plain")));
        assert!(is_passthrough_content_type(Some(
            "text/plain; charset=utf-8"
        )));
        assert!(is_passthrough_content_type(Some("text/markdown")));
        assert!(is_passthrough_content_type(Some(
            "TEXT/MARKDOWN; charset=UTF-8"
        )));
        assert!(!is_passthrough_content_type(Some("text/html")));
        assert!(!is_passthrough_content_type(Some("text/xml")));
        assert!(!is_passthrough_content_type(Some("application/json")));
        assert!(!is_passthrough_content_type(None));
    }

    #[test]
    fn test_extract_content_passthrough_and_defaults() {
        // text/plain body is returned byte-for-byte when passthrough is set
        let plain = "value < 10 && value > 5\nsecond line";
        assert_eq!(extract_content(plain, "text", true, None).unwrap(), plain);
        // without the flag the HTML stripper mangles it -> proves the flag
        // is what preserves the body
        assert_ne!(extract_content(plain, "text", false, None).unwrap(), plain);

        // application/json keeps the previous behaviour (no passthrough)
        let json = "{\"key\": \"value\"}";
        assert_eq!(extract_content(json, "text", false, None).unwrap(), json);

        // html / markdown modes ignore the passthrough flag
        assert_eq!(
            extract_content("<p>Hello</p>", "html", true, None).unwrap(),
            "<p>Hello</p>"
        );
        assert!(extract_content("<p>Hello</p>", "markdown", true, None)
            .unwrap()
            .contains("Hello"));

        // unknown mode still errors
        assert!(extract_content("x", "pdf", false, None).is_err());
    }

    #[test]
    fn test_extract_content_article_and_fallback() {
        let html = "<html><body><nav>NAV NOISE</nav><p>Body text</p></body></html>";

        // an extracted article replaces the whole-page text in text mode
        assert_eq!(
            extract_content(html, "text", false, Some("ARTICLE TEXT")).unwrap(),
            "ARTICLE TEXT"
        );

        // without one, text mode keeps the previous stripping: the fallback
        // path is byte-for-byte the pre-P2-⑥ behaviour
        let stripped = extract_content(html, "text", false, None).unwrap();
        assert_eq!(stripped, strip_html_tags(html));
        assert!(stripped.contains("Body text"));
        assert!(stripped.contains("NAV NOISE"));

        // html and markdown modes ignore the article
        assert_eq!(
            extract_content(html, "html", false, Some("ARTICLE TEXT")).unwrap(),
            html
        );
        assert!(
            !extract_content(html, "markdown", false, Some("ARTICLE TEXT"))
                .unwrap()
                .contains("ARTICLE TEXT")
        );

        // passthrough still takes precedence over the article
        assert_eq!(
            extract_content("plain < text", "text", true, Some("ARTICLE TEXT")).unwrap(),
            "plain < text"
        );
    }

    #[test]
    fn test_is_html_content_type() {
        assert!(is_html_content_type(Some("text/html")));
        assert!(is_html_content_type(Some("text/html; charset=utf-8")));
        assert!(is_html_content_type(Some("TEXT/HTML")));
        assert!(is_html_content_type(Some(" text/html ; charset=UTF-8")));
        assert!(is_html_content_type(Some("application/xhtml+xml")));
        assert!(is_html_content_type(Some(
            "Application/XHTML+XML; charset=UTF-8"
        )));
        assert!(!is_html_content_type(Some("application/json")));
        assert!(!is_html_content_type(Some("text/plain")));
        assert!(!is_html_content_type(Some("text/xml")));
        assert!(!is_html_content_type(None));
    }

    #[test]
    fn test_should_attempt_extraction_gate() {
        assert_eq!(MAX_EXTRACTION_BYTES, 8 * 1024 * 1024);
        assert!(should_attempt_extraction("text", false, true, 1024));
        assert!(should_attempt_extraction(
            "text",
            false,
            true,
            MAX_EXTRACTION_BYTES
        ));
        // an empty body still goes through the extractor so that a blank page
        // can report the JavaScript hint
        assert!(should_attempt_extraction("text", false, true, 0));
        assert!(!should_attempt_extraction(
            "text",
            false,
            true,
            MAX_EXTRACTION_BYTES + 1
        ));
        // passthrough bodies, non-text modes and non-HTML types never qualify
        assert!(!should_attempt_extraction("text", true, true, 1024));
        assert!(!should_attempt_extraction("markdown", false, true, 1024));
        assert!(!should_attempt_extraction("html", false, true, 1024));
        assert!(!should_attempt_extraction("text", false, false, 1024));
    }

    #[test]
    fn test_extract_article_text_positive() {
        // Article page with nav/header/aside/footer noise: the extractor keeps
        // the article paragraphs and drops the surrounding chrome.
        let mut paragraphs = String::new();
        for i in 1..=6 {
            paragraphs.push_str(&format!(
                "<p>Paragraph {} explains in detail why the mechanism works, with enough words that the readability heuristics score the container as the article candidate.</p>",
                i
            ));
        }
        let html = format!(
            "<html><head><title>Fixture Page</title></head><body>\
             <header>SITE HEADER</header>\
             <nav><a href=\"/\">HOME</a> <a href=\"/about\">ABOUT</a></nav>\
             <div id=\"content\"><article><h1>Real Article</h1>{}</article></div>\
             <aside>RELATED LINKS</aside>\
             <footer>COPYRIGHT FOOTER</footer>\
             </body></html>",
            paragraphs
        );
        let text = extract_article_text(&html).expect("the article fixture must extract");
        assert!(text.contains("Paragraph 1 explains"));
        assert!(text.contains("Paragraph 6 explains"));
        assert!(!text.contains("SITE HEADER"));
        assert!(!text.contains("COPYRIGHT FOOTER"));
        assert!(!text.contains("RELATED LINKS"));
    }

    #[test]
    fn test_extract_article_text_negative() {
        // Empty page and JavaScript-only shell are the fallback triggers.
        assert_eq!(extract_article_text("<html><body></body></html>"), None);
        let shell = "<html><head><title>App</title></head><body>\
                     <div id=\"root\"></div>\
                     <script>window.__APP__ = {};</script>\
                     </body></html>";
        assert_eq!(extract_article_text(shell), None);
    }

    #[test]
    fn test_is_redirect_status() {
        for status in [301, 302, 303, 307, 308] {
            assert!(is_redirect_status(
                reqwest::StatusCode::from_u16(status).unwrap()
            ));
        }
        for status in [200, 204, 300, 304, 305, 306, 400, 500] {
            assert!(!is_redirect_status(
                reqwest::StatusCode::from_u16(status).unwrap()
            ));
        }
    }

    #[test]
    fn test_plan_hop_stops_on_non_redirect_or_missing_location() {
        let base = url::Url::parse("https://example.com/dir/page").unwrap();
        assert_eq!(
            plan_hop(reqwest::StatusCode::OK, None, &base, 0),
            HopDecision::StopFinal
        );
        assert_eq!(
            plan_hop(reqwest::StatusCode::MOVED_PERMANENTLY, None, &base, 0),
            HopDecision::StopFinal
        );
        assert_eq!(
            plan_hop(reqwest::StatusCode::MOVED_PERMANENTLY, Some(""), &base, 0),
            HopDecision::StopFinal
        );
        assert_eq!(
            plan_hop(
                reqwest::StatusCode::MOVED_PERMANENTLY,
                Some("   "),
                &base,
                0
            ),
            HopDecision::StopFinal
        );
        // 304 with a Location is not followed either: it falls through to the
        // existing non-2xx error path.
        assert_eq!(
            plan_hop(reqwest::StatusCode::NOT_MODIFIED, Some("/next"), &base, 0),
            HopDecision::StopFinal
        );
    }

    #[test]
    fn test_plan_hop_follows_and_joins_locations() {
        let base = url::Url::parse("https://example.com/dir/page").unwrap();
        let cases = [
            ("https://cdn.example.com/a", "https://cdn.example.com/a"),
            ("/next", "https://example.com/next"),
            ("sibling", "https://example.com/dir/sibling"),
            ("//other.example.com/x", "https://other.example.com/x"),
            ("?q=1", "https://example.com/dir/page?q=1"),
        ];
        for (location, expected) in cases {
            assert_eq!(
                plan_hop(reqwest::StatusCode::FOUND, Some(location), &base, 0),
                HopDecision::Follow(url::Url::parse(expected).unwrap()),
                "location '{}'",
                location
            );
        }

        // Surrounding whitespace is trimmed before joining.
        assert_eq!(
            plan_hop(
                reqwest::StatusCode::TEMPORARY_REDIRECT,
                Some("  /next  "),
                &base,
                0
            ),
            HopDecision::Follow(url::Url::parse("https://example.com/next").unwrap())
        );

        // "ht tp://" is not an absolute URL to the WHATWG parser (a space is
        // not a valid scheme character), so it resolves as a same-host path
        // with the space percent-encoded; the next hop re-validates it like
        // any other target before a request goes out.
        assert_eq!(
            plan_hop(reqwest::StatusCode::FOUND, Some("ht tp://"), &base, 0),
            HopDecision::Follow(url::Url::parse("https://example.com/dir/ht%20tp://").unwrap())
        );
    }

    #[test]
    fn test_plan_hop_rejects_unresolvable_location() {
        let base = url::Url::parse("https://example.com/dir/page").unwrap();
        for location in ["http://", "http://[::1"] {
            assert!(
                matches!(
                    plan_hop(reqwest::StatusCode::FOUND, Some(location), &base, 0),
                    HopDecision::BadLocation(_)
                ),
                "location '{}' must be rejected as unresolvable",
                location
            );
        }
    }

    #[test]
    fn test_plan_hop_enforces_hop_budget() {
        assert_eq!(MAX_REDIRECTS, 5, "plan sets the hop budget to 5");
        let base = url::Url::parse("https://example.com/").unwrap();
        let location = Some("/next");
        assert!(matches!(
            plan_hop(
                reqwest::StatusCode::MOVED_PERMANENTLY,
                location,
                &base,
                MAX_REDIRECTS - 1
            ),
            HopDecision::Follow(_)
        ));
        for hops in [MAX_REDIRECTS, MAX_REDIRECTS + 1] {
            assert_eq!(
                plan_hop(
                    reqwest::StatusCode::MOVED_PERMANENTLY,
                    location,
                    &base,
                    hops
                ),
                HopDecision::TooMany
            );
        }
    }

    #[tokio::test]
    async fn test_redirect_targets_are_revalidated_and_refused() {
        // Redirect targets run through the same `validate_url` chain as the
        // first hop: loopback, private, link-local and non-http(s) targets are
        // all refused before any request is sent.
        let targets = [
            "http://127.0.0.1/",
            "http://127.0.0.1:8080/",
            "http://localhost/",
            "http://169.254.169.254/latest/meta-data",
            "http://[::1]/",
            "http://10.0.0.1/",
            "http://10.0.0.1:8080/",
            "http://192.168.1.1/",
            "file:///etc/passwd",
            "ftp://example.com/",
        ];
        for target in targets {
            assert!(
                validate_url(target).await.is_err(),
                "redirect target '{}' must be refused",
                target
            );
        }
    }

    #[tokio::test]
    async fn test_protocol_relative_private_location_rejected() {
        // "//127.0.0.1/" is joined with the base scheme first; the joined
        // target is exactly what the next hop's `validate_url` sees.
        let base = url::Url::parse("http://example.com/page").unwrap();
        let next = match plan_hop(reqwest::StatusCode::FOUND, Some("//127.0.0.1/"), &base, 0) {
            HopDecision::Follow(next) => next,
            other => panic!("expected the protocol-relative location to be followed: {other:?}"),
        };
        assert_eq!(next.as_str(), "http://127.0.0.1/");
        assert!(validate_url(next.as_str()).await.is_err());
    }

    #[tokio::test]
    async fn test_non_http_scheme_location_rejected() {
        let base = url::Url::parse("https://example.com/page").unwrap();
        for (location, scheme) in [
            ("javascript:alert(1)", "javascript"),
            ("data:text/plain,hello", "data"),
        ] {
            let next = match plan_hop(reqwest::StatusCode::FOUND, Some(location), &base, 0) {
                HopDecision::Follow(next) => next,
                other => panic!("expected '{location}' to resolve as an absolute URL: {other:?}"),
            };
            assert_eq!(next.scheme(), scheme);
            assert!(
                validate_url(next.as_str()).await.is_err(),
                "'{location}' must be refused by the next hop"
            );
        }
    }

    #[test]
    fn test_final_url_field() {
        let original = url::Url::parse("https://example.com/a").unwrap();
        let other = url::Url::parse("https://example.com/b").unwrap();
        // No hop followed: never reported, even if the URLs differ.
        assert_eq!(final_url_field(&original, &other, 0), None);
        // A chain that lands back on the original URL reports nothing.
        assert_eq!(final_url_field(&original, &original, 2), None);
        assert_eq!(
            final_url_field(&original, &other, 1),
            Some("https://example.com/b".to_string())
        );
    }

    #[test]
    fn test_build_http_client_accepts_validated_url() {
        let shared = ValidatedUrl {
            url: url::Url::parse("https://example.com/").unwrap(),
            pinned_addrs: Vec::new(),
        };
        assert!(build_http_client(&shared).is_ok());

        let pinned = ValidatedUrl {
            url: url::Url::parse("https://example.com/").unwrap(),
            pinned_addrs: vec![std::net::SocketAddr::new(
                std::net::IpAddr::V4(std::net::Ipv4Addr::new(93, 184, 216, 34)),
                443,
            )],
        };
        assert!(build_http_client(&pinned).is_ok());
    }

    #[test]
    fn test_redirect_red_line_comment_present() {
        // Plan check: the manual-follow path must keep the comment banning
        // reqwest automatic redirect policies (those skip per-hop validation)
        // and the explicit Policy::none() it relies on.
        let source = include_str!("web_fetch.rs");
        assert!(source.contains("Policy::none()"));
        assert!(source.contains("Policy::limited"));
        assert!(source.contains("Policy::default"));
    }
}

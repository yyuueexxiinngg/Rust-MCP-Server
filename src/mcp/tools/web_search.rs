// Portions derived from Kimi Code
// (packages/agent-core/src/tools/builtin/web/web-search.ts), MIT License,
// Copyright (c) 2026 Moonshot AI: the error-category label strings below are
// identical to that implementation's classifySearchError. The pluggable backend
// (DuckDuckGo default + Moonshot-compatible remote API with DuckDuckGo
// fallback) follows the request/response shape of that implementation's
// (packages/agent-core/src/tools/providers/moonshot-web-search.ts), MIT License.
use crate::mcp::state::ServerState;
use crate::utils::html_utils::html_entity_decode;
use crate::utils::http_utils::shared_http_client;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock};

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WebSearchParams {
    #[schemars(description = "Search query (required, max 500 chars)")]
    pub query: String,
    #[schemars(
        description = "Number of results to return (1-20, default: 10)",
        range(min = 1, max = 20)
    )]
    pub num_results: Option<usize>,
    #[schemars(
        description = "Region code for search results (e.g. cn, us); DuckDuckGo backend only"
    )]
    pub region: Option<String>,
    #[schemars(
        description = "Language code for search results (e.g. zh-CN, en-US); DuckDuckGo backend only"
    )]
    pub language: Option<String>,
}

#[derive(Debug, Serialize)]
struct SearchResult {
    title: String,
    url: String,
    snippet: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    site_name: Option<String>,
}

#[derive(Debug, Serialize)]
struct WebSearchOutput {
    results: Vec<SearchResult>,
    query: String,
    total_results: usize,
    provider: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

/// Search backends this tool can use.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SearchProvider {
    /// Default: no credential required, DuckDuckGo HTML endpoint.
    DuckDuckGo,
    /// Remote Moonshot-compatible search API; any failure falls back to DuckDuckGo.
    Moonshot,
}

impl SearchProvider {
    fn as_str(&self) -> &'static str {
        match self {
            SearchProvider::DuckDuckGo => "duckduckgo",
            SearchProvider::Moonshot => "moonshot",
        }
    }
}

/// Backend selection resolved from the configuration for one search call.
struct BackendConfig {
    provider: SearchProvider,
    endpoint: Option<String>,
    api_key: Option<String>,
}

/// Resolve the configured backend into a usable selection (pure).
///
/// `moonshot` requires both an endpoint and a key. When either is missing (the
/// configuration validator already rejects that combination at startup, kept
/// defensive here) the call degrades to DuckDuckGo and no credential is kept.
fn resolve_backend(provider: &str, url: Option<&str>, key: Option<&str>) -> BackendConfig {
    let endpoint = url.map(str::trim).filter(|value| !value.is_empty());
    let api_key = key.map(str::trim).filter(|value| !value.is_empty());
    if provider.trim().eq_ignore_ascii_case("moonshot") {
        if let (Some(endpoint), Some(api_key)) = (endpoint, api_key) {
            return BackendConfig {
                provider: SearchProvider::Moonshot,
                endpoint: Some(endpoint.to_string()),
                api_key: Some(api_key.to_string()),
            };
        }
    }
    BackendConfig {
        provider: SearchProvider::DuckDuckGo,
        endpoint: None,
        api_key: None,
    }
}

/// Upper bound for a remote search response body. The body is consumed as a
/// stream and aborted past this size, so an endpoint without a Content-Length
/// header cannot force unbounded buffering (P2-⑦ T6).
const MAX_API_RESPONSE_BYTES: usize = 1024 * 1024;

/// Primary-backend failure reduced to the two fields that are safe to log: an
/// error category and an optional HTTP status code. It deliberately carries no
/// response body, no request header and no API key, so a log line built from it
/// cannot leak any of those (P2-⑦ T2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BackendFailure {
    category: &'static str,
    status: Option<u16>,
}

impl BackendFailure {
    fn from_transport(error: &reqwest::Error) -> Self {
        Self {
            category: if error.is_timeout() {
                "timeout"
            } else {
                "network"
            },
            status: None,
        }
    }

    fn from_status(status: reqwest::StatusCode) -> Self {
        Self {
            category: if status == reqwest::StatusCode::UNAUTHORIZED
                || status == reqwest::StatusCode::FORBIDDEN
            {
                "authentication"
            } else {
                "status"
            },
            status: Some(status.as_u16()),
        }
    }

    fn response() -> Self {
        Self {
            category: "response",
            status: None,
        }
    }
}

/// Warn text for a primary-backend failure that falls back to DuckDuckGo. Only
/// the provider, the error category and the HTTP status code are included —
/// never request headers, the API key or any part of the remote body.
fn build_fallback_warn(provider: SearchProvider, category: &str, status: Option<u16>) -> String {
    match status {
        Some(code) => format!(
            "Web search backend '{}' unavailable ({}; HTTP {}), falling back to '{}'",
            provider.as_str(),
            category,
            code,
            SearchProvider::DuckDuckGo.as_str()
        ),
        None => format!(
            "Web search backend '{}' unavailable ({}), falling back to '{}'",
            provider.as_str(),
            category,
            SearchProvider::DuckDuckGo.as_str()
        ),
    }
}

/// Append one response chunk while enforcing [`MAX_API_RESPONSE_BYTES`]. A
/// rejected chunk is not appended, so the buffer stays bounded.
fn accumulate_body(body: &mut Vec<u8>, chunk: &[u8]) -> Result<(), BackendFailure> {
    if body.len() + chunk.len() > MAX_API_RESPONSE_BYTES {
        return Err(BackendFailure::response());
    }
    body.extend_from_slice(chunk);
    Ok(())
}

/// Read a response body with a hard size cap, chunk by chunk.
async fn read_body_capped(response: reqwest::Response) -> Result<String, BackendFailure> {
    let mut response = response;
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| BackendFailure::from_transport(&e))?
    {
        accumulate_body(&mut body, &chunk)?;
    }
    String::from_utf8(body).map_err(|_| BackendFailure::response())
}

/// Response envelope of the Moonshot-compatible search API.
#[derive(Debug, Deserialize)]
struct MoonshotSearchResponse {
    #[serde(default)]
    search_results: Vec<MoonshotSearchResult>,
}

#[derive(Debug, Deserialize)]
struct MoonshotSearchResult {
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    snippet: String,
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    site_name: Option<String>,
}

/// Map a Moonshot-compatible search response to results (pure).
///
/// Contract: only HTTP 200 with a well-formed JSON body is `Ok`; any other
/// status or malformed payload is `Err` (which triggers the DuckDuckGo
/// fallback). Error text never echoes the response body.
fn parse_moonshot_response(status: u16, body: &str) -> Result<Vec<SearchResult>, String> {
    if status != 200 {
        return Err(format!(
            "Search failed: upstream search returned status {}",
            status
        ));
    }
    let payload: MoonshotSearchResponse = serde_json::from_str(body)
        .map_err(|_| "Search failed: malformed response payload".to_string())?;
    Ok(payload
        .search_results
        .into_iter()
        .map(|item| SearchResult {
            title: item.title,
            url: item.url,
            snippet: item.snippet,
            date: item.date,
            site_name: item.site_name,
        })
        .collect())
}

/// Apply the caller's `num_results` limit after parsing (`num_results` is
/// clamped to 1-20 by the caller, matching the DuckDuckGo path).
fn truncate_results(mut results: Vec<SearchResult>, num_results: usize) -> Vec<SearchResult> {
    results.truncate(num_results);
    results
}

/// Query the configured Moonshot-compatible endpoint with `{"text_query": ...}`
/// and a Bearer credential. Any failure is reduced to a log-safe
/// [`BackendFailure`]; the remote body is never propagated.
async fn search_moonshot(
    client: &reqwest::Client,
    config: &BackendConfig,
    query: &str,
    num_results: usize,
) -> Result<Vec<SearchResult>, BackendFailure> {
    let endpoint = config
        .endpoint
        .as_deref()
        .ok_or_else(BackendFailure::response)?;
    let api_key = config
        .api_key
        .as_deref()
        .ok_or_else(BackendFailure::response)?;

    let response = client
        .post(endpoint)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {}", api_key),
        )
        .json(&serde_json::json!({ "text_query": query }))
        .send()
        .await
        .map_err(|e| BackendFailure::from_transport(&e))?;

    let status = response.status();
    if !status.is_success() {
        return Err(BackendFailure::from_status(status));
    }

    let body = read_body_capped(response).await?;
    let results =
        parse_moonshot_response(status.as_u16(), &body).map_err(|_| BackendFailure::response())?;
    Ok(truncate_results(results, num_results))
}

/// Notice attached when the configured backend failed and DuckDuckGo supplied
/// the results; every notice precedes the regular result note.
const FALLBACK_NOTICE: &str =
    "The configured search provider was unavailable; these results are from the DuckDuckGo fallback.";

/// P3-5: notice for the DuckDuckGo fallback succeeding with zero results while
/// the primary backend also failed — the empty set cannot be trusted to mean
/// "the query has no matches" in that state.
fn fallback_empty_warning(category: &str) -> String {
    format!(
        "Warning: the configured provider was unavailable ({}) and the DuckDuckGo fallback returned no results; the empty result set may reflect a backend/network failure rather than a genuinely empty query.",
        category
    )
}

/// P3-5: notice for a DuckDuckGo page that neither parsed into results nor
/// confirmed an empty result set — an anti-bot challenge or a proxy error page
/// (observed as an HTTP 202 challenge body) looks exactly like this.
const DDG_UNRECOGNIZED_PAGE_WARNING: &str = "Warning: the search backend returned no parseable results for an unrecognizable page (possible anti-bot challenge or network problem); zero results were not confirmed by the backend.";

/// Results plus the notices that must accompany them, from one backend.
#[derive(Debug)]
struct SearchOutcome {
    results: Vec<SearchResult>,
    provider: SearchProvider,
    notices: Vec<String>,
}

/// Run the configured backend first, then DuckDuckGo when it fails. Notices
/// are only produced here for the fallback path: the fallback announcement, and
/// a stronger warning when the fallback also came back empty (P3-5).
async fn search_with_fallback<P, F>(primary: P, fallback: F) -> Result<SearchOutcome, String>
where
    P: std::future::Future<Output = Result<Vec<SearchResult>, BackendFailure>>,
    F: std::future::Future<Output = Result<SearchOutcome, String>>,
{
    match primary.await {
        Ok(results) => Ok(SearchOutcome {
            results,
            provider: SearchProvider::Moonshot,
            notices: Vec::new(),
        }),
        Err(failure) => {
            tracing::warn!(
                "{}",
                build_fallback_warn(SearchProvider::Moonshot, failure.category, failure.status)
            );
            match fallback.await {
                Ok(mut outcome) => {
                    outcome.notices.insert(0, FALLBACK_NOTICE.to_string());
                    if outcome.results.is_empty() {
                        outcome
                            .notices
                            .push(fallback_empty_warning(failure.category));
                    }
                    Ok(outcome)
                }
                Err(error) => Err(error),
            }
        }
    }
}

/// The DuckDuckGo empty-page heuristic (P3-5): a normal zero-result page still
/// carries one of two markers — the `result__a` class of the result markup, or
/// a case-insensitive "no results" phrase from the localized empty-result
/// page. When neither marker is present the zero results were not confirmed by
/// the backend (`None` = no warning needed).
fn duckduckgo_empty_page_warning(body: &str) -> Option<String> {
    let has_result_markup = body.contains("result__a");
    let has_no_results_phrase = body.to_ascii_lowercase().contains("no results");
    if has_result_markup || has_no_results_phrase {
        None
    } else {
        Some(DDG_UNRECOGNIZED_PAGE_WARNING.to_string())
    }
}

/// Build the DuckDuckGo outcome for one response body (pure, so tests can pin
/// the three empty/non-empty page states without a network).
fn duckduckgo_outcome_from_html(body: &str, max_results: usize) -> SearchOutcome {
    let results = parse_duckduckgo_html(body, max_results);
    let mut notices = Vec::new();
    if results.is_empty() {
        if let Some(warning) = duckduckgo_empty_page_warning(body) {
            notices.push(warning);
        }
    }
    SearchOutcome {
        results,
        provider: SearchProvider::DuckDuckGo,
        notices,
    }
}

/// F1: note attached to search output — empty-result notice or citation reminder.
fn note_for_results(result_count: usize) -> Option<String> {
    if result_count == 0 {
        Some("No search results found.".to_string())
    } else {
        Some(
            "When you rely on a result, cite it inline as a markdown link [title](url)".to_string(),
        )
    }
}

/// Compose the final `note`: the notices (in order) precede the regular result
/// note.
fn compose_note(result_count: usize, notices: &[String]) -> Option<String> {
    let base = note_for_results(result_count)?;
    if notices.is_empty() {
        return Some(base);
    }
    let mut parts = notices.to_vec();
    parts.push(base);
    Some(parts.join(" "))
}

/// P1-4: category attached to a search failure so the model can decide
/// whether to retry or surface the error. The dimension set and the label
/// strings mirror Kimi Code's classifySearchError (timeout / authentication /
/// network / fallback); see the file header for the MIT attribution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchErrorCategory {
    Timeout,
    Network,
    Authentication,
    Other,
}

/// P1-4: prefix the category onto the original detail text, which is always
/// preserved so the underlying cause stays visible.
fn classify_search_error(category: SearchErrorCategory, detail: &str) -> String {
    match category {
        SearchErrorCategory::Timeout => format!("Search timed out: {}", detail),
        SearchErrorCategory::Network => format!("Search failed (network): {}", detail),
        SearchErrorCategory::Authentication => {
            format!("Search failed (authentication): {}", detail)
        }
        SearchErrorCategory::Other => format!("Search failed: {}", detail),
    }
}

/// P1-4: 401/403 map to the authentication category, every other non-success
/// status falls back to the generic one.
fn category_for_status(status: reqwest::StatusCode) -> SearchErrorCategory {
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        SearchErrorCategory::Authentication
    } else {
        SearchErrorCategory::Other
    }
}

/// P1-4: transport failures are timeouts when reqwest reports one, network
/// failures otherwise.
fn category_for_transport_error(e: &reqwest::Error) -> SearchErrorCategory {
    if e.is_timeout() {
        SearchErrorCategory::Timeout
    } else {
        SearchErrorCategory::Network
    }
}

fn url_encode(s: &str) -> String {
    let mut result = String::with_capacity(s.len() * 3);
    for byte in s.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                result.push(byte as char);
            }
            b' ' => result.push('+'),
            _ => {
                result.push('%');
                result.push(hex_char(byte >> 4));
                result.push(hex_char(byte & 0x0F));
            }
        }
    }
    result
}

fn hex_char(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        _ => (b'A' + (n - 10)) as char,
    }
}

static TITLE_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r#"<a[^>]*class="result__a"[^>]*href="([^"]*)"[^>]*>([^<]*)</a>"#).unwrap()
});
static SNIPPET_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r#"<a[^>]*class="result__snippet"[^>]*>([^<]*)</a>"#).unwrap()
});

fn parse_duckduckgo_html(html: &str, max_results: usize) -> Vec<SearchResult> {
    let title_matches: Vec<_> = TITLE_RE.captures_iter(html).collect();
    let snippet_matches: Vec<_> = SNIPPET_RE.captures_iter(html).collect();

    let count = title_matches.len().min(max_results);
    let mut results = Vec::with_capacity(count);

    for title_match in title_matches.iter().take(count) {
        let url = title_match
            .get(1)
            .map(|m| m.as_str().to_string())
            .unwrap_or_default();
        let title = title_match
            .get(2)
            .map(|m| html_entity_decode(m.as_str()))
            .unwrap_or_default();
        let title_end = title_match.get(0).map(|m| m.end()).unwrap_or(0);

        // Find the snippet that appears closest after this title
        let snippet = snippet_matches
            .iter()
            .filter(|sm| {
                let sm_start = sm.get(0).map(|m| m.start()).unwrap_or(0);
                sm_start >= title_end
            })
            .min_by_key(|sm| {
                let sm_start = sm.get(0).map(|m| m.start()).unwrap_or(0);
                (sm_start as i64 - title_end as i64).abs()
            })
            .and_then(|sm| sm.get(1).map(|m| html_entity_decode(m.as_str())))
            .unwrap_or_default();
        results.push(SearchResult {
            title,
            url,
            snippet,
            date: None,
            site_name: None,
        });
    }

    results
}

/// Build the DuckDuckGo HTML search URL. `region`/`language` only exist on this
/// backend; the Moonshot contract has no equivalent parameter.
fn build_duckduckgo_url(query: &str, region: Option<&str>, language: Option<&str>) -> String {
    let mut search_url = format!("https://html.duckduckgo.com/html/?q={}", url_encode(query));
    if let (Some(region), Some(language)) = (region, language) {
        let encoded_region = percent_encoding::utf8_percent_encode(
            &region.to_lowercase(),
            percent_encoding::NON_ALPHANUMERIC,
        )
        .to_string();
        let encoded_language = percent_encoding::utf8_percent_encode(
            &language.to_lowercase(),
            percent_encoding::NON_ALPHANUMERIC,
        )
        .to_string();
        search_url.push_str(&format!("&kl={}-{}", encoded_region, encoded_language));
    } else if let Some(region) = region {
        let encoded_region = percent_encoding::utf8_percent_encode(
            &region.to_lowercase(),
            percent_encoding::NON_ALPHANUMERIC,
        )
        .to_string();
        search_url.push_str(&format!("&kl={}", encoded_region));
    }
    search_url
}

/// Query DuckDuckGo's HTML endpoint with up to three attempts (exponential
/// backoff for 5xx/429 and transport errors). Error text keeps the pre-existing
/// four-prefix contract. A success with zero results carries the P3-5 page
/// heuristic notice when the page was unrecognizable.
async fn search_duckduckgo(
    client: &reqwest::Client,
    query: &str,
    num_results: usize,
    region: Option<&str>,
    language: Option<&str>,
) -> Result<SearchOutcome, String> {
    let search_url = build_duckduckgo_url(query, region, language);
    let mut last_error = None;
    for attempt in 0..3 {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(1 << (attempt - 1))).await;
        }
        match client.get(&search_url).send().await {
            Ok(response) => {
                if !response.status().is_success() {
                    let status = response.status();
                    let detail = format!(
                        "status {} {}",
                        status.as_u16(),
                        status.canonical_reason().unwrap_or("Unknown")
                    );
                    let msg = classify_search_error(category_for_status(status), &detail);
                    if status.is_server_error() || status == reqwest::StatusCode::TOO_MANY_REQUESTS
                    {
                        last_error = Some(msg);
                        continue;
                    }
                    return Err(msg);
                }
                let body = response.text().await.map_err(|e| {
                    classify_search_error(
                        category_for_transport_error(&e),
                        &format!("Failed to read search response: {}", e),
                    )
                })?;
                return Ok(duckduckgo_outcome_from_html(&body, num_results));
            }
            Err(e) => {
                last_error = Some(classify_search_error(
                    category_for_transport_error(&e),
                    &e.to_string(),
                ));
            }
        }
    }
    Err(last_error.unwrap_or_else(|| "Search failed after retries".to_string()))
}

pub async fn web_search(
    params: Parameters<WebSearchParams>,
    state: Arc<ServerState>,
) -> Result<CallToolResult, String> {
    let p = params.0;
    let query = p.query.trim().to_string();
    if query.is_empty() {
        return Err("Query must not be empty".to_string());
    }
    if query.chars().count() > 500 {
        return Err("Query must be 500 characters or fewer".to_string());
    }

    // ARCNET-04: the schema pins 1..=20; reject out-of-range values explicitly
    // instead of silently clamping them.
    let num_results = match p.num_results {
        Some(n) if !(1..=20).contains(&n) => {
            return Err(format!("num_results must be between 1 and 20 (got {})", n));
        }
        Some(n) => n,
        None => 10,
    };

    let backend = state
        .get_config_field(|config| {
            resolve_backend(
                &config.web_search_provider,
                config.moonshot_search_url.as_deref(),
                config.moonshot_api_key.as_deref(),
            )
        })
        .await;

    let client = shared_http_client();
    let outcome = match backend.provider {
        SearchProvider::Moonshot => {
            let primary = search_moonshot(client, &backend, &query, num_results);
            let fallback = search_duckduckgo(
                client,
                &query,
                num_results,
                p.region.as_deref(),
                p.language.as_deref(),
            );
            search_with_fallback(primary, fallback).await?
        }
        SearchProvider::DuckDuckGo => {
            search_duckduckgo(
                client,
                &query,
                num_results,
                p.region.as_deref(),
                p.language.as_deref(),
            )
            .await?
        }
    };

    let total_results = outcome.results.len();
    let output = WebSearchOutput {
        results: outcome.results,
        query,
        total_results,
        provider: outcome.provider.as_str(),
        note: compose_note(total_results, &outcome.notices),
    };
    let json = serde_json::to_string_pretty(&output).map_err(|e| e.to_string())?;
    Ok(CallToolResult::success(vec![
        rmcp::model::ContentBlock::text(json),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_result(title: &str) -> SearchResult {
        SearchResult {
            title: title.to_string(),
            url: format!("https://example.com/{}", title),
            snippet: "snippet".to_string(),
            date: None,
            site_name: None,
        }
    }

    #[test]
    fn test_url_encode() {
        assert_eq!(url_encode("hello world"), "hello+world");
        assert_eq!(url_encode("rust & go"), "rust+%26+go");
        assert_eq!(url_encode("C# & C++"), "C%23+%26+C%2B%2B");
        assert!(url_encode("test").contains("test"));
    }

    #[test]
    fn test_html_entity_decode() {
        assert_eq!(html_entity_decode("foo &amp; bar"), "foo & bar");
        assert_eq!(html_entity_decode("&lt;div&gt;"), "<div>");
        assert_eq!(html_entity_decode("&#169;"), "\u{00A9}");
        assert_eq!(html_entity_decode("&#xA9;"), "\u{00A9}");
        assert_eq!(html_entity_decode("&copy;"), "\u{00A9}");
        assert_eq!(html_entity_decode("&#39;"), "'");
        assert_eq!(html_entity_decode("&apos;"), "'");
    }

    #[test]
    fn test_parse_empty_html() {
        let results = parse_duckduckgo_html("", 10);
        assert!(results.is_empty());
    }

    #[test]
    fn test_note_for_results_empty_vs_nonempty() {
        assert_eq!(
            note_for_results(0).as_deref(),
            Some("No search results found.")
        );
        assert_eq!(
            note_for_results(1).as_deref(),
            Some("When you rely on a result, cite it inline as a markdown link [title](url)")
        );
        assert_eq!(note_for_results(5), note_for_results(1));
    }

    #[test]
    fn test_note_field_serialized_at_top_level() {
        // F1: the note is a top-level JSON field, omitted only when None.
        let empty = WebSearchOutput {
            results: Vec::new(),
            query: "nothing".to_string(),
            total_results: 0,
            provider: SearchProvider::DuckDuckGo.as_str(),
            note: note_for_results(0),
        };
        let json = serde_json::to_string(&empty).unwrap();
        assert!(json.contains("\"note\":\"No search results found.\""));

        let hits = WebSearchOutput {
            results: vec![SearchResult {
                title: "t".to_string(),
                url: "https://example.com".to_string(),
                snippet: "s".to_string(),
                date: None,
                site_name: None,
            }],
            query: "q".to_string(),
            total_results: 1,
            provider: SearchProvider::DuckDuckGo.as_str(),
            note: note_for_results(1),
        };
        let json = serde_json::to_string(&hits).unwrap();
        assert!(json.contains("\"note\":\"When you rely on a result, cite it inline as a markdown link [title](url)\""));

        let none = WebSearchOutput {
            results: Vec::new(),
            query: "q".to_string(),
            total_results: 0,
            provider: SearchProvider::DuckDuckGo.as_str(),
            note: None,
        };
        let json = serde_json::to_string(&none).unwrap();
        assert!(!json.contains("note"), "note must be skipped when None");
    }

    #[test]
    fn test_classify_search_error_prefixes() {
        let detail = "upstream detail";
        assert_eq!(
            classify_search_error(SearchErrorCategory::Timeout, detail),
            "Search timed out: upstream detail"
        );        assert_eq!(
            classify_search_error(SearchErrorCategory::Network, detail),
            "Search failed (network): upstream detail"
        );
        assert_eq!(
            classify_search_error(SearchErrorCategory::Authentication, detail),
            "Search failed (authentication): upstream detail"
        );
        assert_eq!(
            classify_search_error(SearchErrorCategory::Other, detail),
            "Search failed: upstream detail"
        );
    }

    #[test]
    fn test_classify_search_error_preserves_original_message() {
        let original = "error sending request for url (https://html.duckduckgo.com/html/?q=rust): operation timed out";
        let classified = classify_search_error(SearchErrorCategory::Timeout, original);
        assert!(classified.starts_with("Search timed out: "));
        assert!(classified.ends_with(original));
    }

    #[test]
    fn test_category_for_status() {
        assert_eq!(
            category_for_status(reqwest::StatusCode::UNAUTHORIZED),
            SearchErrorCategory::Authentication
        );
        assert_eq!(
            category_for_status(reqwest::StatusCode::FORBIDDEN),
            SearchErrorCategory::Authentication
        );
        assert_eq!(
            category_for_status(reqwest::StatusCode::INTERNAL_SERVER_ERROR),
            SearchErrorCategory::Other
        );
        assert_eq!(
            category_for_status(reqwest::StatusCode::TOO_MANY_REQUESTS),
            SearchErrorCategory::Other
        );
    }

    // ------------------------------------------------------------------
    // P2-⑦ pluggable backend
    // ------------------------------------------------------------------

    #[test]
    fn test_provider_as_str() {
        assert_eq!(SearchProvider::DuckDuckGo.as_str(), "duckduckgo");
        assert_eq!(SearchProvider::Moonshot.as_str(), "moonshot");
    }

    #[test]
    fn test_resolve_backend() {
        // Defaults: no endpoint and no key -> DuckDuckGo.
        let ddg = resolve_backend("duckduckgo", None, None);
        assert_eq!(ddg.provider, SearchProvider::DuckDuckGo);
        assert!(ddg.endpoint.is_none());
        assert!(ddg.api_key.is_none());

        // Fully configured -> Moonshot.
        let moonshot = resolve_backend(
            "moonshot",
            Some("https://api.example.com/search"),
            Some("secret-key"),
        );
        assert_eq!(moonshot.provider, SearchProvider::Moonshot);
        assert_eq!(
            moonshot.endpoint.as_deref(),
            Some("https://api.example.com/search")
        );
        assert_eq!(moonshot.api_key.as_deref(), Some("secret-key"));

        // Blank key (defensive view: validate() rejects this at startup) ->
        // DuckDuckGo, and the credential is not retained.
        let degraded = resolve_backend(
            "moonshot",
            Some("https://api.example.com/search"),
            Some("   "),
        );
        assert_eq!(degraded.provider, SearchProvider::DuckDuckGo);
        assert!(degraded.endpoint.is_none());
        assert!(degraded.api_key.is_none());

        // Unknown provider -> DuckDuckGo.
        assert_eq!(
            resolve_backend("bing", Some("https://api.example.com"), Some("k")).provider,
            SearchProvider::DuckDuckGo
        );
    }

    #[test]
    fn test_parse_moonshot_response_maps_fields() {
        let body = r#"{"search_results":[{"site_name":"Example","title":"T1","url":"https://example.com/1","snippet":"S1","date":"2026-01-01"},{"title":"T2","url":"https://example.com/2","snippet":"S2"}]}"#;
        let results = parse_moonshot_response(200, body).unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title, "T1");
        assert_eq!(results[0].url, "https://example.com/1");
        assert_eq!(results[0].snippet, "S1");
        assert_eq!(results[0].date.as_deref(), Some("2026-01-01"));
        assert_eq!(results[0].site_name.as_deref(), Some("Example"));
        // Absent optional fields stay absent.
        assert!(results[1].date.is_none());
        assert!(results[1].site_name.is_none());
    }

    #[test]
    fn test_parse_moonshot_response_empty_and_missing_array() {
        assert!(parse_moonshot_response(200, r#"{"search_results":[]}"#)
            .unwrap()
            .is_empty());
        assert!(parse_moonshot_response(200, "{}").unwrap().is_empty());
    }

    #[test]
    fn test_parse_moonshot_response_rejects_status_and_malformed() {
        // Non-200: the error carries the status but never the remote body.
        let body_echoing_key = r#"{"error":"invalid key sk-live-secret-12345"}"#;
        let err = parse_moonshot_response(401, body_echoing_key).unwrap_err();
        assert!(err.contains("401"));
        assert!(!err.contains("sk-live-secret-12345"));
        assert!(!err.contains("invalid key"));
        assert!(parse_moonshot_response(500, "boom")
            .unwrap_err()
            .contains("500"));

        // Malformed payloads are rejected without echoing the body.
        let err = parse_moonshot_response(200, "not json").unwrap_err();
        assert!(err.contains("malformed"));
        assert!(!err.contains("not json"));
        let err = parse_moonshot_response(200, r#"{"search_results":"nope"}"#).unwrap_err();
        assert!(err.contains("malformed"));
        assert!(!err.contains("nope"));
    }

    #[test]
    fn test_truncate_results_applies_num_results() {
        let three = || vec![sample_result("a"), sample_result("b"), sample_result("c")];
        assert_eq!(truncate_results(three(), 2).len(), 2);
        assert_eq!(truncate_results(three(), 20).len(), 3);
        assert_eq!(truncate_results(three(), 0).len(), 0);

        // End-to-end at the pure level: parse then truncate.
        let body = r#"{"search_results":[{"title":"a"},{"title":"b"},{"title":"c"}]}"#;
        let results = truncate_results(parse_moonshot_response(200, body).unwrap(), 1);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "a");
    }

    #[test]
    fn test_accumulate_body_enforces_response_cap() {
        let mut body = Vec::new();
        accumulate_body(&mut body, &vec![0u8; MAX_API_RESPONSE_BYTES]).unwrap();
        assert_eq!(body.len(), MAX_API_RESPONSE_BYTES);

        let err = accumulate_body(&mut body, &[0u8; 1]).unwrap_err();
        assert_eq!(err.category, "response");
        assert_eq!(
            body.len(),
            MAX_API_RESPONSE_BYTES,
            "an over-cap chunk must not be appended"
        );

        let mut body = Vec::new();
        assert!(accumulate_body(&mut body, &vec![0u8; MAX_API_RESPONSE_BYTES + 1]).is_err());
        assert!(body.is_empty());
    }

    #[test]
    fn test_build_fallback_warn_carries_only_provider_category_status() {
        let warn = build_fallback_warn(SearchProvider::Moonshot, "authentication", Some(401));
        assert!(warn.contains("moonshot"));
        assert!(warn.contains("authentication"));
        assert!(warn.contains("401"));
        assert!(warn.contains("duckduckgo"));

        let warn = build_fallback_warn(SearchProvider::Moonshot, "timeout", None);
        assert!(warn.contains("timeout"));
        assert!(!warn.contains("HTTP"), "no status is reported when unknown");

        // Regression guard for the runtime warn path (P2-⑦ T2): a remote body
        // crafted to echo the credential cannot reach this log line — the
        // function has no body parameter at all.
        let body_echoing_key = "{\"error\":\"invalid key sk-live-secret-12345\"}";
        let warn = build_fallback_warn(SearchProvider::Moonshot, "response", None);
        assert!(!warn.contains("sk-live-secret-12345"));
        assert!(!warn.contains(body_echoing_key));
    }

    #[test]
    fn test_compose_note_with_and_without_fallback() {
        let plain = compose_note(2, &[]).unwrap();
        assert_eq!(
            plain,
            "When you rely on a result, cite it inline as a markdown link [title](url)"
        );
        assert_eq!(compose_note(0, &[]).unwrap(), "No search results found.");

        let with_fallback = compose_note(2, &[FALLBACK_NOTICE.to_string()]).unwrap();
        assert!(with_fallback.starts_with(FALLBACK_NOTICE));
        assert!(with_fallback.ends_with(&plain));

        // Notices keep their order and precede the base note.
        let stacked = compose_note(
            0,
            &[FALLBACK_NOTICE.to_string(), "Warning: second".to_string()],
        )
        .unwrap();
        assert_eq!(
            stacked,
            format!(
                "{} Warning: second No search results found.",
                FALLBACK_NOTICE
            )
        );
    }

    #[test]
    fn test_output_serializes_provider_and_omits_absent_optionals() {
        let output = WebSearchOutput {
            results: vec![sample_result("a")],
            query: "q".to_string(),
            total_results: 1,
            provider: SearchProvider::Moonshot.as_str(),
            note: None,
        };
        let json = serde_json::to_string(&output).unwrap();
        assert!(json.contains("\"provider\":\"moonshot\""));
        assert!(!json.contains("date"), "absent date must be skipped");
        assert!(
            !json.contains("site_name"),
            "absent site_name must be skipped"
        );
        assert!(!json.contains("note"), "note must be skipped when None");
    }

    #[test]
    fn test_build_duckduckgo_url_region_language() {
        assert_eq!(
            build_duckduckgo_url("rust & go", None, None),
            "https://html.duckduckgo.com/html/?q=rust+%26+go"
        );
        assert_eq!(
            build_duckduckgo_url("rust", Some("us"), Some("en")),
            "https://html.duckduckgo.com/html/?q=rust&kl=us-en"
        );
        assert_eq!(
            build_duckduckgo_url("rust", Some("cn"), None),
            "https://html.duckduckgo.com/html/?q=rust&kl=cn"
        );
    }

    /// P3-5: the note distinguishes three DuckDuckGo states — parsed results, a
    /// backend-confirmed empty page, and an unrecognizable empty page (which
    /// must not be presented as a genuine zero-result answer).
    #[test]
    fn test_duckduckgo_zero_result_notes_three_states() {
        // 1) Real result markup parses into results and needs no warning.
        let with_results = r#"<a class="result__a" href="https://example.com/1">First result</a>"#;
        let outcome = duckduckgo_outcome_from_html(with_results, 10);
        assert_eq!(outcome.results.len(), 1);
        assert!(outcome.notices.is_empty());
        let note = compose_note(outcome.results.len(), &outcome.notices).unwrap();
        assert!(note.starts_with("When you rely on a result"), "got: {note}");

        // 2) A page that explicitly confirms zero results → plain empty note.
        let confirmed = "<html><body>No results found.</body></html>";
        let outcome = duckduckgo_outcome_from_html(confirmed, 10);
        assert!(outcome.results.is_empty());
        assert!(outcome.notices.is_empty());
        assert_eq!(
            compose_note(0, &outcome.notices).unwrap(),
            "No search results found."
        );

        // 3) An unrecognizable empty page (anti-bot / proxy page) → warning.
        let unrecognizable = "<html><body><p>challenge</p></body></html>";
        let outcome = duckduckgo_outcome_from_html(unrecognizable, 10);
        assert!(outcome.results.is_empty());
        assert_eq!(outcome.notices.len(), 1);
        let note = compose_note(0, &outcome.notices).unwrap();
        assert!(note.starts_with("Warning:"), "got: {note}");
        assert!(note.ends_with("No search results found."), "got: {note}");

        // The "no results" marker is matched case-insensitively.
        assert!(duckduckgo_empty_page_warning("<p>NO RESULTS</p>").is_none());
        assert!(duckduckgo_empty_page_warning("<p>No Results</p>").is_none());
    }

    #[tokio::test]
    async fn test_search_with_fallback_prefers_primary() {
        let primary = std::future::ready(Ok::<_, BackendFailure>(vec![sample_result("primary")]));
        let fallback = std::future::ready(Ok::<_, String>(SearchOutcome {
            results: vec![sample_result("fallback")],
            provider: SearchProvider::DuckDuckGo,
            notices: Vec::new(),
        }));
        let outcome = search_with_fallback(primary, fallback).await.unwrap();
        assert_eq!(outcome.provider, SearchProvider::Moonshot);
        assert_eq!(outcome.results.len(), 1);
        assert_eq!(outcome.results[0].title, "primary");
        assert!(outcome.notices.is_empty());
    }

    #[tokio::test]
    async fn test_search_with_fallback_uses_duckduckgo_on_failure() {
        let primary = std::future::ready(Err::<Vec<SearchResult>, _>(BackendFailure::from_status(
            reqwest::StatusCode::UNAUTHORIZED,
        )));
        let fallback = std::future::ready(Ok::<_, String>(SearchOutcome {
            results: vec![sample_result("fallback")],
            provider: SearchProvider::DuckDuckGo,
            notices: Vec::new(),
        }));
        let outcome = search_with_fallback(primary, fallback).await.unwrap();
        assert_eq!(outcome.provider, SearchProvider::DuckDuckGo);
        assert_eq!(outcome.results.len(), 1);
        assert_eq!(outcome.results[0].title, "fallback");
        assert_eq!(outcome.notices, vec![FALLBACK_NOTICE.to_string()]);
    }

    /// P3-5: a fallback that also came back empty adds the stronger warning
    /// carrying the primary failure category — the empty set cannot be trusted.
    #[tokio::test]
    async fn test_search_with_fallback_empty_fallback_adds_warning() {
        let primary = std::future::ready(Err::<Vec<SearchResult>, _>(BackendFailure::from_status(
            reqwest::StatusCode::UNAUTHORIZED,
        )));
        let fallback = std::future::ready(Ok::<_, String>(SearchOutcome {
            results: Vec::new(),
            provider: SearchProvider::DuckDuckGo,
            notices: Vec::new(),
        }));
        let outcome = search_with_fallback(primary, fallback).await.unwrap();
        assert!(outcome.results.is_empty());
        assert_eq!(outcome.notices.len(), 2);
        assert_eq!(outcome.notices[0], FALLBACK_NOTICE);
        let warning = &outcome.notices[1];
        assert!(warning.contains("authentication"), "got: {warning}");
        assert!(warning.contains("no results"), "got: {warning}");
        let note = compose_note(0, &outcome.notices).unwrap();
        assert!(note.starts_with(FALLBACK_NOTICE), "got: {note}");
        assert!(note.ends_with("No search results found."), "got: {note}");
    }

    #[tokio::test]
    async fn test_search_with_fallback_returns_fallback_error() {
        let primary = std::future::ready(Err::<Vec<SearchResult>, _>(BackendFailure::response()));
        let fallback = std::future::ready(Err::<SearchOutcome, _>(
            "Search failed: upstream detail".to_string(),
        ));
        let err = search_with_fallback(primary, fallback).await.unwrap_err();
        assert_eq!(err, "Search failed: upstream detail");
    }

    /// ARCNET-04: out-of-range `num_results` is rejected before any network
    /// work instead of being silently clamped.
    #[tokio::test]
    async fn arcnet04_num_results_out_of_range_is_rejected() {
        let config = crate::config::AppConfig::create_test_config();
        let state = ServerState::new(config);
        for bad in [0usize, 21, 100] {
            let params = Parameters(WebSearchParams {
                query: "test".to_string(),
                num_results: Some(bad),
                region: None,
                language: None,
            });
            let err = web_search(params, state.clone()).await.unwrap_err();
            assert!(
                err.contains("num_results must be between 1 and 20"),
                "bad={bad} got: {err}"
            );
        }
    }

    /// ARCNET-04: the generated schema pins the documented 1..=20 range.
    #[test]
    fn arcnet04_schema_pins_num_results_bounds() {
        let schema = schemars::schema_for!(WebSearchParams);
        let value = serde_json::to_value(&schema).unwrap();
        let num = &value["properties"]["num_results"];
        assert_eq!(num["minimum"], 1, "schema={value}");
        assert_eq!(num["maximum"], 20, "schema={value}");
    }
}

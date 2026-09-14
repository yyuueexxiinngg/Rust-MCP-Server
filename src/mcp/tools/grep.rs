use crate::tool_err;
use crate::utils::enhanced_glob::{glob_match_simple, GlobMatcher};
use crate::utils::file_utils::{is_text_file, resolve_path, should_skip_dir};
use crate::utils::office_utils::{detect_office_format, extract_text_from_bytes, OfficeFormat};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;

const MAX_DEPTH: usize = 10;
const MAX_GREP_OFFICE_FILE_SIZE: u64 = 100 * 1024 * 1024; // 100 MB

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GrepParams {
    /// Path to file or directory to search
    #[schemars(description = "Path to file or directory to search")]
    pub path: String,
    /// Keyword or regex pattern to search for
    #[schemars(description = "Keyword or regex pattern to search for")]
    pub pattern: String,
    /// Use regex for pattern matching (default: false)
    #[schemars(description = "Use regex for pattern matching (default: false)")]
    pub use_regex: Option<bool>,
    /// Glob pattern to filter files, e.g. "*.rs" (default: no filter)
    #[schemars(
        description = "Glob pattern to filter files, e.g. '*.rs' (file_pattern is accepted as a deprecated alias)."
    )]
    pub glob: Option<String>,
    /// Deprecated alias for `glob`
    #[schemars(description = "Glob pattern to filter files (deprecated: use glob)")]
    pub file_pattern: Option<String>,
    /// Maximum depth to traverse (default: 5, max: 10)
    #[schemars(description = "Maximum depth to traverse (default: 5, max: 10)")]
    pub max_depth: Option<usize>,
    /// Maximum number of match results to return (default: 20)
    #[schemars(description = "Maximum number of match results to return (default: 20)")]
    pub max_results: Option<usize>,
    /// Pagination offset: skip the first N matches before applying max_results (default: 0)
    #[schemars(
        description = "Pagination offset: skip the first N matches before applying max_results (default: 0)"
    )]
    pub offset: Option<usize>,
    /// Number of context lines before and after each match (default: 3)
    #[schemars(description = "Number of context lines before and after each match (default: 3)")]
    pub context_lines: Option<usize>,
    /// Output format: "detailed" (default), "compact", "location", "brief", "count"
    #[schemars(
        description = "Output format: detailed (default, full context), compact (matched lines only), location (file:line only), brief (file + line numbers), count (per-file match counts)"
    )]
    pub output_mode: Option<String>,
    /// Glob patterns to include files (only search files matching these)
    #[schemars(
        description = "Glob patterns to include files (only search files matching at least one pattern)"
    )]
    pub include: Option<Vec<String>>,
    /// Glob patterns to exclude files (skip files matching any of these)
    #[schemars(description = "Glob patterns to exclude files (skip files matching any pattern)")]
    pub exclude: Option<Vec<String>>,
    /// Case-sensitive search (default: true; pass false for case-insensitive matching)
    #[schemars(
        description = "Case-sensitive search (default: true; pass false for case-insensitive matching)"
    )]
    pub case_sensitive: Option<bool>,
    /// Match whole words only (default: false)
    #[schemars(description = "Match whole words only (default: false)")]
    pub whole_word: Option<bool>,
    /// Enable multiline matching: the pattern runs against the whole file so it can span lines (default: false)
    #[schemars(
        description = "Enable multiline matching: the pattern is matched against the whole file, so it can span line boundaries (default: false)"
    )]
    pub multiline: Option<bool>,
    /// Maximum file size in bytes (skip files larger than this, default: 1MB)
    #[schemars(
        description = "Maximum file size in bytes (skip files larger than this, default: 1048576)"
    )]
    pub max_file_size: Option<u64>,
    /// Search binary/office documents (DOCX/PPTX/XLSX/PDF/IPYNB) for text content (default: true)
    #[schemars(
        description = "Search binary/office documents (DOCX/PPTX/XLSX/PDF/IPYNB) for text content (default: true)"
    )]
    pub search_binary: Option<bool>,
    /// Output format: text (default) renders plain text with footer hints; json returns the legacy pretty-JSON structure (compat fallback)
    #[schemars(
        description = "Output format: text (default) renders plain text with footer hints; json returns the legacy pretty-JSON structure (compat fallback)"
    )]
    pub output_format: Option<String>,
}

#[derive(Debug, Serialize)]
struct MatchResult {
    file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<String>,
    matches: Vec<MatchEntry>,
}

#[derive(Debug, Serialize)]
struct MatchEntry {
    line: usize,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<Vec<ContextLine>>,
}

#[derive(Debug, Serialize)]
struct ContextLine {
    line: usize,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_match: Option<bool>,
}

#[derive(Debug, Serialize)]
struct BriefResult {
    file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<String>,
    lines: Vec<usize>,
}

#[derive(Debug, Serialize)]
struct CompactResult {
    file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<String>,
    matches: Vec<CompactMatch>,
}

#[derive(Debug, Serialize)]
struct CompactMatch {
    line: usize,
    text: String,
}

#[derive(Debug, Serialize)]
struct LocationResult {
    file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<String>,
    lines: Vec<usize>,
}

/// Per-file match count (`output_mode="count"`).
#[derive(Debug, Serialize)]
struct CountResult {
    file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<String>,
    count: usize,
}

/// Pagination metadata attached to search responses.
///
/// `total` is the exact match count when `next_offset` is absent (the traversal
/// ran to completion). When `next_offset` is present, `total` is a confirmed
/// lower bound: traversal stops after `offset + limit + 1` matches, so at least
/// that many matches exist and `next_offset = offset + limit` addresses the
/// lookahead match. The extra +1 is the lookahead that proves a next page
/// exists, so a filled last page no longer advertises a phantom next page.
#[derive(Debug, Clone, Serialize)]
pub struct PaginationInfo {
    /// Number of leading matches skipped before this page.
    pub offset: usize,
    /// Maximum number of matches returned per page.
    pub limit: usize,
    /// Exact total when known, otherwise a confirmed lower bound.
    pub total: usize,
    /// Offset to request the next page; absent when no further page is expected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<usize>,
}

/// `skip_serializing_if` helper for optional counters that keep the legacy
/// JSON shape when zero.
fn is_zero(value: &usize) -> bool {
    *value == 0
}

#[derive(Debug, Serialize)]
struct SearchResponse {
    pattern: String,
    total_matches: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    results: Option<Vec<MatchResult>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    brief_results: Option<Vec<BriefResult>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compact_results: Option<Vec<CompactResult>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    location_results: Option<Vec<LocationResult>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    count_results: Option<Vec<CountResult>>,
    searched_files: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    skipped_dirs: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    skipped_files: Vec<String>,
    /// Files skipped because they exceed `max_file_size` (B07); surfaced in
    /// the text footer and in JSON when non-zero.
    #[serde(skip_serializing_if = "is_zero")]
    skipped_oversize_files: usize,
    truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pagination: Option<PaginationInfo>,
}

#[allow(clippy::too_many_arguments)]
fn search_in_text(
    content: &str,
    pattern: &str,
    precompiled_re: Option<&regex::Regex>,
    multiline: bool,
    _case_sensitive: bool,
    context_lines: usize,
    output_mode: &str,
    max_matches: usize,
    current_match_count: &mut usize,
) -> Vec<MatchEntry> {
    // B04: multiline matching runs against the whole content so regexes can
    // span line boundaries. `perform_file_search` guarantees a compiled regex
    // whenever multiline is on (a literal pattern is escaped and compiled).
    if multiline {
        if let Some(re) = precompiled_re {
            return search_multiline_in_text(
                content,
                re,
                context_lines,
                output_mode,
                max_matches,
                current_match_count,
            );
        }
    }

    let lines: Vec<&str> = content.lines().collect();
    let mut matches = Vec::new();

    for (idx, line) in lines.iter().enumerate() {
        if *current_match_count >= max_matches {
            break;
        }

        let matched = if let Some(re) = precompiled_re {
            re.is_match(line)
        } else {
            line.contains(pattern)
        };

        if matched {
            let context = if output_mode == "detailed" {
                let start = idx.saturating_sub(context_lines);
                let end = (idx + context_lines + 1).min(lines.len());
                let mut ctx = Vec::new();
                for (ci, line) in lines.iter().enumerate().skip(start).take(end - start) {
                    ctx.push(ContextLine {
                        line: ci + 1,
                        text: line.to_string(),
                        is_match: if ci == idx { Some(true) } else { None },
                    });
                }
                Some(ctx)
            } else {
                None
            };

            matches.push(MatchEntry {
                line: idx + 1,
                text: line.to_string(),
                context,
            });
            *current_match_count += 1;
        }
    }

    matches
}

/// Whole-content matching for `multiline=true` (B04).
///
/// Each match is reported at the line where it starts; `text` is the matched
/// snippet, which may itself contain newlines. Detailed-mode context still
/// comes from the surrounding lines of the starting line.
fn search_multiline_in_text(
    content: &str,
    re: &regex::Regex,
    context_lines: usize,
    output_mode: &str,
    max_matches: usize,
    current_match_count: &mut usize,
) -> Vec<MatchEntry> {
    let lines: Vec<&str> = content.lines().collect();
    let mut matches = Vec::new();

    for found in re.find_iter(content) {
        if *current_match_count >= max_matches {
            break;
        }

        let line_idx = content[..found.start()].matches('\n').count();
        let context = if output_mode == "detailed" {
            let start = line_idx.saturating_sub(context_lines);
            let end = (line_idx + context_lines + 1).min(lines.len());
            let mut ctx = Vec::new();
            for (ci, line) in lines.iter().enumerate().skip(start).take(end - start) {
                ctx.push(ContextLine {
                    line: ci + 1,
                    text: line.to_string(),
                    is_match: if ci == line_idx { Some(true) } else { None },
                });
            }
            Some(ctx)
        } else {
            None
        };

        matches.push(MatchEntry {
            line: line_idx + 1,
            text: found.as_str().to_string(),
            context,
        });
        *current_match_count += 1;
    }

    matches
}

#[allow(clippy::too_many_arguments)]
fn search_office_file(
    file_path: &Path,
    pattern: &str,
    precompiled_re: Option<&regex::Regex>,
    multiline: bool,
    case_sensitive: bool,
    context_lines: usize,
    output_mode: &str,
    max_matches: usize,
    current_match_count: &mut usize,
) -> Result<Vec<MatchEntry>, String> {
    let ext = file_path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let format = detect_office_format(ext);
    if format == OfficeFormat::Unknown {
        return Err("Not an office file".to_string());
    }

    let metadata = std::fs::metadata(file_path)
        .map_err(|e| tool_err!(format!("read metadata for '{}'", file_path.display()), e))?;
    if metadata.len() > MAX_GREP_OFFICE_FILE_SIZE {
        return Err(format!(
            "File size ({}) exceeds maximum allowed for office search ({}).",
            crate::utils::file_utils::format_file_size(metadata.len()),
            crate::utils::file_utils::format_file_size(MAX_GREP_OFFICE_FILE_SIZE)
        ));
    }

    let bytes = std::fs::read(file_path)
        .map_err(|e| tool_err!(format!("read '{}'", file_path.display()), e))?;
    let text = extract_text_from_bytes(&bytes, format, None)?;

    Ok(search_in_text(
        &text,
        pattern,
        precompiled_re,
        multiline,
        case_sensitive,
        context_lines,
        output_mode,
        max_matches,
        current_match_count,
    ))
}

#[allow(clippy::too_many_arguments)]
fn search_text_file(
    file_path: &Path,
    pattern: &str,
    precompiled_re: Option<&regex::Regex>,
    multiline: bool,
    case_sensitive: bool,
    context_lines: usize,
    output_mode: &str,
    max_matches: usize,
    current_match_count: &mut usize,
) -> Result<Vec<MatchEntry>, String> {
    let content = std::fs::read_to_string(file_path)
        .map_err(|e| tool_err!(format!("read '{}'", file_path.display()), e))?;

    Ok(search_in_text(
        &content,
        pattern,
        precompiled_re,
        multiline,
        case_sensitive,
        context_lines,
        output_mode,
        max_matches,
        current_match_count,
    ))
}

fn is_office_file(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    detect_office_format(ext) != OfficeFormat::Unknown
}

#[allow(clippy::too_many_arguments)]
fn search_directory(
    dir_path: &Path,
    pattern: &str,
    precompiled_re: Option<&regex::Regex>,
    multiline: bool,
    case_sensitive: bool,
    file_pattern: Option<&str>,
    file_matcher: Option<&GlobMatcher>,
    context_lines: usize,
    max_results: usize,
    max_depth: usize,
    current_depth: usize,
    max_file_size: u64,
    search_binary: bool,
    searched_files: &mut usize,
    skipped_dirs: &mut Vec<String>,
    skipped_files: &mut Vec<String>,
    skipped_oversize: &mut usize,
    results: &mut Vec<MatchResult>,
    total_matches: &mut usize,
    output_mode: &str,
) -> Result<(), String> {
    if current_depth > max_depth {
        skipped_dirs.push(dir_path.to_string_lossy().to_string());
        return Ok(());
    }

    if *total_matches >= max_results {
        return Ok(());
    }

    let entries = match std::fs::read_dir(dir_path) {
        Ok(e) => e,
        Err(e) => {
            return Err(tool_err!(
                format!("read directory '{}'", dir_path.display()),
                e
            ))
        }
    };

    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };

        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();

        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };

        if file_type.is_dir() {
            if should_skip_dir(&name_str) {
                continue;
            }
            if std::fs::symlink_metadata(&path)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false)
            {
                continue;
            }
            search_directory(
                &path,
                pattern,
                precompiled_re,
                multiline,
                case_sensitive,
                file_pattern,
                file_matcher,
                context_lines,
                max_results,
                max_depth,
                current_depth + 1,
                max_file_size,
                search_binary,
                searched_files,
                skipped_dirs,
                skipped_files,
                skipped_oversize,
                results,
                total_matches,
                output_mode,
            )?;
            if *total_matches >= max_results {
                return Ok(());
            }
        } else if file_type.is_file() {
            if let Some(pat) = file_pattern {
                if !glob_match_simple(pat, &name_str) {
                    continue;
                }
            }

            if let Some(matcher) = file_matcher {
                if !matcher.matches(&name_str) {
                    continue;
                }
            }

            if let Ok(meta) = std::fs::metadata(&path) {
                if meta.len() > max_file_size {
                    // B07: oversize files stay skipped, but the skip is counted
                    // so the text footer can say so.
                    *skipped_oversize += 1;
                    continue;
                }
            }

            let is_office = is_office_file(&path);

            if !is_office && !is_text_file(&path) {
                continue;
            }

            if is_office && !search_binary {
                continue;
            }

            *searched_files += 1;

            let file_matches = if is_office {
                match search_office_file(
                    &path,
                    pattern,
                    precompiled_re,
                    multiline,
                    case_sensitive,
                    context_lines,
                    output_mode,
                    max_results,
                    total_matches,
                ) {
                    Ok(m) => m,
                    Err(e) => {
                        skipped_files.push(format!("{}: {}", path.display(), e));
                        vec![]
                    }
                }
            } else {
                match search_text_file(
                    &path,
                    pattern,
                    precompiled_re,
                    multiline,
                    case_sensitive,
                    context_lines,
                    output_mode,
                    max_results,
                    total_matches,
                ) {
                    Ok(m) => m,
                    Err(e) => {
                        skipped_files.push(format!("{}: {}", path.display(), e));
                        vec![]
                    }
                }
            };

            if !file_matches.is_empty() {
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
                let format = if is_office {
                    Some(format!("{:?}", detect_office_format(ext)))
                } else {
                    None
                };
                results.push(MatchResult {
                    file: path.to_string_lossy().to_string(),
                    format,
                    matches: file_matches,
                });
            }

            if *total_matches >= max_results {
                return Ok(());
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn perform_file_search(
    canonical_path: std::path::PathBuf,
    pattern: String,
    use_regex: bool,
    case_sensitive: bool,
    whole_word: bool,
    multiline: bool,
    max_results: usize,
    offset: usize,
    context_lines: usize,
    output_mode: String,
    file_pattern: Option<String>,
    include: Vec<String>,
    exclude: Vec<String>,
    max_depth: usize,
    max_file_size: u64,
    search_binary: bool,
) -> Result<(SearchResponse, usize), String> {
    // Traversal collects at most `offset + max_results + 1` matches: the +1 is
    // a lookahead that proves whether another page exists, so the last page can
    // be recognised instead of guessed (B11). Without the lookahead `total` is
    // the exact match count; with it, `total` is a confirmed lower bound.
    let traversal_cap = offset.saturating_add(max_results).saturating_add(1);
    let precompiled_re = if use_regex {
        let mut regex_str = String::new();
        if !case_sensitive {
            regex_str.push_str("(?i)");
        }
        if multiline {
            regex_str.push_str("(?m)");
        }
        if whole_word {
            regex_str.push_str(&format!(r"\b{}\b", pattern));
        } else {
            regex_str.push_str(&pattern);
        }
        Some(
            regex::Regex::new(&regex_str)
                .map_err(|e| format!("Invalid regex '{}': {}", pattern, e))?,
        )
    } else if whole_word {
        let mut regex_str = String::new();
        if !case_sensitive {
            regex_str.push_str("(?i)");
        }
        if multiline {
            regex_str.push_str("(?m)");
        }
        regex_str.push_str(&format!(r"\b{}\b", regex::escape(&pattern)));
        Some(
            regex::Regex::new(&regex_str)
                .map_err(|e| format!("Invalid whole-word pattern '{}': {}", pattern, e))?,
        )
    } else if !case_sensitive {
        // Use (?i) regex for efficient case-insensitive substring search (avoids O(n²) sliding window)
        let regex_str = format!("(?i){}", regex::escape(&pattern));
        Some(
            regex::Regex::new(&regex_str)
                .map_err(|e| format!("Invalid pattern '{}': {}", pattern, e))?,
        )
    } else if multiline {
        // Literal multiline search: compile the escaped pattern so it can span
        // line boundaries (B04).
        Some(
            regex::Regex::new(&regex::escape(&pattern))
                .map_err(|e| format!("Invalid pattern '{}': {}", pattern, e))?,
        )
    } else {
        None
    };

    let file_matcher = if !include.is_empty() || !exclude.is_empty() {
        Some(
            GlobMatcher::new(&include, &exclude, false, true)
                .map_err(|e| format!("Invalid file pattern: {}", e))?,
        )
    } else {
        None
    };

    let mut searched_files = 0usize;
    let mut skipped_dirs: Vec<String> = Vec::new();
    let mut skipped_files: Vec<String> = Vec::new();
    let mut skipped_oversize: usize = 0;
    let mut results: Vec<MatchResult> = Vec::new();
    let mut total_matches = 0usize;

    if canonical_path.is_file() {
        let is_office = is_office_file(&canonical_path);

        if let Ok(meta) = std::fs::metadata(&canonical_path) {
            if meta.len() > max_file_size {
                return Ok((
                    SearchResponse {
                        pattern,
                        total_matches: 0,
                        results: None,
                        brief_results: None,
                        compact_results: None,
                        location_results: None,
                        count_results: None,
                        searched_files: 0,
                        skipped_dirs: vec![],
                        skipped_files: vec![format!(
                            "{}: file size {} exceeds max {}",
                            canonical_path.display(),
                            meta.len(),
                            max_file_size
                        )],
                        skipped_oversize_files: 1,
                        truncated: false,
                        pagination: Some(PaginationInfo {
                            offset,
                            limit: max_results,
                            total: 0,
                            next_offset: None,
                        }),
                    },
                    0,
                ));
            }
        }

        if !is_office && !is_text_file(&canonical_path) {
            return Ok((
                SearchResponse {
                    pattern,
                    total_matches: 0,
                    results: None,
                    brief_results: None,
                    compact_results: None,
                    location_results: None,
                    count_results: None,
                    searched_files: 0,
                    skipped_dirs: vec![],
                    skipped_files: vec![],
                    skipped_oversize_files: 0,
                    truncated: false,
                    pagination: Some(PaginationInfo {
                        offset,
                        limit: max_results,
                        total: 0,
                        next_offset: None,
                    }),
                },
                0,
            ));
        }

        if is_office && !search_binary {
            return Ok((
                SearchResponse {
                    pattern,
                    total_matches: 0,
                    results: None,
                    brief_results: None,
                    compact_results: None,
                    location_results: None,
                    count_results: None,
                    searched_files: 0,
                    skipped_dirs: vec![],
                    skipped_files: vec![],
                    skipped_oversize_files: 0,
                    truncated: false,
                    pagination: Some(PaginationInfo {
                        offset,
                        limit: max_results,
                        total: 0,
                        next_offset: None,
                    }),
                },
                0,
            ));
        }

        searched_files = 1;

        let file_matches = if is_office {
            match search_office_file(
                &canonical_path,
                &pattern,
                precompiled_re.as_ref(),
                multiline,
                case_sensitive,
                context_lines,
                &output_mode,
                traversal_cap,
                &mut total_matches,
            ) {
                Ok(m) => m,
                Err(e) => {
                    skipped_files.push(format!("{}: {}", canonical_path.display(), e));
                    vec![]
                }
            }
        } else {
            match search_text_file(
                &canonical_path,
                &pattern,
                precompiled_re.as_ref(),
                multiline,
                case_sensitive,
                context_lines,
                &output_mode,
                traversal_cap,
                &mut total_matches,
            ) {
                Ok(m) => m,
                Err(e) => {
                    skipped_files.push(format!("{}: {}", canonical_path.display(), e));
                    vec![]
                }
            }
        };

        if !file_matches.is_empty() {
            let ext = canonical_path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("");
            let format = if is_office {
                Some(format!("{:?}", detect_office_format(ext)))
            } else {
                None
            };
            results.push(MatchResult {
                file: canonical_path.to_string_lossy().to_string(),
                format,
                matches: file_matches,
            });
        }
    } else if canonical_path.is_dir() {
        search_directory(
            &canonical_path,
            &pattern,
            precompiled_re.as_ref(),
            multiline,
            case_sensitive,
            file_pattern.as_deref(),
            file_matcher.as_ref(),
            context_lines,
            traversal_cap,
            max_depth,
            0,
            max_file_size,
            search_binary,
            &mut searched_files,
            &mut skipped_dirs,
            &mut skipped_files,
            &mut skipped_oversize,
            &mut results,
            &mut total_matches,
            &output_mode,
        )?;
    }

    // Pagination metadata (B11): `next_offset` is set only when the lookahead
    // match (`offset + max_results + 1`) was actually found, so a full last
    // page never advertises a phantom next page. When `next_offset` is absent
    // `total_matches` is the exact total.
    let next_offset = if total_matches >= traversal_cap {
        Some(offset.saturating_add(max_results))
    } else {
        None
    };
    let truncated = next_offset.is_some();
    let pagination = PaginationInfo {
        offset,
        limit: max_results,
        total: total_matches,
        next_offset,
    };

    // Post-processing pagination: skip the first `offset` matches across
    // files, then keep at most `max_results` (skip first, limit second).
    let found_files = results.len();
    let mut to_skip = offset;
    let mut remaining = max_results;
    let mut final_results: Vec<MatchResult> = Vec::new();
    for mut r in results {
        if remaining == 0 {
            break;
        }
        if to_skip > 0 {
            if r.matches.len() <= to_skip {
                to_skip -= r.matches.len();
                continue;
            }
            r.matches.drain(..to_skip);
            to_skip = 0;
        }
        if r.matches.len() > remaining {
            r.matches.truncate(remaining);
        }
        remaining -= r.matches.len();
        final_results.push(r);
    }

    match output_mode.as_str() {
        "compact" => {
            let compact_results: Vec<CompactResult> = final_results
                .iter()
                .map(|r| CompactResult {
                    file: r.file.clone(),
                    format: r.format.clone(),
                    matches: r
                        .matches
                        .iter()
                        .map(|m| CompactMatch {
                            line: m.line,
                            text: m.text.clone(),
                        })
                        .collect(),
                })
                .collect();

            Ok((
                SearchResponse {
                    pattern,
                    total_matches,
                    results: None,
                    brief_results: None,
                    compact_results: Some(compact_results),
                    location_results: None,
                    count_results: None,
                    searched_files,
                    skipped_dirs,
                    skipped_files,
                    skipped_oversize_files: skipped_oversize,
                    truncated,
                    pagination: Some(pagination.clone()),
                },
                found_files,
            ))
        }
        "location" => {
            let location_results: Vec<LocationResult> = final_results
                .iter()
                .map(|r| LocationResult {
                    file: r.file.clone(),
                    format: r.format.clone(),
                    lines: r.matches.iter().map(|m| m.line).collect(),
                })
                .collect();

            Ok((
                SearchResponse {
                    pattern,
                    total_matches,
                    results: None,
                    brief_results: None,
                    compact_results: None,
                    location_results: Some(location_results),
                    count_results: None,
                    searched_files,
                    skipped_dirs,
                    skipped_files,
                    skipped_oversize_files: skipped_oversize,
                    truncated,
                    pagination: Some(pagination.clone()),
                },
                found_files,
            ))
        }
        "brief" => {
            let brief_results: Vec<BriefResult> = final_results
                .iter()
                .map(|r| BriefResult {
                    file: r.file.clone(),
                    format: r.format.clone(),
                    lines: r.matches.iter().map(|m| m.line).collect(),
                })
                .collect();

            Ok((
                SearchResponse {
                    pattern,
                    total_matches,
                    results: None,
                    brief_results: Some(brief_results),
                    compact_results: None,
                    location_results: None,
                    count_results: None,
                    searched_files,
                    skipped_dirs,
                    skipped_files,
                    skipped_oversize_files: skipped_oversize,
                    truncated,
                    pagination: Some(pagination.clone()),
                },
                found_files,
            ))
        }
        "count" => {
            let count_results: Vec<CountResult> = final_results
                .iter()
                .map(|r| CountResult {
                    file: r.file.clone(),
                    format: r.format.clone(),
                    count: r.matches.len(),
                })
                .collect();

            Ok((
                SearchResponse {
                    pattern,
                    total_matches,
                    results: None,
                    brief_results: None,
                    compact_results: None,
                    location_results: None,
                    count_results: Some(count_results),
                    searched_files,
                    skipped_dirs,
                    skipped_files,
                    skipped_oversize_files: skipped_oversize,
                    truncated,
                    pagination: Some(pagination),
                },
                found_files,
            ))
        }
        _ => Ok((
            SearchResponse {
                pattern,
                total_matches,
                results: Some(final_results),
                brief_results: None,
                compact_results: None,
                location_results: None,
                count_results: None,
                searched_files,
                skipped_dirs,
                skipped_files,
                skipped_oversize_files: skipped_oversize,
                truncated,
                pagination: Some(pagination),
            },
            found_files,
        )),
    }
}

pub async fn file_search(
    params: Parameters<GrepParams>,
    working_dir: &Path,
) -> Result<CallToolResult, String> {
    let params = params.0;
    let path = Path::new(&params.path);
    let path_str = params.path.clone();
    let pattern = params.pattern;

    if pattern.is_empty() {
        return Err("Pattern cannot be empty".to_string());
    }

    let canonical_path = resolve_path(path, working_dir)?;

    if !canonical_path.exists() {
        return Err(format!("Path '{}' does not exist", path_str));
    }

    let use_regex = params.use_regex.unwrap_or(false);
    let case_sensitive = params.case_sensitive.unwrap_or(true);
    let whole_word = params.whole_word.unwrap_or(false);
    let multiline = params.multiline.unwrap_or(false);
    let max_results = params.max_results.unwrap_or(20).max(1);
    let offset = params.offset.unwrap_or(0);
    let output_format_json = json_output_requested(params.output_format.as_deref())?;
    let context_lines = params.context_lines.unwrap_or(3);
    let output_mode = params
        .output_mode
        .as_deref()
        .unwrap_or("detailed")
        .to_string();
    // `glob` is the current name; `file_pattern` stays as a deprecated alias.
    // Supplying both with different values is a caller error, not a silent win.
    let file_pattern = match (params.glob, params.file_pattern) {
        (Some(glob), Some(deprecated)) if glob != deprecated => {
            return Err(format!(
                "file_pattern is deprecated; use glob (got glob=\"{}\" and file_pattern=\"{}\")",
                glob, deprecated
            ));
        }
        (Some(glob), _) => Some(glob),
        (None, deprecated) => deprecated,
    };
    let include = params.include.unwrap_or_default();
    let exclude = params.exclude.unwrap_or_default();
    let max_depth = params.max_depth.unwrap_or(5).min(MAX_DEPTH);
    let max_file_size = params.max_file_size.unwrap_or(1_048_576);
    let search_binary = params.search_binary.unwrap_or(true);

    let response = tokio::task::spawn_blocking(move || {
        perform_file_search(
            canonical_path,
            pattern,
            use_regex,
            case_sensitive,
            whole_word,
            multiline,
            max_results,
            offset,
            context_lines,
            output_mode,
            file_pattern,
            include,
            exclude,
            max_depth,
            max_file_size,
            search_binary,
        )
    })
    .await
    .map_err(|e| format!("Search task failed: {}", e))??;

    let (response, found_files) = response;

    if output_format_json {
        let json = serde_json::to_string_pretty(&response).map_err(|e| e.to_string())?;
        Ok(CallToolResult::success(vec![
            rmcp::model::ContentBlock::text(json),
        ]))
    } else {
        let text = render_search_text(&response, found_files);
        Ok(CallToolResult::success(vec![
            rmcp::model::ContentBlock::text(text),
        ]))
    }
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

/// Render a search response as plain text (the default output form).
///
/// Layout: count header first (it survives any later output truncation),
/// then one block per matching file, then the pagination hint when another
/// page may exist. `found_files` is the number of files with at least one
/// match before pagination.
///
/// Counts are page-scoped and labelled as such (B11): when the lookahead
/// proved more matches exist, the header says "at least N ... showing M"; when
/// the traversal completed, `total_matches` is the exact total.
fn render_search_text(response: &SearchResponse, found_files: usize) -> String {
    // `count` is the one mode whose contract is a per-file tally plus a total
    // line, not the "Found N matches" header + per-file blocks layout. The
    // pagination hint is shared with the other modes so a paged count can be
    // continued.
    if let Some(counts) = &response.count_results {
        let mut lines: Vec<String> = counts
            .iter()
            .map(|r| format!("{}: {}", r.file, r.count))
            .collect();
        let total: usize = counts.iter().map(|r| r.count).sum();
        lines.push(format!(
            "[Total: {} matches in {} files (this page)]",
            total,
            counts.len()
        ));
        push_pagination_hint(response, &mut lines);
        push_oversize_note(response, &mut lines);
        return lines.join("\n");
    }

    let mut parts = Vec::new();
    let (total, offset, limit, next_offset) = match &response.pagination {
        Some(p) => (p.total, p.offset, p.limit, p.next_offset),
        None => (response.total_matches, 0, response.total_matches, None),
    };
    let shown = limit.min(total.saturating_sub(offset));
    let header = if next_offset.is_some() {
        format!(
            "Found at least {} matches across {} files; showing {} (offset={}, max_results={})",
            total, found_files, shown, offset, limit
        )
    } else if offset > 0 {
        format!(
            "Found {} matches across {} files; showing {} (offset={})",
            total, found_files, shown, offset
        )
    } else {
        format!("Found {} matches across {} files", total, found_files)
    };
    parts.push(header);

    if let Some(results) = &response.results {
        for r in results {
            let mut block = format!("=== {} ===", r.file);
            for m in &r.matches {
                block.push_str(&format!("\n{}:{}: {}", r.file, m.line, m.text));
                if let Some(context) = &m.context {
                    for c in context {
                        // The match line itself is already rendered above.
                        if c.is_match == Some(true) {
                            continue;
                        }
                        block.push_str(&format!("\n  {}| {}", c.line, c.text));
                    }
                }
            }
            parts.push(block);
        }
    }

    if let Some(compact) = &response.compact_results {
        for r in compact {
            let mut block = format!("=== {} ===", r.file);
            for m in &r.matches {
                block.push_str(&format!("\n{}:{}: {}", r.file, m.line, m.text));
            }
            parts.push(block);
        }
    }

    if let Some(locations) = &response.location_results {
        for r in locations {
            let lines = r
                .lines
                .iter()
                .map(|l| l.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            parts.push(format!("=== {} ===\n{}: [{}]", r.file, r.file, lines));
        }
    }

    if let Some(briefs) = &response.brief_results {
        for r in briefs {
            let entry = match &r.format {
                // Office hits keep the suffix aligned with the JSON `format` field.
                Some(f) => format!("=== {} ({}) ===", r.file, f),
                None => format!("=== {} ===", r.file),
            };
            // B08: brief carries the file *and* its line numbers.
            let lines = r
                .lines
                .iter()
                .map(|l| l.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            parts.push(format!("{}\n{}: [{}]", entry, r.file, lines));
        }
    }

    if let Some(next) = next_offset {
        parts.push(format!(
            "More matches may be available: use offset={} (at least {} matches so far)",
            next, total
        ));
        parts.push(format!(
            "[Truncated: this page is limited to {} matches]",
            limit
        ));
    }

    let note = oversize_note(response);
    if !note.is_empty() {
        parts.push(note);
    }

    parts.join("\n\n")
}

/// Append the shared "more matches may be available" hint to a plain-text response.
fn push_pagination_hint(response: &SearchResponse, lines: &mut Vec<String>) {
    if let Some(pagination) = &response.pagination {
        if let Some(next) = pagination.next_offset {
            lines.push(format!(
                "More matches may be available: use offset={} (at least {} matches so far)",
                next, pagination.total
            ));
        }
    }
}

/// Visible note for files skipped by `max_file_size` (B07); empty when none.
fn oversize_note(response: &SearchResponse) -> String {
    if response.skipped_oversize_files == 0 {
        return String::new();
    }
    format!(
        "[Note: skipped {} file(s) over max_file_size; raise max_file_size to search them]",
        response.skipped_oversize_files
    )
}

/// Append the oversize-skip note to a plain-text response (B07).
fn push_oversize_note(response: &SearchResponse, lines: &mut Vec<String>) {
    let note = oversize_note(response);
    if !note.is_empty() {
        lines.push(note);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    /// Shared params builder; `case_sensitive` is locked to the new default
    /// (true) unless a test explicitly flips it, so the I-3 flip stays
    /// covered at every call site.
    fn make_params(path: &str, pattern: &str) -> GrepParams {
        GrepParams {
            path: path.to_string(),
            pattern: pattern.to_string(),
            use_regex: None,
            glob: None,
            file_pattern: None,
            max_depth: None,
            max_results: None,
            offset: None,
            context_lines: Some(0),
            output_mode: None,
            include: None,
            exclude: None,
            case_sensitive: Some(true),
            whole_word: None,
            multiline: None,
            max_file_size: None,
            search_binary: None,
            output_format: None,
        }
    }

    /// Run a search and return the raw response text (text or JSON rendering).
    async fn run_search(params: GrepParams, working_dir: &std::path::Path) -> String {
        let result = file_search(Parameters(params), working_dir)
            .await
            .expect("search should succeed");
        result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn test_search_single_file() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "Hello World\nThis is a test\nHello again").unwrap();
        let path = file_path.to_string_lossy().to_string();

        // Default text form: detailed rendering with count header (C2) and
        // indented context lines (migrated from the old "context" JSON key).
        let mut params = make_params(&path, "hello");
        params.case_sensitive = Some(false);
        params.context_lines = Some(1);
        let text = run_search(params, temp_dir.path()).await;
        assert!(text.contains("Found 2 matches across 1 files"));
        assert!(text.contains(":1: Hello World"));
        assert!(text.contains(" 2| This is a test"));
        assert!(text.contains(":3: Hello again"));

        // Legacy JSON structure via explicit output_format="json".
        let mut params = make_params(&path, "hello");
        params.case_sensitive = Some(false);
        params.context_lines = Some(1);
        params.output_format = Some("json".to_string());
        let json = run_search(params, temp_dir.path()).await;
        assert!(json.contains("\"total_matches\": 2"));
        assert!(json.contains("\"context\""));
    }

    #[tokio::test]
    async fn test_search_compact_format() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "Hello World\nThis is a test\nHello again").unwrap();
        let path = file_path.to_string_lossy().to_string();

        // Default text form: compact renders matched lines only.
        let mut params = make_params(&path, "hello");
        params.case_sensitive = Some(false);
        params.context_lines = Some(1);
        params.output_mode = Some("compact".to_string());
        let text = run_search(params, temp_dir.path()).await;
        assert!(text.contains("Found 2 matches across 1 files"));
        assert!(text.contains(":1: Hello World"));
        assert!(text.contains(":3: Hello again"));
        assert!(!text.contains("| "));

        // Legacy JSON structure via explicit output_format="json".
        let mut params = make_params(&path, "hello");
        params.case_sensitive = Some(false);
        params.context_lines = Some(1);
        params.output_mode = Some("compact".to_string());
        params.output_format = Some("json".to_string());
        let json = run_search(params, temp_dir.path()).await;
        assert!(json.contains("\"compact_results\""));
        assert!(!json.contains("\"context\""));
    }

    #[tokio::test]
    async fn test_search_location_format() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "Hello World\nThis is a test\nHello again").unwrap();
        let path = file_path.to_string_lossy().to_string();

        // Default text form: location renders file: [lines] only.
        let mut params = make_params(&path, "hello");
        params.case_sensitive = Some(false);
        params.output_mode = Some("location".to_string());
        let text = run_search(params, temp_dir.path()).await;
        assert!(text.contains("Found 2 matches across 1 files"));
        assert!(text.contains("[1, 3]"));
        assert!(!text.contains("Hello World"));

        // Legacy JSON structure via explicit output_format="json".
        let mut params = make_params(&path, "hello");
        params.case_sensitive = Some(false);
        params.output_mode = Some("location".to_string());
        params.output_format = Some("json".to_string());
        let json = run_search(params, temp_dir.path()).await;
        assert!(json.contains("\"location_results\""));
    }

    #[tokio::test]
    async fn test_search_directory() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(temp_dir.path().join("file1.txt"), "Hello World").unwrap();
        fs::write(temp_dir.path().join("file2.txt"), "Goodbye World").unwrap();

        // Fixture is mixed-case; lock case-insensitive matching explicitly.
        let mut params = make_params(&temp_dir.path().to_string_lossy(), "hello");
        params.case_sensitive = Some(false);
        let result = file_search(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_search_regex() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.rs");
        fs::write(&file_path, "fn main() {}\nfn helper() {}").unwrap();

        // Pattern and fixture are both lowercase; lock the explicit default.
        let mut params = make_params(&temp_dir.path().to_string_lossy(), r"fn \w+\(");
        params.use_regex = Some(true);
        params.file_pattern = Some("*.rs".to_string());
        params.case_sensitive = Some(true);
        let text = run_search(params, temp_dir.path()).await;
        assert!(text.contains("fn main()") || text.contains("fn helper()"));
    }

    #[tokio::test]
    async fn test_search_not_found() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "Hello World").unwrap();

        // Default text form: count header shows zero.
        let params = make_params(&file_path.to_string_lossy(), "xyznotfound");
        let text = run_search(params, temp_dir.path()).await;
        assert!(text.contains("Found 0 matches across 0 files"));

        // Legacy JSON structure via explicit output_format="json".
        let mut params = make_params(&file_path.to_string_lossy(), "xyznotfound");
        params.output_format = Some("json".to_string());
        let json = run_search(params, temp_dir.path()).await;
        assert!(json.contains("\"total_matches\": 0"));
    }

    #[tokio::test]
    async fn test_search_max_results_early_stop() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(
            temp_dir.path().join("file1.txt"),
            "Hello World\nHello Again",
        )
        .unwrap();
        fs::write(
            temp_dir.path().join("file2.txt"),
            "Hello Universe\nHello Galaxy",
        )
        .unwrap();

        // Default text form: the one-match lookahead proves more matches exist,
        // so the header is a lower bound and the footer names the next offset
        // (B11 wording).
        let mut params = make_params(&temp_dir.path().to_string_lossy(), "hello");
        params.case_sensitive = Some(false);
        params.max_results = Some(2);
        let text = run_search(params, temp_dir.path()).await;
        assert!(text.contains("Found at least 3 matches across 2 files; showing 2"), "got: {text}");
        assert!(
            text.contains("More matches may be available: use offset=2 (at least 3 matches so far)"),
            "got: {text}"
        );
        assert!(text.contains("[Truncated: this page is limited to 2 matches]"));

        // Legacy JSON structure via explicit output_format="json".
        let mut params = make_params(&temp_dir.path().to_string_lossy(), "hello");
        params.case_sensitive = Some(false);
        params.max_results = Some(2);
        params.output_format = Some("json".to_string());
        let json = run_search(params, temp_dir.path()).await;
        assert!(json.contains("\"truncated\": true"));
        assert!(json.contains("\"total_matches\": 3"));
    }

    #[tokio::test]
    async fn test_search_brief_format() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "Hello World\nHello again").unwrap();
        let path = file_path.to_string_lossy().to_string();

        // Default text form: brief renders one file entry per matching file.
        let mut params = make_params(&path, "hello");
        params.case_sensitive = Some(false);
        params.output_mode = Some("brief".to_string());
        let text = run_search(params, temp_dir.path()).await;
        assert!(text.contains("Found 2 matches across 1 files"));
        assert!(text.contains("test.txt ==="));

        // Legacy JSON structure via explicit output_format="json".
        let mut params = make_params(&path, "hello");
        params.case_sensitive = Some(false);
        params.output_mode = Some("brief".to_string());
        params.output_format = Some("json".to_string());
        let json = run_search(params, temp_dir.path()).await;
        assert!(json.contains("\"brief_results\""));
    }

    #[tokio::test]
    async fn test_search_case_sensitive() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "Hello World\nhello world").unwrap();

        let mut params = make_params(&file_path.to_string_lossy(), "Hello");
        params.case_sensitive = Some(true);
        params.output_format = Some("json".to_string());
        let json = run_search(params, temp_dir.path()).await;
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        let count = parsed["total_matches"].as_u64().unwrap();
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn test_search_whole_word() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "HelloWorld\nHello World\nHello").unwrap();

        let mut params = make_params(&file_path.to_string_lossy(), "Hello");
        params.whole_word = Some(true);
        params.case_sensitive = Some(true);
        params.output_format = Some("json".to_string());
        let json = run_search(params, temp_dir.path()).await;
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        let count = parsed["total_matches"].as_u64().unwrap();
        assert_eq!(count, 2);
        assert!(json.contains("Hello World"));
        assert!(json.contains("\"Hello\"")); // line 3 "Hello"
    }

    #[tokio::test]
    async fn test_search_exclude_pattern() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(temp_dir.path().join("file1.txt"), "Hello").unwrap();
        fs::write(temp_dir.path().join("file2.log"), "Hello").unwrap();

        let mut params = make_params(&temp_dir.path().to_string_lossy(), "Hello");
        params.exclude = Some(vec!["*.log".to_string()]);
        let text = run_search(params, temp_dir.path()).await;
        assert!(text.contains("file1.txt"));
        assert!(!text.contains("file2.log"));
    }

    /// B11 lookahead semantics: real total (50) exceeds offset+limit (15), so
    /// the traversal collects one extra match beyond the page; `total` is that
    /// confirmed lower bound (16) and `next_offset` is offset+limit (15).
    #[tokio::test]
    async fn test_search_offset_pagination_lower_bound() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("many.txt");
        let mut content = String::new();
        for i in 0..50 {
            content.push_str(&format!("needle line {}\n", i));
        }
        fs::write(&file_path, content).unwrap();

        let mut params = make_params(&file_path.to_string_lossy(), "needle");
        params.max_results = Some(5);
        params.offset = Some(10);
        params.output_format = Some("json".to_string());
        let json = run_search(params, temp_dir.path()).await;
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["total_matches"].as_u64(), Some(16));
        assert_eq!(parsed["pagination"]["offset"].as_u64(), Some(10));
        assert_eq!(parsed["pagination"]["limit"].as_u64(), Some(5));
        assert_eq!(parsed["pagination"]["total"].as_u64(), Some(16));
        assert_eq!(parsed["pagination"]["next_offset"].as_u64(), Some(15));
        assert_eq!(
            parsed["results"][0]["matches"].as_array().map(|a| a.len()),
            Some(5)
        );
    }

    /// C1: real total (10) is below offset+limit (25), so `total` equals the
    /// real total and `next_offset` is absent.
    #[tokio::test]
    async fn test_search_offset_within_total() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("few.txt");
        let mut content = String::new();
        for i in 0..10 {
            content.push_str(&format!("needle line {}\n", i));
        }
        fs::write(&file_path, content).unwrap();

        let mut params = make_params(&file_path.to_string_lossy(), "needle");
        params.max_results = Some(20);
        params.offset = Some(5);
        params.output_format = Some("json".to_string());
        let json = run_search(params, temp_dir.path()).await;
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["total_matches"].as_u64(), Some(10));
        assert_eq!(parsed["pagination"]["total"].as_u64(), Some(10));
        assert_eq!(parsed["pagination"]["next_offset"], serde_json::Value::Null);
        assert_eq!(
            parsed["results"][0]["matches"].as_array().map(|a| a.len()),
            Some(5)
        );
    }

    /// C1: offset beyond the real total yields an empty page while the
    /// confirmed total still reports the full collected count.
    #[tokio::test]
    async fn test_search_offset_beyond_total() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("many.txt");
        let mut content = String::new();
        for i in 0..50 {
            content.push_str(&format!("needle line {}\n", i));
        }
        fs::write(&file_path, content).unwrap();

        let mut params = make_params(&file_path.to_string_lossy(), "needle");
        params.max_results = Some(20);
        params.offset = Some(100);
        params.output_format = Some("json".to_string());
        let json = run_search(params, temp_dir.path()).await;
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["total_matches"].as_u64(), Some(50));
        assert_eq!(parsed["results"].as_array().map(|a| a.len()), Some(0));
        // next_offset is None when the page was not filled, and the key is
        // skipped by `skip_serializing_if`; the Null index alone would also
        // match an explicit null, so lock against the raw serialized form.
        assert!(!json.contains("next_offset"));
        assert_eq!(parsed["pagination"]["next_offset"], serde_json::Value::Null);
    }

    /// C1: offset=0 behaves exactly like the pre-pagination default.
    #[tokio::test]
    async fn test_search_offset_zero_regression() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "Hello World\nHello again").unwrap();

        let mut params = make_params(&file_path.to_string_lossy(), "hello");
        params.case_sensitive = Some(false);
        params.context_lines = Some(1);
        params.offset = Some(0);
        let text = run_search(params, temp_dir.path()).await;
        assert!(text.contains("Found 2 matches across 1 files"));
        assert!(text.contains(":1: Hello World"));
    }

    /// C2: brief-mode summary counts must match manual counts.
    #[tokio::test]
    async fn test_search_count_summary_brief() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(temp_dir.path().join("file1.txt"), "Hello").unwrap();
        fs::write(temp_dir.path().join("file2.txt"), "Hello\nHello").unwrap();

        let mut params = make_params(&temp_dir.path().to_string_lossy(), "Hello");
        params.output_mode = Some("brief".to_string());
        let text = run_search(params, temp_dir.path()).await;
        assert!(text.contains("Found 3 matches across 2 files"));
        assert!(text.contains("file1.txt ==="));
        assert!(text.contains("file2.txt ==="));
    }

    /// I-3: the default is now case-sensitive; explicit false restores
    /// case-insensitive matching.
    #[tokio::test]
    async fn test_search_case_sensitive_default_flip() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "Test line\n").unwrap();

        let params = make_params(&file_path.to_string_lossy(), "test");
        let text = run_search(params, temp_dir.path()).await;
        assert!(text.contains("Found 0 matches across 0 files"));

        let mut params = make_params(&file_path.to_string_lossy(), "test");
        params.case_sensitive = Some(false);
        let text = run_search(params, temp_dir.path()).await;
        assert!(text.contains("Found 1 matches across 1 files"));
    }

    /// I-1: unsupported output_format values are rejected explicitly.
    #[tokio::test]
    async fn test_search_output_format_invalid() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        fs::write(&file_path, "Hello World").unwrap();

        let mut params = make_params(&file_path.to_string_lossy(), "Hello");
        params.output_format = Some("xml".to_string());
        let result = file_search(Parameters(params), temp_dir.path()).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("Invalid output_format"));
    }

    // ---- P1/P2: `glob` alias and `output_mode="count"` ----

    #[tokio::test]
    async fn test_search_glob_filters_files_and_file_pattern_still_works() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(temp_dir.path().join("keep.rs"), "needle\n").unwrap();
        fs::write(temp_dir.path().join("skip.txt"), "needle\n").unwrap();
        let path = temp_dir.path().to_string_lossy().to_string();

        // New name: `glob`.
        let mut params = make_params(&path, "needle");
        params.glob = Some("*.rs".to_string());
        let text = run_search(params, temp_dir.path()).await;
        assert!(text.contains("keep.rs"), "got: {text}");
        assert!(!text.contains("skip.txt"), "got: {text}");

        // Deprecated alias: `file_pattern` keeps its old behavior.
        let mut params = make_params(&path, "needle");
        params.file_pattern = Some("*.rs".to_string());
        let text = run_search(params, temp_dir.path()).await;
        assert!(text.contains("keep.rs"), "got: {text}");
        assert!(!text.contains("skip.txt"), "got: {text}");
    }

    #[tokio::test]
    async fn test_search_glob_conflicting_file_pattern_is_an_error() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(temp_dir.path().join("keep.rs"), "needle\n").unwrap();
        let path = temp_dir.path().to_string_lossy().to_string();

        let mut params = make_params(&path, "needle");
        params.glob = Some("*.rs".to_string());
        params.file_pattern = Some("*.txt".to_string());
        let result = file_search(Parameters(params), temp_dir.path()).await;
        let err = result.expect_err("conflicting glob/file_pattern must be rejected");
        assert!(
            err.contains(
                "file_pattern is deprecated; use glob (got glob=\"*.rs\" and file_pattern=\"*.txt\")"
            ),
            "got: {err}"
        );
    }

    #[tokio::test]
    async fn test_search_output_mode_count() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(temp_dir.path().join("a.txt"), "needle\nneedle\nplain\n").unwrap();
        fs::write(temp_dir.path().join("b.txt"), "plain\nneedle\n").unwrap();
        let path = temp_dir.path().to_string_lossy().to_string();

        let mut params = make_params(&path, "needle");
        params.output_mode = Some("count".to_string());
        let text = run_search(params, temp_dir.path()).await;

        assert!(text.contains("a.txt: 2"), "got: {text}");
        assert!(text.contains("b.txt: 1"), "got: {text}");
        assert!(
            text.contains("[Total: 3 matches in 2 files (this page)]"),
            "got: {text}"
        );

        // Empty result keeps the total line and adds no per-file rows.
        let mut params = make_params(&path, "missing-needle");
        params.output_mode = Some("count".to_string());
        let text = run_search(params, temp_dir.path()).await;
        assert_eq!(text, "[Total: 0 matches in 0 files (this page)]");

        // Pagination slices the matches before counting.
        let mut params = make_params(&path, "needle");
        params.output_mode = Some("count".to_string());
        params.max_results = Some(1);
        let text = run_search(params, temp_dir.path()).await;
        assert!(text.contains(": 1"), "got: {text}");
        assert!(
            text.contains("[Total: 1 matches in 1 files (this page)]"),
            "got: {text}"
        );
    }
}

use super::{FileEditOperation, FileEditResult};
use crate::tool_err;
use crate::utils::file_utils::{
    detect_line_ending_style, materialize_line_endings, to_lf_view, LineEndingStyle,
};
use std::borrow::Cow;
use std::path::Path;

/// Split content by `\n` while preserving `\r` (CRLF compatibility).
/// Behaves like `lines()` but keeps `\r` at end of each line, and strips
/// the trailing empty element caused by a final `\n`.
fn split_lines_preserve_cr(content: &str) -> Vec<&str> {
    if content.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<&str> = content.split('\n').collect();
    if content.ends_with('\n') {
        lines.pop();
    }
    lines
}

// ============================================================================
// String replace mode
// ============================================================================
pub(crate) async fn string_replace_mode(
    content: &str,
    op: &FileEditOperation,
    canonical_path: &Path,
) -> Result<FileEditResult, String> {
    let old = op
        .old_string
        .as_deref()
        .ok_or("old_string is required for string_replace mode")?;
    let new = op.new_string.as_deref().unwrap_or("");
    let occurrence = op.occurrence.unwrap_or(1);

    if old.is_empty() {
        return Err("old_string cannot be empty".to_string());
    }

    if old == new {
        return Err(
            "No changes to make: old_string and new_string are exactly the same.".to_string(),
        );
    }

    // CRLF round-trip: match/replace on the LF view of pure-CRLF files, then
    // materialize CRLF on write-back so old_string semantics equal the Read
    // output view (LF). LF files are unaffected and mixed files are never
    // converted (their original bytes are preserved).
    let raw_contains_cr = content.contains('\r');
    let style = detect_line_ending_style(content);
    let view: Cow<str> = match style {
        LineEndingStyle::Crlf => Cow::Owned(to_lf_view(content, style)),
        _ => Cow::Borrowed(content),
    };
    let content: &str = &view;

    let mut occurrences: Vec<usize> = Vec::new();
    let mut search_start = 0;
    let mut current_line = 1;
    let mut last_pos = 0;
    while let Some(pos) = content[search_start..].find(old) {
        let absolute_pos = search_start + pos;
        for ch in content[last_pos..absolute_pos].chars() {
            if ch == '\n' {
                current_line += 1;
            }
        }
        occurrences.push(current_line);
        search_start = absolute_pos + old.len();
        last_pos = search_start;
        if search_start >= content.len() {
            break;
        }
    }

    if occurrences.is_empty() {
        let mut msg = format!(
            "Could not find the specified old_string in '{}'. The file contents may be out of date, please Read again. Please verify the exact text you want to replace.",
            canonical_path.display()
        );
        if raw_contains_cr {
            msg.push_str(
                " Note: this file contains CRLF (\\r\\n) line endings; old_string taken from Read output uses LF (\\n) — remove literal \\r characters from old_string, or the content may have changed since it was read.",
            );
        }
        return Err(msg);
    }

    let mut replaced_lines: Vec<usize> = Vec::new();

    let replaced_content = if occurrence == 0 {
        replaced_lines = occurrences.clone();
        content.replace(old, new)
    } else {
        if occurrence > occurrences.len() {
            return Err(format!(
                "Requested occurrence {} but only {} occurrence(s) found at line(s): {:?}. Use occurrence=0 to replace all",
                occurrence,
                occurrences.len(),
                occurrences
            ));
        }
        let target_line = occurrences[occurrence - 1];
        let mut count = 0;
        let mut result = String::new();
        let mut search_start = 0;
        while let Some(pos) = content[search_start..].find(old) {
            let absolute_pos = search_start + pos;
            count += 1;
            result.push_str(&content[search_start..absolute_pos]);
            if count == occurrence {
                result.push_str(new);
                replaced_lines.push(target_line);
            } else {
                result.push_str(old);
            }
            search_start = absolute_pos + old.len();
        }
        result.push_str(&content[search_start..]);
        result
    };

    let replaced_content = materialize_line_endings(&replaced_content, style);

    tokio::fs::write(&canonical_path, &replaced_content)
        .await
        .map_err(|e| tool_err!(format!("write file '{}'", canonical_path.display()), e))?;

    let preview = super::build_preview(&replaced_content, replaced_lines.first().copied());
    let total_lines = replaced_content.lines().count();

    Ok(FileEditResult {
        file: canonical_path.to_string_lossy().to_string(),
        success: true,
        error: None,
        mode: Some("string_replace".to_string()),
        replacements: Some(replaced_lines.len()),
        lines: Some(replaced_lines),
        inserted_lines: None,
        deleted_lines: None,
        preview: Some(preview),
        total_lines: Some(total_lines),
        created: Some(false),
    })
}

// ============================================================================
// Line replace mode
// ============================================================================
pub(crate) async fn line_replace_mode(
    content: &str,
    op: &FileEditOperation,
    canonical_path: &Path,
) -> Result<FileEditResult, String> {
    let start_line = op
        .start_line
        .ok_or("start_line is required for line_replace mode")?;
    let end_line = op
        .end_line
        .ok_or("end_line is required for line_replace mode")?;
    let new_content = op
        .new_string
        .as_deref()
        .ok_or("new_string is required for line_replace mode")?;

    if start_line == 0 || end_line == 0 {
        return Err("Line numbers are 1-based and must be >= 1".to_string());
    }
    if start_line > end_line {
        return Err("start_line must be <= end_line".to_string());
    }

    let lines = split_lines_preserve_cr(content);
    let total_lines_before = lines.len();

    if start_line > total_lines_before {
        return Err(format!(
            "start_line {} is beyond file length ({} lines)",
            start_line, total_lines_before
        ));
    }

    let end_line = end_line.min(total_lines_before);
    let start_idx = start_line - 1;
    let end_idx = end_line;

    let mut result_lines: Vec<&str> = Vec::new();
    result_lines.extend_from_slice(&lines[..start_idx]);

    let new_lines = split_lines_preserve_cr(new_content);
    for nl in &new_lines {
        result_lines.push(nl);
    }

    result_lines.extend_from_slice(&lines[end_idx..]);

    let mut replaced_content = result_lines.join("\n");
    if content.ends_with('\n') && !replaced_content.ends_with('\n') && !replaced_content.is_empty()
    {
        replaced_content.push('\n');
    }

    tokio::fs::write(&canonical_path, &replaced_content)
        .await
        .map_err(|e| tool_err!(format!("write file '{}'", canonical_path.display()), e))?;

    let preview = super::build_preview(&replaced_content, Some(start_line));
    let total_lines = split_lines_preserve_cr(&replaced_content).len();

    Ok(FileEditResult {
        file: canonical_path.to_string_lossy().to_string(),
        success: true,
        error: None,
        mode: Some("line_replace".to_string()),
        replacements: Some(1),
        lines: Some((start_line..=end_line).collect()),
        inserted_lines: Some(new_lines.len()),
        deleted_lines: Some(end_line - start_line + 1),
        preview: Some(preview),
        total_lines: Some(total_lines),
        created: Some(false),
    })
}

// ============================================================================
// Insert mode
// ============================================================================
pub(crate) async fn insert_mode(
    content: &str,
    op: &FileEditOperation,
    canonical_path: &Path,
) -> Result<FileEditResult, String> {
    let start_line = op
        .start_line
        .ok_or("start_line is required for insert mode")?;
    let new_content = op
        .new_string
        .as_deref()
        .ok_or("new_string is required for insert mode")?;

    if start_line == 0 {
        return Err("start_line must be >= 1 (1-based)".to_string());
    }

    let lines = split_lines_preserve_cr(content);
    let total_lines_before = lines.len();

    let insert_idx = if start_line > total_lines_before {
        total_lines_before
    } else {
        start_line - 1
    };

    let mut result_lines: Vec<&str> = Vec::new();
    result_lines.extend_from_slice(&lines[..insert_idx]);

    let new_lines = split_lines_preserve_cr(new_content);
    for nl in &new_lines {
        result_lines.push(nl);
    }

    result_lines.extend_from_slice(&lines[insert_idx..]);

    let mut replaced_content = result_lines.join("\n");
    if content.ends_with('\n') && !replaced_content.ends_with('\n') && !replaced_content.is_empty()
    {
        replaced_content.push('\n');
    }

    tokio::fs::write(&canonical_path, &replaced_content)
        .await
        .map_err(|e| tool_err!(format!("write file '{}'", canonical_path.display()), e))?;

    let preview = super::build_preview(&replaced_content, Some(start_line));
    let total_lines = split_lines_preserve_cr(&replaced_content).len();

    Ok(FileEditResult {
        file: canonical_path.to_string_lossy().to_string(),
        success: true,
        error: None,
        mode: Some("insert".to_string()),
        replacements: Some(0),
        lines: Some(vec![start_line]),
        inserted_lines: Some(new_lines.len()),
        deleted_lines: Some(0),
        preview: Some(preview),
        total_lines: Some(total_lines),
        created: Some(false),
    })
}

// ============================================================================
// Delete mode
// ============================================================================
pub(crate) async fn delete_mode(
    content: &str,
    op: &FileEditOperation,
    canonical_path: &Path,
) -> Result<FileEditResult, String> {
    let start_line = op
        .start_line
        .ok_or("start_line is required for delete mode")?;
    let end_line = op.end_line.ok_or("end_line is required for delete mode")?;

    if start_line == 0 || end_line == 0 {
        return Err("Line numbers are 1-based and must be >= 1".to_string());
    }
    if start_line > end_line {
        return Err("start_line must be <= end_line".to_string());
    }

    let lines = split_lines_preserve_cr(content);
    let total_lines_before = lines.len();

    if start_line > total_lines_before {
        return Err(format!(
            "start_line {} is beyond file length ({} lines)",
            start_line, total_lines_before
        ));
    }

    let end_line = end_line.min(total_lines_before);
    let start_idx = start_line - 1;
    let end_idx = end_line;

    let mut result_lines: Vec<&str> = Vec::new();
    result_lines.extend_from_slice(&lines[..start_idx]);
    result_lines.extend_from_slice(&lines[end_idx..]);

    let mut replaced_content = result_lines.join("\n");
    if content.ends_with('\n') && !replaced_content.ends_with('\n') && !replaced_content.is_empty()
    {
        replaced_content.push('\n');
    }

    tokio::fs::write(&canonical_path, &replaced_content)
        .await
        .map_err(|e| tool_err!(format!("write file '{}'", canonical_path.display()), e))?;

    let preview_start = start_idx.saturating_sub(1);
    let preview = super::build_preview_at(&replaced_content, preview_start);
    let total_lines = split_lines_preserve_cr(&replaced_content).len();

    Ok(FileEditResult {
        file: canonical_path.to_string_lossy().to_string(),
        success: true,
        error: None,
        mode: Some("delete".to_string()),
        replacements: Some(0),
        lines: Some((start_line..=end_line).collect()),
        inserted_lines: Some(0),
        deleted_lines: Some(end_line - start_line + 1),
        preview: Some(preview),
        total_lines: Some(total_lines),
        created: Some(false),
    })
}

// ============================================================================
// Patch mode (unified diff)
// ============================================================================

/// Maximum patch string size (1 MB) to prevent memory exhaustion.
const MAX_PATCH_SIZE: usize = 1024 * 1024;

pub(crate) async fn patch_mode(
    content: &str,
    op: &FileEditOperation,
    canonical_path: &Path,
) -> Result<FileEditResult, String> {
    let patch_str = op
        .patch
        .as_deref()
        .ok_or("patch is required for patch mode")?;

    if patch_str.len() > MAX_PATCH_SIZE {
        return Err(format!(
            "Patch string exceeds maximum size of {} bytes ({} MB)",
            MAX_PATCH_SIZE,
            MAX_PATCH_SIZE / (1024 * 1024)
        ));
    }

    let content = content.to_string();
    let patch_str = patch_str.to_string();
    let replaced_content =
        tokio::task::spawn_blocking(move || apply_unified_diff(&content, &patch_str))
            .await
            .map_err(|e| format!("Patch task panicked: {}", e))??;

    tokio::fs::write(&canonical_path, &replaced_content)
        .await
        .map_err(|e| tool_err!(format!("write file '{}'", canonical_path.display()), e))?;

    let preview = super::build_preview(&replaced_content, None);
    let total_lines = replaced_content.lines().count();

    Ok(FileEditResult {
        file: canonical_path.to_string_lossy().to_string(),
        success: true,
        error: None,
        mode: Some("patch".to_string()),
        replacements: Some(1),
        lines: None,
        inserted_lines: None,
        deleted_lines: None,
        preview: Some(preview),
        total_lines: Some(total_lines),
        created: Some(false),
    })
}

fn apply_unified_diff(content: &str, patch: &str) -> Result<String, String> {
    let patch_lines: Vec<&str> = patch.lines().collect();
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut i = 0;

    while i < patch_lines.len() {
        let line = patch_lines[i];
        if line.starts_with("---") || line.starts_with("+++") {
            i += 1;
            continue;
        }
        if line.starts_with("@@") {
            let hunk = parse_hunk_header(line)?;
            i += 1;
            let mut hunk_lines: Vec<DiffLine> = Vec::new();
            while i < patch_lines.len() {
                let l = patch_lines[i];
                if l.starts_with("@@") || l.starts_with("---") || l.starts_with("+++") {
                    break;
                }
                if l.is_empty() {
                    hunk_lines.push(DiffLine::Context(""));
                    i += 1;
                    continue;
                }
                let first_char = l
                    .chars()
                    .next()
                    .ok_or_else(|| format!("Unexpected empty line in patch hunk at line {}", i))?;
                match first_char {
                    ' ' => hunk_lines.push(DiffLine::Context(&l[1..])),
                    '-' => hunk_lines.push(DiffLine::Delete(&l[1..])),
                    '+' => hunk_lines.push(DiffLine::Add(&l[1..])),
                    '\\' => {}
                    _ => return Err(format!("Unexpected line in patch hunk: {}", l)),
                }
                i += 1;
            }
            hunks.push(Hunk {
                old_start: hunk.0,
                lines: hunk_lines,
            });
        } else {
            i += 1;
        }
    }

    if hunks.is_empty() {
        return Err("No valid hunks found in patch".to_string());
    }

    let mut lines: Vec<String> = content.lines().map(|s| s.to_string()).collect();

    // Validate all hunks first on a clone to enable rollback on failure
    let mut test_lines = lines.clone();
    for hunk in hunks.iter().rev() {
        if let Err(e) = apply_hunk(&mut test_lines, hunk) {
            return Err(format!(
                "Patch validation failed: {}. No changes were applied.",
                e
            ));
        }
    }

    // All hunks validated; apply to real buffer
    for hunk in hunks.iter().rev() {
        apply_hunk(&mut lines, hunk)?;
    }

    let line_ending = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut result = lines.join(line_ending);
    if content.ends_with(line_ending) && !result.is_empty() && !result.ends_with(line_ending) {
        result.push_str(line_ending);
    }
    Ok(result)
}

#[derive(Debug)]
enum DiffLine<'a> {
    Context(&'a str),
    Delete(&'a str),
    Add(&'a str),
}

struct Hunk<'a> {
    old_start: usize,
    lines: Vec<DiffLine<'a>>,
}

fn parse_hunk_header(line: &str) -> Result<(usize, usize, usize, usize), String> {
    let line = line.trim();
    if !line.starts_with("@@") || !line[2..].contains("@@") {
        return Err(format!("Invalid hunk header: {}", line));
    }
    let inner = &line[3..];
    let end = inner
        .find(" @@")
        .ok_or_else(|| format!("Invalid hunk header: {}", line))?;
    let inner = &inner[..end];

    let parts: Vec<&str> = inner.split_whitespace().collect();
    if parts.len() != 2 {
        return Err(format!("Invalid hunk header format: {}", line));
    }

    let old_part = parts[0].trim_start_matches('-');
    let new_part = parts[1].trim_start_matches('+');

    let (old_start, old_count) = parse_hunk_range(old_part)?;
    let (new_start, new_count) = parse_hunk_range(new_part)?;

    Ok((old_start, old_count, new_start, new_count))
}

fn parse_hunk_range(s: &str) -> Result<(usize, usize), String> {
    let comma = s.find(',');
    let start: usize = s[..comma.unwrap_or(s.len())]
        .parse()
        .map_err(|_| format!("Invalid hunk range number: {}", s))?;
    let count: usize = if let Some(c) = comma {
        s[c + 1..]
            .parse()
            .map_err(|_| format!("Invalid hunk count: {}", s))?
    } else {
        1
    };
    Ok((start, count))
}

fn apply_hunk(lines: &mut Vec<String>, hunk: &Hunk) -> Result<(), String> {
    let start_idx = hunk.old_start.saturating_sub(1);

    let mut line_idx = start_idx;
    for diff_line in &hunk.lines {
        match diff_line {
            DiffLine::Context(expected) => {
                if line_idx >= lines.len() {
                    return Err(format!(
                        "Patch context mismatch at line {}: expected '{}' but file has only {} lines",
                        line_idx + 1,
                        expected,
                        lines.len()
                    ));
                }
                if lines[line_idx].as_str() != *expected {
                    return Err(format!(
                        "Patch context mismatch at line {}: expected '{}' but found '{}'",
                        line_idx + 1,
                        expected,
                        lines[line_idx]
                    ));
                }
                line_idx += 1;
            }
            DiffLine::Delete(expected) => {
                if line_idx >= lines.len() {
                    return Err(format!(
                        "Patch delete mismatch at line {}: expected '{}' but file has only {} lines",
                        line_idx + 1,
                        expected,
                        lines.len()
                    ));
                }
                if lines[line_idx].as_str() != *expected {
                    return Err(format!(
                        "Patch delete mismatch at line {}: expected '{}' but found '{}'",
                        line_idx + 1,
                        expected,
                        lines[line_idx]
                    ));
                }
                line_idx += 1;
            }
            DiffLine::Add(_) => {}
        }
    }

    let mut new_lines: Vec<String> = Vec::new();
    new_lines.extend_from_slice(&lines[..start_idx]);

    let mut line_idx = start_idx;
    for diff_line in &hunk.lines {
        match diff_line {
            DiffLine::Context(_text) => {
                new_lines.push(lines[line_idx].clone());
                line_idx += 1;
            }
            DiffLine::Delete(_) => {
                line_idx += 1;
            }
            DiffLine::Add(text) => {
                new_lines.push((*text).to_string());
            }
        }
    }

    new_lines.extend_from_slice(&lines[line_idx..]);
    *lines = new_lines;

    Ok(())
}

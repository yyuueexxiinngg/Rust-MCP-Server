//! Unified output size limiter shared by tools that cap text output.
//!
//! The truncation marker text is part of the observable contract with MCP
//! clients and is locked byte-for-byte by unit tests (the format must match
//! the historical `bash` tool output exactly).

/// Default character limit applied to tool output before truncation.
pub const DEFAULT_MAX_OUTPUT_CHARS: usize = 50_000;

/// Truncate `text` to at most `max_chars` characters, UTF-8 safe.
///
/// Returns the (possibly truncated) text and a flag telling whether
/// truncation happened. `max_chars == 0` means unlimited: the input is
/// returned unchanged. Multi-byte characters are never split: the cut point
/// always lands on a `char` boundary, and the total character count reported
/// in the marker is counted in `char`s, not bytes.
pub fn truncate_total(text: &str, max_chars: usize) -> (String, bool) {
    if max_chars == 0 {
        return (text.to_string(), false);
    }
    let total_chars = text.chars().count();
    if total_chars <= max_chars {
        return (text.to_string(), false);
    }
    // Byte index of the (max_chars + 1)-th char: always a char boundary.
    let trunc_point = text
        .char_indices()
        .nth(max_chars)
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    let truncated = format!(
        "{}\n\n[... Output truncated, total size {} characters, limit {} characters ...]",
        &text[..trunc_point],
        total_chars,
        max_chars
    );
    (truncated, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_empty_string_untouched() {
        let (out, truncated) = truncate_total("", 100);
        assert_eq!(out, "");
        assert!(!truncated);
    }

    #[test]
    fn test_exactly_at_limit_not_truncated() {
        let text = "x".repeat(100);
        let (out, truncated) = truncate_total(&text, 100);
        assert_eq!(out, text);
        assert!(!truncated);
    }

    #[test]
    fn test_zero_limit_means_unlimited() {
        let text = "x".repeat(5000);
        let (out, truncated) = truncate_total(&text, 0);
        assert_eq!(out, text);
        assert!(!truncated);
    }

    #[test]
    fn test_multibyte_chinese_boundary_safe() {
        // 40 Chinese chars (3 bytes each); cutting in the middle must not
        // panic and must keep exactly `limit` chars.
        let text = "你好世界测验完整".repeat(5);
        let (out, truncated) = truncate_total(&text, 7);
        assert!(truncated);
        let content_end = out.find("\n\n[...").expect("marker separator present");
        assert_eq!(out[..content_end].chars().count(), 7);
        assert!(out[content_end..].starts_with(
            "\n\n[... Output truncated, total size 40 characters, limit 7 characters ...]"
        ));
    }

    #[test]
    fn test_marker_bytes_match_bash_legacy_format() {
        // Locked byte-for-byte against the historical bash.rs format:
        // "[... Output truncated, total size {} characters, limit {} characters ...]"
        let (out, truncated) = truncate_total(&"x".repeat(123), 10);
        assert!(truncated);
        let mut expected = String::new();
        expected.push_str(&"x".repeat(10));
        expected.push_str(
            "\n\n[... Output truncated, total size 123 characters, limit 10 characters ...]",
        );
        assert_eq!(out, expected);
    }

    #[test]
    fn test_marker_counts_chars_not_bytes() {
        // 20 Chinese chars = 60 bytes; total must report chars (20), not bytes.
        let text = "汉".repeat(20);
        let (out, truncated) = truncate_total(&text, 5);
        assert!(truncated);
        assert!(out.contains("total size 20 characters, limit 5 characters"));
    }
}

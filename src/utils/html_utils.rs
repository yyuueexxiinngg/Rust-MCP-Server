/// Decode common HTML entities and numeric character references.
pub fn html_entity_decode(s: &str) -> String {
    let mut result = s.to_string();
    let entities: &[(&str, &str)] = &[
        ("&amp;", "&"),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&#x27;", "'"),
        ("&nbsp;", " "),
        ("&copy;", "\u{00A9}"),
        ("&reg;", "\u{00AE}"),
        ("&trade;", "\u{2122}"),
        ("&mdash;", "\u{2014}"),
        ("&ndash;", "\u{2013}"),
        ("&lsquo;", "\u{2018}"),
        ("&rsquo;", "\u{2019}"),
        ("&ldquo;", "\u{201C}"),
        ("&rdquo;", "\u{201D}"),
        ("&apos;", "'"),
        ("&#160;", " "),
        ("&#169;", "\u{00A9}"),
        ("&#xA9;", "\u{00A9}"),
    ];
    for (entity, replacement) in entities {
        result = result.replace(entity, replacement);
    }
    let re = regex::Regex::new(r"&#(x?)([0-9a-fA-F]+);").unwrap();
    result = re
        .replace_all(&result, |caps: &regex::Captures| {
            let is_hex = caps.get(1).map(|m| !m.as_str().is_empty()).unwrap_or(false);
            let num_str = caps.get(2).map(|m| m.as_str()).unwrap_or("");
            let codepoint = if is_hex {
                u32::from_str_radix(num_str, 16).ok()
            } else {
                num_str.parse::<u32>().ok()
            };
            match codepoint.and_then(char::from_u32) {
                Some(c) => c.to_string(),
                None => caps
                    .get(0)
                    .map(|m| m.as_str().to_string())
                    .unwrap_or_default(),
            }
        })
        .into_owned();
    result
}

/// Strip HTML tags from a string, removing script/style content and collapsing whitespace.
pub fn strip_html_tags(html: &str) -> String {
    let mut result = String::new();
    let mut in_tag = false;
    let mut in_script_style = false;

    let mut i = 0;
    let bytes = html.as_bytes();
    while i < html.len() {
        if !in_tag && bytes[i] == b'<' {
            if (i + 7 <= bytes.len() && bytes[i..i + 7].eq_ignore_ascii_case(b"<script"))
                || (i + 6 <= bytes.len() && bytes[i..i + 6].eq_ignore_ascii_case(b"<style"))
            {
                in_script_style = true;
                in_tag = true;
            } else {
                in_tag = true;
            }
        } else if in_tag {
            if in_script_style {
                let end_script =
                    i + 9 <= bytes.len() && bytes[i..i + 9].eq_ignore_ascii_case(b"</script>");
                let end_style =
                    i + 8 <= bytes.len() && bytes[i..i + 8].eq_ignore_ascii_case(b"</style>");
                if end_script || end_style {
                    in_script_style = false;
                    in_tag = false;
                    if end_script {
                        i += 9;
                    } else {
                        i += 8;
                    }
                    continue;
                }
            } else if bytes[i] == b'>' {
                in_tag = false;
                result.push(' ');
            }
        } else {
            result.push(html[i..].chars().next().unwrap());
        }
        i += html[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }

    let mut cleaned = String::new();
    let mut prev_space = false;
    for ch in html_entity_decode(&result).chars() {
        if ch.is_whitespace() {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            cleaned.push(ch);
            prev_space = false;
        }
    }
    cleaned.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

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
}

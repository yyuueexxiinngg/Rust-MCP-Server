//! Console-output text decoding shared by the Bash tool paths.
//!
//! Child processes on Windows do not necessarily emit UTF-8: a stock Chinese
//! Windows console defaults to code page 936 (GBK), so `ping`, `shutdown /?`
//! and friends produce GBK bytes. Decoding those bytes strictly as UTF-8
//! yields U+FFFD garbage. The helper below applies the same three-step order
//! everywhere console text is turned into a `String`.

/// Decode raw console-output bytes for display.
///
/// The order is: strict UTF-8 first (the common case, returned unchanged),
/// then GBK (the default console code page on Chinese Windows), and finally
/// `String::from_utf8_lossy` so undecodable bytes become U+FFFD instead of
/// losing the rest of the output. GBK comes from the existing `encoding_rs`
/// dependency, so no new crate is involved.
///
/// Ambiguity boundary: a byte sequence that is simultaneously valid UTF-8
/// and valid GBK is resolved as UTF-8 (an already-correct UTF-8 stream must
/// stay byte-for-byte unchanged); output in other local encodings (e.g.
/// Big5) falls through to the lossy replacement.
pub fn decode_console_text(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_string();
    }
    let (decoded, _encoding, had_errors) = encoding_rs::GBK.decode(bytes);
    if !had_errors {
        return decoded.into_owned();
    }
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_decode_console_text_keeps_utf8_chinese() {
        let bytes = "你好".as_bytes();
        assert_eq!(decode_console_text(bytes), "你好");
    }

    #[test]
    fn test_decode_console_text_decodes_gbk_bytes() {
        // CP936 bytes for 你好, as a Chinese Windows console emits them.
        let bytes = [0xC4, 0xE3, 0xBA, 0xC3];
        assert_eq!(decode_console_text(&bytes), "你好");
    }

    #[test]
    fn test_decode_console_text_ascii_and_empty() {
        assert_eq!(decode_console_text(b"plain ascii 123"), "plain ascii 123");
        assert_eq!(decode_console_text(b""), "");
    }

    #[test]
    fn test_decode_console_text_falls_back_to_lossy() {
        // GBK can decode the first four bytes to 你好, but 0xFF is invalid in
        // GBK too: the slice is neither UTF-8 nor GBK, so the lossy fallback
        // (never the partially-erroneous GBK result) is the answer.
        let bytes = [0xC4, 0xE3, 0xBA, 0xC3, b'\n', 0xFF];
        let decoded = decode_console_text(&bytes);
        assert!(
            !decoded.contains("你好"),
            "a slice with GBK errors must fall through to lossy UTF-8: {decoded:?}"
        );
        assert_eq!(decoded, String::from_utf8_lossy(&bytes));
        assert!(decoded.contains(char::REPLACEMENT_CHARACTER));
        assert!(decoded.contains('\n'));
    }
}

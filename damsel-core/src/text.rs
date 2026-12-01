//! Which bytes of a binary are a string a reader wants, and how such a
//! string is put on one line of text output. Every pass that finds
//! strings and every reader that shows one uses these, so a string that
//! is found can also be shown.

/// The text of `bytes` when they are a string a reader wants: valid
/// UTF-8, not empty, not only whitespace, and no control character
/// other than a newline, a tab or a carriage return.
pub fn reader_string(bytes: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(bytes).ok()?;
    is_reader_string(text).then_some(text)
}

/// Whether `text` is a string a reader wants (see [`reader_string`]).
pub fn is_reader_string(text: &str) -> bool {
    text.chars().any(|ch| !ch.is_whitespace())
        && text
            .chars()
            .all(|ch| !ch.is_control() || matches!(ch, '\n' | '\t' | '\r'))
}

/// `text` for one line of text output: a newline, a tab, a carriage
/// return and a backslash are written as `\n`, `\t`, `\r` and `\\`.
/// JSON output carries the text itself.
pub fn escape_string_line(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\n' => line.push_str("\\n"),
            '\t' => line.push_str("\\t"),
            '\r' => line.push_str("\\r"),
            '\\' => line.push_str("\\\\"),
            ch => line.push(ch),
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_with_newline_tab_or_non_ascii_is_a_reader_string() {
        for text in ["usage: %s\n", "name\tvalue", "caf\u{e9}", "a\r\n", "plain"] {
            assert_eq!(reader_string(text.as_bytes()), Some(text));
        }
    }

    #[test]
    fn control_bytes_bad_utf8_and_blank_text_are_no_reader_strings() {
        for bytes in [
            &b"ring\x07bell"[..],
            b"esc\x1b[0m",
            b"bad\xff\xfe",
            b"cut\xc3",
            b"",
            b" \n\t ",
            "del\u{7f}".as_bytes(),
            "c1\u{85}".as_bytes(),
        ] {
            assert_eq!(reader_string(bytes), None, "{bytes:?}");
        }
    }

    #[test]
    fn a_line_escapes_what_would_break_it() {
        assert_eq!(escape_string_line("a\nb\tc\rd\\n"), "a\\nb\\tc\\rd\\\\n");
        assert_eq!(escape_string_line("caf\u{e9}"), "caf\u{e9}");
    }

    #[test]
    fn a_line_escapes_characters_that_reorder_or_split_it() {
        for (ch, escaped) in [
            ('\u{2028}', "\\u{2028}"),
            ('\u{2029}', "\\u{2029}"),
            ('\u{202e}', "\\u{202e}"),
            ('\u{2066}', "\\u{2066}"),
            ('\u{200f}', "\\u{200f}"),
            ('\u{61c}', "\\u{61c}"),
            ('\u{200b}', "\\u{200b}"),
            ('\u{feff}', "\\u{feff}"),
            ('\u{ad}', "\\u{ad}"),
            ('\u{2060}', "\\u{2060}"),
            ('\u{e0020}', "\\u{e0020}"),
        ] {
            assert_eq!(
                escape_string_line(&format!("a{ch}b")),
                format!("a{escaped}b")
            );
        }
        // Text next to them, and a backslash before an escape, stay apart.
        assert_eq!(escape_string_line("\\\u{202e}"), "\\\\\\u{202e}");
        assert_eq!(
            escape_string_line("caf\u{e9} \u{4e2d}\u{6587}"),
            "caf\u{e9} \u{4e2d}\u{6587}"
        );
    }
}

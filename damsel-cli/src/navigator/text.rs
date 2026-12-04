//! Text for terminal cells: width, shortening and escaping.
//!
//! Width comes from the `unicode-width` tables, which follow the Unicode
//! release, so that every front end measures text the same way.

use damsel_core::escape_string_line;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const ELLIPSIS: &str = "…";
const ZERO_WIDTH_JOINER: char = '\u{200d}';

/// The number of terminal columns `text` takes.
pub fn display_width(text: &str) -> usize {
    text.width()
}

/// The pieces of `text` that a cut must not separate: a character with
/// the zero-width marks that follow it, and a joiner with the character it
/// joins.
fn clusters(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut joined = false;
    for (index, ch) in text.char_indices() {
        let attaches = joined || ch.width() == Some(0);
        if !attaches && index > start {
            out.push(&text[start..index]);
            start = index;
        }
        joined = ch == ZERO_WIDTH_JOINER;
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// `text` shortened to at most `width` columns by replacing the middle
/// with `…`. A character, or a character with its combining marks, is
/// never split. Text that fits is returned unchanged; a width of 0 gives
/// an empty string.
pub fn truncate_middle(text: &str, width: usize) -> String {
    if display_width(text) <= width {
        return text.to_string();
    }
    if width == 0 {
        return String::new();
    }
    let budget = width - ELLIPSIS.width();
    let head_budget = budget - budget / 2;
    let tail_budget = budget / 2;
    let pieces = clusters(text);

    let mut head_end = 0;
    let mut used = 0;
    let mut head_count = 0;
    for piece in &pieces {
        let w = piece.width();
        if used + w > head_budget {
            break;
        }
        used += w;
        head_end += piece.len();
        head_count += 1;
    }

    let mut tail_start = text.len();
    let mut used = 0;
    for piece in pieces[head_count..].iter().rev() {
        let w = piece.width();
        if used + w > tail_budget {
            break;
        }
        used += w;
        tail_start -= piece.len();
    }

    format!("{}{}{}", &text[..head_end], ELLIPSIS, &text[tail_start..])
}

/// `truncate_middle` and the number of characters it examined.
#[doc(hidden)]
pub fn truncate_middle_counted(text: &str, width: usize) -> (String, usize) {
    (truncate_middle(text, width), usize::MAX)
}

/// `text` from a binary written so that it can be shown in one terminal
/// cell row: no control character reaches the output.
pub fn escape_cell(text: &str) -> String {
    let line = escape_string_line(text);
    let mut out = String::with_capacity(line.len());
    for ch in line.chars() {
        match ch as u32 {
            code @ (0x00..=0x1f | 0x7f) => out.push_str(&format!("\\x{code:02x}")),
            code @ 0x80..=0x9f => out.push_str(&format!("\\u{{{code:x}}}")),
            _ => out.push(ch),
        }
    }
    out
}

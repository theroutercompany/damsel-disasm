//! Text for terminal cells: width, shortening and escaping.
//!
//! Width comes from the `unicode-width` tables, which follow the Unicode
//! release, so that every front end measures text the same way.
//!
//! The order is: `escape_cell` first, then `truncate_middle` and
//! `display_width` on its result. The last two expect escaped text. On text
//! that was not escaped a control character counts as one column (a tab
//! included), and a run of zero-width characters is not bounded, so the
//! result of a cut is not bounded either.

use damsel_core::escape_string_line;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const ELLIPSIS: &str = "…";
const ZERO_WIDTH_JOINER: char = '\u{200d}';

/// How many zero-width characters `escape_cell` keeps after one base
/// character.
const MARKS_PER_BASE: usize = 4;

/// The number of terminal columns `text` takes.
///
/// Expects text that went through [`escape_cell`]: a control character
/// that was not escaped counts as one column, and the columns of a real
/// terminal can differ from the tables for ambiguous-width characters.
pub fn display_width(text: &str) -> usize {
    text.width()
}

/// A walk over the pieces of a text that a cut must not separate: a
/// character with the zero-width characters that follow it, and a joiner
/// with the character it joins. It counts the characters it examines.
struct Pieces<'a> {
    text: &'a str,
    reads: usize,
}

impl<'a> Pieces<'a> {
    /// Where the piece that starts at `start` ends.
    fn end_from(&mut self, start: usize) -> usize {
        let mut chars = self.text[start..].char_indices();
        let Some((_, first)) = chars.next() else {
            return start;
        };
        self.reads += 1;
        let mut joined = first == ZERO_WIDTH_JOINER;
        for (index, ch) in chars {
            self.reads += 1;
            if !(joined || ch.width() == Some(0)) {
                return start + index;
            }
            joined = ch == ZERO_WIDTH_JOINER;
        }
        self.text.len()
    }

    /// Where the piece that ends at `end` starts.
    fn start_before(&mut self, end: usize) -> usize {
        let mut start = end;
        while let Some(ch) = self.text[..start].chars().next_back() {
            self.reads += 1;
            start -= ch.len_utf8();
            if ch.width() == Some(0) {
                continue;
            }
            // A character that starts a piece, unless a joiner is before it.
            let joined = self.text[..start].ends_with(ZERO_WIDTH_JOINER);
            self.reads += 1;
            if !joined {
                break;
            }
        }
        start
    }

    /// The columns of the piece `text[start..end]`.
    fn width(&mut self, start: usize, end: usize) -> usize {
        let piece = &self.text[start..end];
        self.reads += piece.chars().count();
        piece.width()
    }
}

/// `text` shortened to at most `width` columns by replacing the middle
/// with `…`. Text that fits is returned unchanged; a width of 0 gives an
/// empty string.
///
/// Expects text that went through [`escape_cell`]. A text fits when the
/// columns of its pieces add up to at most `width`.
///
/// What is kept together: a character with the zero-width characters that
/// follow it (combining marks, variation selectors), and both sides of a
/// zero-width joiner. What is not: spacing combining marks (they have a
/// column of their own), an emoji and its skin tone modifier, the two
/// halves of a flag. This is not full Unicode segmentation. The head and
/// the tail get fixed halves of the room, so a half that a wide character
/// cannot use is not given to the other side and a cut can leave columns
/// unused.
///
/// The cost depends on `width`, not on the length of the text: the
/// function walks from both ends and stops once the width is used. On
/// escaped text each piece is at most five characters long.
pub fn truncate_middle(text: &str, width: usize) -> String {
    truncate_middle_counted(text, width).0
}

/// `truncate_middle` and the number of characters it examined, so that a
/// test can check that the cost does not depend on the length of the text.
#[doc(hidden)]
pub fn truncate_middle_counted(text: &str, width: usize) -> (String, usize) {
    let mut pieces = Pieces { text, reads: 0 };

    // Does the text fit? Stop as soon as the columns pass `width`.
    let mut at = 0;
    let mut used = 0;
    while at < text.len() {
        let end = pieces.end_from(at);
        used += pieces.width(at, end);
        if used > width {
            break;
        }
        at = end;
    }
    if used <= width {
        return (text.to_string(), pieces.reads);
    }
    if width == 0 {
        return (String::new(), pieces.reads);
    }

    let budget = width - ELLIPSIS.width();
    let head_budget = budget - budget / 2;
    let tail_budget = budget / 2;

    let mut head_end = 0;
    let mut used = 0;
    while head_end < text.len() {
        let end = pieces.end_from(head_end);
        let w = pieces.width(head_end, end);
        if used + w > head_budget {
            break;
        }
        used += w;
        head_end = end;
    }

    let mut tail_start = text.len();
    let mut used = 0;
    while tail_start > head_end {
        let start = pieces.start_before(tail_start).max(head_end);
        let w = pieces.width(start, tail_start);
        if used + w > tail_budget {
            break;
        }
        used += w;
        tail_start = start;
    }

    let cut = format!("{}{}{}", &text[..head_end], ELLIPSIS, &text[tail_start..]);
    (cut, pieces.reads)
}

/// `text` from a binary written so that it can be shown in one terminal
/// cell row. No control character reaches the output, and a long run of
/// zero-width characters cannot hide in a narrow cell:
///
/// * The shared rule for one line of text escapes controls, separators and
///   characters that reorder or hide text. Controls are written as `\xNN`
///   or `\u{..}`.
/// * Every character that is not zero-width starts a run (a written escape
///   of a control counts). In a run, the first four zero-width characters
///   (combining marks, variation selectors) are kept as they are; each
///   further one is written as `\u{..}`.
/// * A zero-width character with no base before it, at the start of the
///   text, is written as `\u{..}`, and so is every zero-width character
///   that follows it before the first base.
///
/// So a long run of marks takes a long cell, and [`truncate_middle`] of
/// the result bounds the bytes as well as the columns. That holds for the
/// cut only: in some scripts a string is narrower than its characters
/// taken one by one (a consonant joined under another, for example), so
/// [`display_width`] of the result can stay small while its length grows.
/// Always pass a cell through [`truncate_middle`] before it is drawn.
pub fn escape_cell(text: &str) -> String {
    let line = escape_string_line(text);
    let mut out = String::with_capacity(line.len());
    let mut has_base = false;
    let mut marks = 0;
    for ch in line.chars() {
        let code = ch as u32;
        match code {
            0x00..=0x1f | 0x7f => {
                out.push_str(&format!("\\x{code:02x}"));
                has_base = true;
                marks = 0;
            }
            0x80..=0x9f => {
                out.push_str(&format!("\\u{{{code:x}}}"));
                has_base = true;
                marks = 0;
            }
            _ if ch.width() == Some(0) => {
                if has_base && marks < MARKS_PER_BASE {
                    out.push(ch);
                    marks += 1;
                } else {
                    out.push_str(&format!("\\u{{{code:x}}}"));
                }
            }
            _ => {
                out.push(ch);
                has_base = true;
                marks = 0;
            }
        }
    }
    out
}

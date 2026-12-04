//! Text for terminal cells: width, shortening and escaping.

/// The number of terminal columns `text` takes.
pub fn display_width(text: &str) -> usize {
    unimplemented!()
}

/// `text` shortened to at most `width` columns by replacing the middle
/// with `…`. A character, or a character with its combining marks, is
/// never split. Text that fits is returned unchanged; a width of 0 gives
/// an empty string.
pub fn truncate_middle(text: &str, width: usize) -> String {
    unimplemented!()
}

/// `text` from a binary written so that it can be shown in one terminal
/// cell row: no control character reaches the output.
pub fn escape_cell(text: &str) -> String {
    unimplemented!()
}

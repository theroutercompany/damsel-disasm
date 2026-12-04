import Foundation

/// The width of the Opcode column of the listing (issue 413).
///
/// An arm64 row shows its instruction word, `0xd65f03c0`, 10 characters.
/// An x86_64 row shows its bytes, spaced: 1 to 15 bytes, so up to 44
/// characters. The column keeps the width that it has for an arm64 word,
/// grows for the longest text of the listed rows, and stops at a cap. A
/// row longer than the cap is cut at its end with an ellipsis, and its
/// tooltip has all the bytes.
public enum OpcodeColumnWidth {
    /// The width of the column for an arm64 word, in points.
    public static let baseWidth: Double = 124

    /// The characters of an arm64 opcode text, `0x` and eight digits.
    /// The base width has room for them at the usual font sizes.
    public static let arm64Characters = 10

    /// The most characters that the column makes room for: 10 bytes, each
    /// two digits with a space between, 29 characters. Most x86_64
    /// instructions have 10 bytes or fewer, and 10 bytes is still a
    /// reasonable share of the listing. The Instruction column needs the
    /// rest of the window.
    public static let maxCharacters = 29

    /// The points of a cell that its text cannot use: the padding at
    /// the two sides.
    public static let cellPadding: Double = 20

    /// The width of the column for these opcode texts, in points.
    /// `characterWidth` is the width of one character of the column's
    /// monospaced font. The width grows by one character width for each
    /// character that the longest text has beyond an arm64 word, up to
    /// `maxCharacters`. So an arm64 listing, an empty listing and short
    /// x86_64 rows have the base width.
    public static func width(forTexts texts: [String], characterWidth: Double) -> Double {
        let longest = texts.reduce(0) { max($0, $1.count) }
        let shown = min(longest, maxCharacters)
        let extra = max(shown - arm64Characters, 0)
        let grown = baseWidth + Double(extra) * characterWidth
        // With a large font the base width has no room for an arm64
        // word, so the width is never less than the shown text and the
        // padding of the cell.
        let needed = Double(shown) * characterWidth + cellPadding
        return max(grown, needed)
    }
}

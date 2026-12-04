import XCTest
@testable import DamselAppCore

/// The width of the Opcode column follows the longest opcode text of the
/// listed rows (issue 413).
final class OpcodeColumnWidthTests: XCTestCase {
    private let characterWidth = 7.0

    private func width(_ texts: [String]) -> Double {
        OpcodeColumnWidth.width(forTexts: texts, characterWidth: characterWidth)
    }

    /// An arm64 row shows `0x` and eight digits, so the column keeps the
    /// width that it always had.
    func testArm64RowsKeepTheBaseWidth() {
        XCTAssertEqual(width(["0xd65f03c0", "0xaa0803e0", "0x0"]), OpcodeColumnWidth.baseWidth)
        XCTAssertEqual(OpcodeColumnWidth.baseWidth, 124)
    }

    /// A short x86_64 row, up to what fits in the base width, changes
    /// nothing. A longer one adds room for each extra character.
    func testShortX86RowsGrowTheColumnByTheExtraCharacters() {
        // "c3" and "55 48 89 e5" are 2 and 11 characters.
        XCTAssertEqual(width(["c3"]), OpcodeColumnWidth.baseWidth)
        XCTAssertEqual(width(["c3", "55 48 89 e5"]), OpcodeColumnWidth.baseWidth + 1 * characterWidth)
        // "e8 db fd ff ff" is 14 characters.
        XCTAssertEqual(width(["c3", "e8 db fd ff ff"]), OpcodeColumnWidth.baseWidth + 4 * characterWidth)
    }

    /// The longest row sets the width, in whatever order the rows come.
    func testTheLongestRowSetsTheWidth() {
        let longest = "e8 db fd ff ff"
        XCTAssertEqual(width([longest, "c3", "0xd65f03c0"]), width(["0xd65f03c0", "c3", longest]))
    }

    /// A run of 15 bytes is 44 characters, more than the cap of 10 bytes
    /// (29 characters). The column stops growing there.
    func testLongX86RowsAreCapped() {
        let fifteenBytes = Array(repeating: "90", count: 15).joined(separator: " ")
        XCTAssertEqual(fifteenBytes.count, 44)

        let capped = OpcodeColumnWidth.baseWidth
            + Double(OpcodeColumnWidth.maxCharacters - OpcodeColumnWidth.arm64Characters) * characterWidth
        XCTAssertEqual(width([fifteenBytes]), capped)
        XCTAssertEqual(width(["c3", fifteenBytes]), capped)

        // Ten bytes, 29 characters, still fit completely.
        let tenBytes = Array(repeating: "90", count: 10).joined(separator: " ")
        XCTAssertEqual(tenBytes.count, OpcodeColumnWidth.maxCharacters)
        XCTAssertEqual(width([tenBytes]), capped)
    }

    /// With a large font the base width has no room left for an arm64
    /// word, so the width is at least the whole shown text and the
    /// padding of the cell.
    func testALargeFontMakesRoomForTheWholeShownText() {
        let wide = 10.8
        let tenBytes = Array(repeating: "90", count: 10).joined(separator: " ")
        let needed = Double(OpcodeColumnWidth.maxCharacters) * wide + OpcodeColumnWidth.cellPadding
        XCTAssertEqual(OpcodeColumnWidth.cellPadding, 20)
        XCTAssertEqual(
            OpcodeColumnWidth.width(forTexts: [tenBytes], characterWidth: wide),
            needed,
            accuracy: 0.001
        )
        // An arm64 word at that font is wider than the base width too.
        XCTAssertEqual(
            OpcodeColumnWidth.width(forTexts: ["0xd65f03c0"], characterWidth: wide),
            10 * wide + OpcodeColumnWidth.cellPadding,
            accuracy: 0.001
        )
    }

    func testAnEmptyListingKeepsTheBaseWidth() {
        XCTAssertEqual(width([]), OpcodeColumnWidth.baseWidth)
        XCTAssertEqual(width([""]), OpcodeColumnWidth.baseWidth)
    }
}

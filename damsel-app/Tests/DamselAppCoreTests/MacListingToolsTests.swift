import XCTest
@testable import DamselAppCore

/// Copy As, the Comment column and operand highlighting in the listing.
final class MacListingToolsTests: XCTestCase {
    // MARK: - Copy As (MAC-F16)

    func testCopyAsListingJoinsTheRows() throws {
        let rows = try sampleRows()

        XCTAssertEqual(
            CopyFormatter.text(.listing, rows: Array(rows.prefix(2)), architecture: "arm64"),
            "0x1000004b0  0xd10083ff  sub sp, sp, #0x20\n0x1000004b4  0xaa0803e0  mov x0, x8"
        )
        XCTAssertNil(CopyFormatter.text(.listing, rows: [], architecture: "arm64"))
    }

    /// The bytes are the instruction words in memory order.
    func testCopyAsBytesUsesMemoryOrder() throws {
        let rows = Array(try sampleRows().prefix(2))

        XCTAssertEqual(
            CopyFormatter.bytesPerRow(for: rows, architecture: "arm64e") ?? [],
            [[0xff, 0x83, 0x00, 0xd1], [0xe0, 0x03, 0x08, 0xaa]]
        )
        XCTAssertEqual(
            CopyFormatter.text(.hexBytes, rows: rows, architecture: "arm64"),
            "ff 83 00 d1\ne0 03 08 aa"
        )
        XCTAssertEqual(
            CopyFormatter.text(.cArray, rows: rows, architecture: "arm64"),
            "const unsigned char bytes[] = {\n    0xff, 0x83, 0x00, 0xd1,\n    0xe0, 0x03, 0x08, 0xaa,\n};"
        )
        XCTAssertEqual(
            CopyFormatter.text(.pythonBytes, rows: rows, architecture: "arm64"),
            "b\"\\xff\\x83\\x00\\xd1\\xe0\\x03\\x08\\xaa\""
        )
        XCTAssertEqual(
            CopyFormatter.text(.swiftArray, rows: rows, architecture: "arm64"),
            "let bytes: [UInt8] = [\n    0xff, 0x83, 0x00, 0xd1,\n    0xe0, 0x03, 0x08, 0xaa,\n]"
        )
    }

    /// An x86_64 row without `bytes` (from a server that sends none) has
    /// no instruction word to take them from, so only the listing form is
    /// offered there.
    func testCopyAsBytesIsRefusedWhereBytesAreUnknown() throws {
        let rows = try sampleRows()

        for format in InstructionCopyFormat.allCases where format.needsBytes {
            XCTAssertNil(CopyFormatter.text(format, rows: rows, architecture: "x86_64"), format.title)
            XCTAssertNil(CopyFormatter.text(format, rows: rows, architecture: nil), format.title)
        }
        XCTAssertNotNil(CopyFormatter.text(.listing, rows: rows, architecture: "x86_64"))
        XCTAssertEqual(InstructionCopyFormat.allCases.map(\.title).count, Set(InstructionCopyFormat.allCases.map(\.title)).count)
    }

    /// An arm64 row shows its instruction word, also when the server sends
    /// the row's bytes. A word of 0 (`udf #0`) stays `0x0`.
    func testArm64RowKeepsItsWordBesideItsBytes() throws {
        let json = """
        [
          {"address": 4294968496, "size": 4, "opcode": 3596551104, "bytes": "c0035fd6",
           "mnemonic": "ret", "rendered": "ret"},
          {"address": 4294968500, "size": 4, "opcode": 0, "bytes": "00000000",
           "mnemonic": "udf", "rendered": "udf #0x0"}
        ]
        """
        let rows = try JSONDecoder().decode([InstructionRow].self, from: Data(json.utf8))

        XCTAssertEqual(rows.map(\.opcodeText), ["0xd65f03c0", "0x0"])
        XCTAssertEqual(DamselFormat.instructionRow(rows[0]), "0x1000004b0  0xd65f03c0  ret")
        XCTAssertEqual(
            CopyFormatter.text(.hexBytes, rows: rows, architecture: "arm64"),
            "c0 03 5f d6\n00 00 00 00"
        )
    }

    // MARK: - Comment column (MAC-F15)

    func testCommentShowsAnnotationsInShortForm() throws {
        let rows = try sampleRows()

        XCTAssertEqual(InstructionComment.text(for: rows[0]), "")
        XCTAssertEqual(InstructionComment.text(for: rows[1]), "_helper; _printf (libSystem.B.dylib)")
        XCTAssertEqual(InstructionComment.text(for: rows[2]), "objc-selector: count; tail-call via x16")
        // A kind with many fields is named, not printed in full.
        XCTAssertEqual(
            InstructionComment.text(for: .object(["type": .string("jump_table_candidate"), "entries": .unsigned(4)])),
            "jump table candidate"
        )
    }

    /// A note carries its text in `value` and has no `kind`.
    func testCommentShowsTheTextOfANote() {
        XCTAssertEqual(
            InstructionComment.text(for: .object(["type": .string("note"), "value": .string("control-flow target unresolved")])),
            "control-flow target unresolved"
        )
    }

    // MARK: - Operand highlight (MAC-F18)

    func testRowsThatShareARegisterMatch() throws {
        let rows = try sampleRows()
        let selected = OperandHighlight.keys(for: rows[1])

        XCTAssertEqual(selected, ["reg:x0", "reg:x8"])
        XCTAssertTrue(OperandHighlight.matches(rows[2], selectedKeys: selected), "w8 is the low half of x8")
        XCTAssertFalse(OperandHighlight.matches(rows[0], selectedKeys: selected))
    }

    /// The stack pointer and the immediate zero are on nearly every row,
    /// so they do not count. Immediates and targets do.
    func testCommonOperandsAreIgnoredAndImmediatesAndTargetsCount() throws {
        let rows = try sampleRows()

        XCTAssertEqual(OperandHighlight.keys(for: rows[0]), ["imm:0x20"])
        XCTAssertEqual(OperandHighlight.keys(for: rows[2]), ["reg:x8", "imm:0x20", "target:0x100000600"])
        XCTAssertTrue(OperandHighlight.matches(rows[2], selectedKeys: OperandHighlight.keys(for: rows[0])))
        XCTAssertFalse(OperandHighlight.matches(rows[1], selectedKeys: []))
        XCTAssertNil(OperandHighlight.registerKey("xzr"))
        XCTAssertEqual(OperandHighlight.registerKey("W30"), "reg:x30")
        XCTAssertEqual(OperandHighlight.registerKey("xmm0"), "reg:xmm0")
        XCTAssertEqual(OperandHighlight.registerKey("fp"), "reg:x29")
        XCTAssertEqual(OperandHighlight.registerKey("LR"), OperandHighlight.registerKey("w30"))
    }

    // MARK: - Fixtures

    private func sampleRows() throws -> [InstructionRow] {
        let json = """
        [
          {
            "address": 4294968496, "opcode": 3506471935, "mnemonic": "sub",
            "rendered": "sub sp, sp, #0x20",
            "structured_operands": [
              {"type": "register", "display": "sp", "register": "sp"},
              {"type": "register", "display": "sp", "register": "sp"},
              {"type": "immediate_unsigned", "display": "#0x20", "value": 32, "value_hex": "0x20"}
            ],
            "references": [], "annotations": [], "recovered_values": []
          },
          {
            "address": 4294968500, "opcode": 2852652000, "mnemonic": "mov",
            "rendered": "mov x0, x8",
            "structured_operands": [
              {"type": "register", "display": "x0", "register": "x0"},
              {"type": "register", "display": "x8", "register": "x8"}
            ],
            "references": [],
            "annotations": [
              {"type": "symbol", "name": "_helper"},
              {"type": "import", "dylib": "libSystem.B.dylib", "name": "_printf"},
              {"type": "symbol", "name": "_helper"}
            ],
            "recovered_values": []
          },
          {
            "address": 4294968504, "opcode": 1384120584, "mnemonic": "add",
            "rendered": "add w8, w8, #0x20",
            "structured_operands": [
              {"type": "register", "display": "w8", "register": "w8"},
              {"type": "register", "display": "w8", "register": "w8"},
              {"type": "immediate_unsigned", "display": "#0x20", "value": 32, "value_hex": "0x20"},
              {"type": "immediate_unsigned", "display": "#0x0", "value": 0, "value_hex": "0x0"}
            ],
            "references": [{"type": "branch", "target": 4294968832}],
            "annotations": [
              {"kind": "objc-selector", "value": "count"},
              {"type": "indirect_control_flow", "kind": "tail-call", "via": "x16"}
            ],
            "recovered_values": []
          }
        ]
        """
        return try JSONDecoder().decode([InstructionRow].self, from: Data(json.utf8))
    }
}

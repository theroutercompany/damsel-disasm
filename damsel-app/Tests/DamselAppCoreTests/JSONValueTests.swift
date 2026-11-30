import XCTest
@testable import DamselAppCore

final class JSONValueTests: XCTestCase {
    func testLargeUnsignedDoesNotTrap() throws {
        let values = try decode([JSONValue].self, from: """
        [9007199254740993, 18446744073709551600, -1, 1.5, -9223372036854775808]
        """)

        // 2^53 + 1 has no exact Double; a Double-backed decode drops the last bit.
        XCTAssertEqual(values[0].compactDescription, "9007199254740993")
        guard try decoderKeepsUnsigned64BitValuesExact() else {
            return
        }
        XCTAssertEqual(values[1].compactDescription, "18446744073709551600")
        XCTAssertEqual(values[2].compactDescription, "-1")
        XCTAssertEqual(values[3].compactDescription, "1.5")
        XCTAssertEqual(values[4].compactDescription, "-9223372036854775808")

        // A JSON number outside the 64-bit integer range still falls back to
        // floating point and must not trap either.
        let huge = try decode(JSONValue.self, from: "1e300")
        XCTAssertEqual(huge.compactDescription, "1e+300")
    }

    func testOperandImmediateAcceptsNumberOrHexString() throws {
        guard try decoderKeepsUnsigned64BitValuesExact() else {
            return
        }

        // Payload shape from damsel-cli `operand_json` (immediate_unsigned) and
        // `recovered_value_json`, for `and x8, x8, #0xfffffffffffffff0`.
        // The current server sends `value` as a JSON number; a later server
        // sends the same field as a "0x..." string. Both must decode.
        for value in ["18446744073709551600", "\"0xfffffffffffffff0\""] {
            let row = try decode(InstructionRow.self, from: """
            {
              "address": 4294983488,
              "size": 4,
              "opcode": 2457660680,
              "mnemonic": "and",
              "operands": ["x8", "x8", "#0xfffffffffffffff0"],
              "structured_operands": [
                {"type": "register", "display": "x8", "register": "x8"},
                {"type": "register", "display": "x8", "register": "x8"},
                {
                  "type": "immediate_unsigned",
                  "display": "#0xfffffffffffffff0",
                  "value": \(value),
                  "value_hex": "0xfffffffffffffff0"
                }
              ],
              "rendered": "and x8, x8, #0xfffffffffffffff0",
              "references": [],
              "annotations": [],
              "recovered_values": [
                {"register": "x8", "value": \(value), "kind": "Literal", "source": "MoveWide"}
              ]
            }
            """)

            XCTAssertTrue(InstructionFilter.matches(row, query: "0xfffffffffffffff0"), value)
            XCTAssertTrue(InstructionFilter.matches(row, query: "immediate_unsigned"), value)
        }

        let numberRow = try decode(InstructionRow.self, from: """
        {
          "address": 4294983488,
          "mnemonic": "mov",
          "rendered": "mov x8, #-16",
          "references": [],
          "recovered_values": [
            {"register": "x8", "value": 18446744073709551600, "kind": "Literal", "source": "MoveWide"}
          ]
        }
        """)
        XCTAssertTrue(InstructionFilter.matches(numberRow, query: "18446744073709551600"))
    }

    /// Two adjacent u64 values that share one Double. A decoder that goes
    /// through Double makes them equal, and its `compactDescription` then traps
    /// in `Int64(_:)`. The tests check this first, so that the old decoder
    /// fails by assertion instead of killing the test process.
    private func decoderKeepsUnsigned64BitValuesExact() throws -> Bool {
        let pair = try decode([JSONValue].self, from: "[18446744073709551600, 18446744073709551615]")
        XCTAssertNotEqual(pair[0], pair[1], "u64 values decoded through Double; compactDescription would trap")
        return pair[0] != pair[1]
    }

    private func decode<T: Decodable>(_ type: T.Type, from json: String) throws -> T {
        try JSONDecoder().decode(type, from: Data(json.utf8))
    }
}

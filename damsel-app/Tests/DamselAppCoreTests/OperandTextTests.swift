import XCTest
@testable import DamselAppCore

/// An immediate is a quantity. The server sends a 64-bit one as an exact
/// hex string, and the app shows and finds it in decimal as before.
final class OperandTextTests: XCTestCase {
    func testFilterFindsAnImmediateByItsDecimalText() throws {
        for value in ["42", "\"0x2a\""] {
            let row = try immediateRow(value: value)

            XCTAssertTrue(InstructionFilter.matches(row, query: "value: 42"), value)
            XCTAssertTrue(InstructionFilter.matches(row, query: "0x2a"), value)
        }
    }

    func testOperandTextShowsTheValueInDecimal() throws {
        for value in ["42", "\"0x2a\""] {
            let operands = try XCTUnwrap(immediateRow(value: value).structuredOperands)

            XCTAssertEqual(
                OperandText.description(of: operands[1]),
                "display: #0x2a, type: immediate_unsigned, value: 42, value_hex: 0x2a",
                value
            )
            XCTAssertEqual(OperandText.description(of: operands[0]), operands[0].compactDescription)
        }
        // The largest value keeps every digit.
        XCTAssertEqual(OperandText.decimal(.string("0xffffffffffffffff")), "18446744073709551615")
        // Text that is no exact integer stays as it is.
        XCTAssertEqual(OperandText.decimal(.string("0xzz")), "0xzz")
        XCTAssertEqual(OperandText.decimal(.string("x0")), "x0")
        XCTAssertEqual(OperandText.decimal(.signed(-5)), "-5")
    }

    private func immediateRow(value: String) throws -> InstructionRow {
        let json = """
        {
          "address": "0x1000004b0", "opcode": 3531605088, "mnemonic": "mov",
          "rendered": "mov x0, #0x2a",
          "structured_operands": [
            {"type": "register", "display": "x0", "register": "x0"},
            {"type": "immediate_unsigned", "display": "#0x2a", "value": \(value), "value_hex": "0x2a"}
          ],
          "references": [], "annotations": [], "recovered_values": []
        }
        """
        return try JSONDecoder().decode(InstructionRow.self, from: Data(json.utf8))
    }
}

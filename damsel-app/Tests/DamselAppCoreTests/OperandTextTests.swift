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

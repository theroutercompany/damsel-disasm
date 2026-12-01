import XCTest
@testable import DamselAppCore

/// The forms in which the Inspector shows an immediate or a target
/// (MAC-F29). A form that does not apply is left out.
final class NumberFormatsTests: XCTestCase {
    func testSmallValueHasHexUnsignedAndCharacter() {
        // 0x2a is `*`. As a 32-bit float pattern it is subnormal.
        XCTAssertEqual(
            NumberFormats.forms(of: 0x2a),
            [
                NumberForm(label: "Hex", text: "0x2a"),
                NumberForm(label: "Unsigned", text: "42"),
                NumberForm(label: "Characters", text: "*"),
            ]
        )
    }

    func testZeroHasOnlyHexAndUnsigned() {
        XCTAssertEqual(
            NumberFormats.forms(of: 0),
            [
                NumberForm(label: "Hex", text: "0x0"),
                NumberForm(label: "Unsigned", text: "0"),
            ]
        )
    }

    func testSignedReadingAtThe32BitWidth() {
        // The pattern is a NaN as a float, so no float form.
        XCTAssertEqual(
            NumberFormats.forms(of: 0xffff_fffb),
            [
                NumberForm(label: "Hex", text: "0xfffffffb"),
                NumberForm(label: "Unsigned", text: "4294967291"),
                NumberForm(label: "Signed 32-bit", text: "-5"),
            ]
        )
    }

    func testSignedReadingAtThe64BitWidth() {
        XCTAssertEqual(
            NumberFormats.forms(of: 0xffff_ffff_ffff_fffb),
            [
                NumberForm(label: "Hex", text: "0xfffffffffffffffb"),
                NumberForm(label: "Unsigned", text: "18446744073709551611"),
                NumberForm(label: "Signed 64-bit", text: "-5"),
            ]
        )
    }

    func testFourCharacterCode() {
        let forms = NumberFormats.forms(of: 0x4142_4344)
        XCTAssertEqual(forms.map(\.label), ["Hex", "Unsigned", "Characters", "Float"])
        XCTAssertEqual(forms[1].text, "1094861636")
        XCTAssertEqual(forms[2].text, "ABCD")

        let wide = NumberFormats.forms(of: 0x4142_4344_4546_4748)
        XCTAssertEqual(wide.map(\.label), ["Hex", "Unsigned", "Characters", "Double"])
        XCTAssertEqual(wide[2].text, "ABCDEFGH")
    }

    func testCharactersNeedEveryByteToBePrintable() {
        XCTAssertEqual(NumberFormats.characters(of: 0x41), "A")
        XCTAssertEqual(NumberFormats.characters(of: 0x6d70_3420), "mp4 ")
        XCTAssertNil(NumberFormats.characters(of: 0))
        // A zero byte after the first non-zero byte.
        XCTAssertNil(NumberFormats.characters(of: 0x4100_4200))
        // A control byte and a byte above ASCII.
        XCTAssertNil(NumberFormats.characters(of: 0x410a))
        XCTAssertNil(NumberFormats.characters(of: 0x41ff))
        XCTAssertNil(NumberFormats.characters(of: 0x7f))
    }

    func testFloatReadingOfA32BitPattern() {
        XCTAssertEqual(
            NumberFormats.forms(of: 0x3f80_0000),
            [
                NumberForm(label: "Hex", text: "0x3f800000"),
                NumberForm(label: "Unsigned", text: "1065353216"),
                NumberForm(label: "Float", text: "1.0"),
            ]
        )
        XCTAssertEqual(
            NumberFormats.forms(of: 0xc020_0000),
            [
                NumberForm(label: "Hex", text: "0xc0200000"),
                NumberForm(label: "Unsigned", text: "3223322624"),
                NumberForm(label: "Signed 32-bit", text: "-1071644672"),
                NumberForm(label: "Float", text: "-2.5"),
            ]
        )
    }

    func testDoubleReadingOfA64BitPattern() {
        XCTAssertEqual(
            NumberFormats.forms(of: 0x3ff0_0000_0000_0000),
            [
                NumberForm(label: "Hex", text: "0x3ff0000000000000"),
                NumberForm(label: "Unsigned", text: "4607182418800017408"),
                NumberForm(label: "Double", text: "1.0"),
            ]
        )
    }

    func testInfinityNaNZeroAndSubnormalHaveNoFloatForm() {
        let patterns: [UInt64] = [
            0x7f80_0000, // +infinity as a float
            0x7fc0_0000, // NaN as a float
            0x8000_0000, // -0.0 as a float
            0x0000_0001, // the smallest subnormal float
            0x7ff0_0000_0000_0000, // +infinity as a double
            0x7ff8_0000_0000_0000, // NaN as a double
            0x0000_0001_0000_0000, // a subnormal double
        ]
        for pattern in patterns {
            let labels = NumberFormats.forms(of: pattern).map(\.label)
            XCTAssertFalse(labels.contains("Float"), String(pattern, radix: 16))
            XCTAssertFalse(labels.contains("Double"), String(pattern, radix: 16))
        }
    }

    func testBitsOfAnOperand() {
        XCTAssertEqual(
            NumberFormats.bits(ofOperand: .object(["value": .unsigned(42), "value_hex": .string("0x2a")])),
            42
        )
        XCTAssertEqual(NumberFormats.bits(ofOperand: .object(["value": .unsigned(7)])), 7)
        // A 64-bit value arrives as an exact hex string.
        XCTAssertEqual(
            NumberFormats.bits(ofOperand: .object(["value": .string("0xffffffffffffffff")])),
            UInt64.max
        )
        // A signed value sent as decimal text is read from its hex form.
        XCTAssertEqual(
            NumberFormats.bits(ofOperand: .object(["value": .string("-5"), "value_hex": .string("0xfffffffffffffffb")])),
            0xffff_ffff_ffff_fffb
        )
        // A signed JSON number gives its two's complement bits.
        XCTAssertEqual(
            NumberFormats.bits(ofOperand: .object(["value": .signed(-5)])),
            0xffff_ffff_ffff_fffb
        )
        XCTAssertEqual(
            NumberFormats.bits(ofOperand: .object(["target": .unsigned(0x1_0000_05e0)])),
            0x1_0000_05e0
        )
        XCTAssertNil(NumberFormats.bits(ofOperand: .object(["register": .string("x0")])))
        XCTAssertNil(NumberFormats.bits(ofOperand: .object(["value": .string("x0")])))
        XCTAssertNil(NumberFormats.bits(ofOperand: .string("0x2a")))
    }

    func testSubjectsAreTheImmediatesAndTargetsOfARow() throws {
        let json = """
        {
          "address": "0x1000004b0", "opcode": 3531605088, "mnemonic": "example",
          "rendered": "example x0, #-0x5, 0x1000005e0",
          "structured_operands": [
            {"type": "register", "display": "x0", "register": "x0"},
            {"type": "immediate_signed", "display": "#-0x5", "value": -5, "value_hex": "0xfffffffffffffffb"},
            {"type": "label", "display": "0x1000005e0", "target": "0x1000005e0", "target_hex": "0x1000005e0"}
          ],
          "references": [
            {"type": "branch", "target": 4294968800},
            {"type": "data", "target": 4294983696}
          ],
          "annotations": [], "recovered_values": []
        }
        """
        let row = try JSONDecoder().decode(InstructionRow.self, from: Data(json.utf8))

        // The branch reference names the label operand's address again,
        // so it gives no second subject.
        XCTAssertEqual(
            NumberFormats.subjects(for: row),
            [
                NumberSubject(title: "#-0x5", value: 0xffff_ffff_ffff_fffb),
                NumberSubject(title: "0x1000005e0", value: 0x1_0000_05e0),
                NumberSubject(title: "data target", value: 0x1_0000_4010),
            ]
        )
    }
}

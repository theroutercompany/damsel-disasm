import Foundation

/// One way to read a value, such as `Hex` with `0x2a`.
public struct NumberForm: Equatable, Sendable {
    public let label: String
    public let text: String

    public init(label: String, text: String) {
        self.label = label
        self.text = text
    }
}

/// An immediate or a target of an instruction, with the text that names it.
public struct NumberSubject: Equatable, Sendable {
    public let title: String
    public let value: UInt64

    public init(title: String, value: UInt64) {
        self.title = title
        self.value = value
    }
}

/// The forms in which the Inspector shows an immediate or a target
/// (MAC-F29).
public enum NumberFormats {
    /// The forms of `value`, in the order the Inspector shows them. A
    /// form that does not apply is left out.
    ///
    /// A value that fits in 32 bits is read at that width, any other
    /// value at 64 bits. The signed form appears only when the sign bit
    /// of that width is set, because otherwise it repeats the unsigned
    /// form. The float form appears only for a normal number: zero, a
    /// subnormal, an infinity and a NaN are left out.
    public static func forms(of value: UInt64) -> [NumberForm] {
        var forms = [
            NumberForm(label: "Hex", text: "0x" + String(value, radix: 16)),
            NumberForm(label: "Unsigned", text: String(value)),
        ]
        let fitsIn32Bits = value <= UInt64(UInt32.max)

        if fitsIn32Bits {
            let signed = Int32(truncatingIfNeeded: value)
            if signed < 0 {
                forms.append(NumberForm(label: "Signed 32-bit", text: String(signed)))
            }
        } else {
            let signed = Int64(bitPattern: value)
            if signed < 0 {
                forms.append(NumberForm(label: "Signed 64-bit", text: String(signed)))
            }
        }

        if let text = characters(of: value) {
            forms.append(NumberForm(label: "Characters", text: text))
        }

        if fitsIn32Bits {
            let float = Float(bitPattern: UInt32(truncatingIfNeeded: value))
            if float.isNormal {
                forms.append(NumberForm(label: "Float", text: "\(float)"))
            }
        } else {
            let double = Double(bitPattern: value)
            if double.isNormal {
                forms.append(NumberForm(label: "Double", text: "\(double)"))
            }
        }
        return forms
    }

    /// The bytes of `value` as ASCII text, the most significant byte
    /// first, like a four-character code. Leading zero bytes are left
    /// out. Nil when the value is zero or when a remaining byte is not
    /// printable ASCII (0x20 to 0x7e).
    static func characters(of value: UInt64) -> String? {
        var bytes: [UInt8] = []
        var rest = value
        while rest != 0 {
            bytes.insert(UInt8(truncatingIfNeeded: rest), at: 0)
            rest >>= 8
        }
        guard !bytes.isEmpty else {
            return nil
        }
        for byte in bytes where byte < 0x20 || byte > 0x7e {
            return nil
        }
        return String(decoding: bytes, as: UTF8.self)
    }

    /// The 64 bits of a structured operand's immediate or target. Nil
    /// for an operand that has neither, such as a register.
    static func bits(ofOperand operand: JSONValue) -> UInt64? {
        guard case let .object(fields) = operand else {
            return nil
        }
        for name in ["value", "value_hex", "target", "target_hex"] {
            if let field = fields[name], let parsed = bits(of: field) {
                return parsed
            }
        }
        return nil
    }

    /// The immediates and targets of `row`: first the operands, then the
    /// references. A value that occurs again gives no second subject.
    static func subjects(for row: InstructionRow) -> [NumberSubject] {
        var subjects: [NumberSubject] = []
        var seen: Set<UInt64> = []
        for operand in row.structuredOperands ?? [] {
            guard let value = bits(ofOperand: operand), !seen.contains(value) else {
                continue
            }
            seen.insert(value)
            subjects.append(NumberSubject(title: title(ofOperand: operand, value: value), value: value))
        }
        for reference in row.references {
            guard let target = reference.target, !seen.contains(target) else {
                continue
            }
            seen.insert(target)
            let kind = reference.type ?? reference.kind ?? "reference"
            subjects.append(NumberSubject(title: "\(kind) target", value: target))
        }
        return subjects
    }

    /// A 64-bit unsigned value arrives as a number or as an exact hex
    /// string. A signed number gives its two's complement bits. A signed
    /// value sent as decimal text is not read here; its `value_hex` is.
    private static func bits(of field: JSONValue) -> UInt64? {
        switch field {
        case let .unsigned(value):
            return value
        case let .signed(value):
            return UInt64(bitPattern: value)
        case let .string(text):
            return WireUInt64.parse(text)
        default:
            return nil
        }
    }

    private static func title(ofOperand operand: JSONValue, value: UInt64) -> String {
        if case let .object(fields) = operand,
           case let .string(display)? = fields["display"],
           !display.isEmpty {
            return display
        }
        return "0x" + String(value, radix: 16)
    }
}

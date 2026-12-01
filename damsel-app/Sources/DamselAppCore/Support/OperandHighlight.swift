import Foundation

/// Finds the rows that use the same register, immediate or target as the
/// selected instruction (MAC-F18).
public enum OperandHighlight {
    /// The things a row uses, as comparable keys: `reg:x8`, `imm:0x10`,
    /// `target:0x1000004b0`.
    ///
    /// The 32-bit and 64-bit names of one arm64 register give the same
    /// key. The stack pointer, the zero registers and the immediate zero
    /// give none, because nearly every row would match them.
    public static func keys(for row: InstructionRow) -> Set<String> {
        var keys: Set<String> = []
        for operand in row.structuredOperands ?? [] {
            collect(from: operand, into: &keys)
        }
        for reference in row.references {
            if let target = reference.target {
                keys.insert("target:" + DamselFormat.address(target))
            }
        }
        return keys
    }

    /// True when `row` shares a key with the selected row's keys.
    public static func matches(_ row: InstructionRow, selectedKeys: Set<String>) -> Bool {
        guard !selectedKeys.isEmpty else {
            return false
        }
        return !selectedKeys.isDisjoint(with: keys(for: row))
    }

    /// One key for both widths of an arm64 general register.
    static func registerKey(_ name: String) -> String? {
        let lowered = name.lowercased()
        if ["sp", "wsp", "xzr", "wzr"].contains(lowered) {
            return nil
        }
        // The frame pointer and the link register are also printed by name.
        if lowered == "fp" {
            return "reg:x29"
        }
        if lowered == "lr" {
            return "reg:x30"
        }
        if let first = lowered.first, first == "w" || first == "x",
           let number = Int(lowered.dropFirst()), (0...30).contains(number) {
            return "reg:x\(number)"
        }
        return lowered.isEmpty ? nil : "reg:" + lowered
    }

    private static let registerFields: Set<String> = ["register", "base", "index"]

    private static func collect(from value: JSONValue, into keys: inout Set<String>) {
        switch value {
        case let .object(fields):
            for (name, field) in fields {
                if registerFields.contains(name), case let .string(register) = field {
                    if let key = registerKey(register) {
                        keys.insert(key)
                    }
                } else if name == "value_hex", case let .string(text) = field {
                    let lowered = text.lowercased()
                    if lowered != "0x0", lowered != "0" {
                        keys.insert("imm:" + lowered)
                    }
                } else {
                    collect(from: field, into: &keys)
                }
            }
        case let .array(values):
            for value in values {
                collect(from: value, into: &keys)
            }
        default:
            break
        }
    }
}

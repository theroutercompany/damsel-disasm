import Foundation

/// The text of a structured operand for the Inspector and the filter.
enum OperandText {
    /// Like `JSONValue.compactDescription`, with one difference: the
    /// `value` of an operand is a quantity and stays decimal. The server
    /// sends a 64-bit one as an exact hex string, and the web UI shows
    /// that key in decimal as well.
    static func description(of operand: JSONValue) -> String {
        guard case let .object(fields) = operand else {
            return operand.compactDescription
        }
        return fields
            .sorted { $0.key < $1.key }
            .map { "\($0.key): \($0.key == "value" ? decimal($0.value) : $0.value.compactDescription)" }
            .joined(separator: ", ")
    }

    /// An exact hex string in decimal. Any other value as it is.
    static func decimal(_ value: JSONValue) -> String {
        if case let .string(text) = value, text.hasPrefix("0x"), let number = WireUInt64.parse(text) {
            return String(number)
        }
        return value.compactDescription
    }
}

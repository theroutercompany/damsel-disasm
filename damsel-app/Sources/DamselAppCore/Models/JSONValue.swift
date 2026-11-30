import Foundation

public enum JSONValue: Decodable, Equatable, Sendable {
    case string(String)
    /// JSON integers decode exactly: u64 operand values do not fit a Double.
    case unsigned(UInt64)
    case signed(Int64)
    case number(Double)
    case bool(Bool)
    case object([String: JSONValue])
    case array([JSONValue])
    case null

    public init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        if container.decodeNil() {
            self = .null
        } else if let value = try? container.decode(Bool.self) {
            self = .bool(value)
        } else if let value = try? container.decode(UInt64.self) {
            self = .unsigned(value)
        } else if let value = try? container.decode(Int64.self) {
            self = .signed(value)
        } else if let value = try? container.decode(Double.self) {
            self = .number(value)
        } else if let value = try? container.decode(String.self) {
            self = .string(value)
        } else if let value = try? container.decode([JSONValue].self) {
            self = .array(value)
        } else {
            self = .object(try container.decode([String: JSONValue].self))
        }
    }

    public var compactDescription: String {
        switch self {
        case let .string(value):
            return value
        case let .unsigned(value):
            return String(value)
        case let .signed(value):
            return String(value)
        case let .number(value):
            if let integer = Int64(exactly: value) {
                return String(integer)
            }
            return String(value)
        case let .bool(value):
            return value ? "true" : "false"
        case .null:
            return "null"
        case let .array(values):
            return "[" + values.map(\.compactDescription).joined(separator: ", ") + "]"
        case let .object(values):
            return values
                .sorted { $0.key < $1.key }
                .map { "\($0.key): \($0.value.compactDescription)" }
                .joined(separator: ", ")
        }
    }
}

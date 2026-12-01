import Foundation

/// A 64-bit unsigned integer as the server sends it. Routes for the GUI
/// clients send such a value as an exact string, `"0x..."` hex, because a
/// JSON number above 2^53 is rounded by clients that read numbers as
/// doubles. A JSON number and a decimal string decode too, so the app works
/// with a server from before and after that change.
struct WireUInt64: Decodable, Equatable, Sendable {
    let value: UInt64

    init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        if let number = try? container.decode(UInt64.self) {
            value = number
            return
        }
        guard let text = try? container.decode(String.self),
              let parsed = WireUInt64.parse(text)
        else {
            throw DecodingError.dataCorruptedError(
                in: container,
                debugDescription: "expected an unsigned 64-bit integer, as a number or as a hex or decimal string"
            )
        }
        value = parsed
    }

    /// `0x` and hex digits, or decimal digits. No sign, no spaces, no
    /// separators, and nothing beyond 64 bits.
    static func parse(_ text: String) -> UInt64? {
        if text.hasPrefix("0x") {
            let digits = text.dropFirst(2)
            guard !digits.isEmpty, digits.allSatisfy({ $0.isASCII && $0.isHexDigit }) else {
                return nil
            }
            return UInt64(digits, radix: 16)
        }
        guard !text.isEmpty, text.allSatisfy({ $0.isASCII && $0.isNumber }) else {
            return nil
        }
        return UInt64(text, radix: 10)
    }
}

/// Every `UInt64` field that this module decodes from a keyed container goes
/// through `WireUInt64`. These two methods have the same signatures as the
/// standard library's, and inside this module they take their place: the
/// decoding code that the compiler writes for a model calls them, and so do
/// the hand-written `init(from:)` bodies. `WireIntegerTests` checks every
/// typed field, so a field that stopped going through here fails a test.
extension KeyedDecodingContainer {
    func decode(_ type: UInt64.Type, forKey key: Key) throws -> UInt64 {
        try decode(WireUInt64.self, forKey: key).value
    }

    func decodeIfPresent(_ type: UInt64.Type, forKey key: Key) throws -> UInt64? {
        try decodeIfPresent(WireUInt64.self, forKey: key)?.value
    }
}

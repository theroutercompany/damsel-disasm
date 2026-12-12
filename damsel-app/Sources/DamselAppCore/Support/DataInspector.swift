import Foundation

/// The byte order the Data section of the Inspector reads values in. Every
/// supported target is little endian, so that is the default.
public enum DataEndianness: String, CaseIterable, Identifiable, Sendable {
    case little
    case big

    public var id: String {
        rawValue
    }

    public var title: String {
        switch self {
        case .little:
            return "Little"
        case .big:
            return "Big"
        }
    }
}

/// One value of the Data section: a type name, the value as text, and the
/// bits of the value in hex. A value that needs more bytes than were read
/// says so in `value` and has no `hex`.
public struct DataInspectorRow: Equatable, Identifiable, Sendable {
    public let label: String
    public let value: String
    public let hex: String?

    public var id: String {
        label
    }

    public init(label: String, value: String, hex: String?) {
        self.label = label
        self.value = value
        self.hex = hex
    }
}

/// The 64-bit value at the selection read as an address, and the section
/// of the image that holds it. `section` is nil when no section does.
public struct DataPointer: Equatable, Sendable {
    public let value: UInt64
    public let section: SectionSummary?

    public init(value: UInt64, section: SectionSummary?) {
        self.value = value
        self.section = section
    }
}

/// How far the bytes of the Data section are.
public enum DataInspectorLoad: Equatable, Sendable {
    /// The server was not asked for this address yet.
    case idle
    /// The server was asked and has not answered yet.
    case loading
    /// The section shows the bytes of the server.
    case loaded
    /// The server could not be asked, or it refused. The text says why.
    case failed(String)
}

/// The Data section of the Inspector: the address it belongs to, and the
/// bytes the server answered for it.
public struct DataInspectorState: Equatable, Sendable {
    public var address: UInt64?
    public var bytes: [UInt8] = []
    public var load: DataInspectorLoad = .idle

    public init() {}
}

/// Reads the bytes at the selection as typed values (issue 543).
public enum DataInspector {
    /// How many bytes the section asks for. The numeric values use the
    /// first 16 at most, the rest gives the string preview room.
    public static let requestLength = 64

    /// How long the selection rests before the section follows it.
    static let syncDelayNanoseconds: UInt64 = 120_000_000

    /// How many bytes the string preview reads at most.
    public static let stringLimit = 64

    public static let loadingText = "Loading bytes..."
    public static let noSelectionText = "Select an instruction to read the bytes at its address."
    public static let noServerMessage = "The Damsel server is not running."

    /// The unsigned value of the first `width` bytes, nil when fewer bytes
    /// are there. The value is built from the bytes, so a 64-bit value
    /// stays exact.
    static func unsigned(_ bytes: [UInt8], width: Int, endianness: DataEndianness) -> UInt64? {
        guard width > 0, width <= 8, bytes.count >= width else {
            return nil
        }
        var value: UInt64 = 0
        for index in 0..<width {
            let byte = endianness == .little ? bytes[width - 1 - index] : bytes[index]
            value = (value << 8) | UInt64(byte)
        }
        return value
    }

    /// `value` in hex with two digits for each byte of `width`.
    static func hexText(_ value: UInt64, width: Int) -> String {
        let digits = String(value, radix: 16)
        return "0x" + String(repeating: "0", count: max(0, width * 2 - digits.count)) + digits
    }

    /// A float as Swift prints it, except that every NaN is `nan`.
    static func floatText<F: BinaryFloatingPoint & CustomStringConvertible>(_ value: F) -> String {
        if value.isNaN {
            return "nan"
        }
        if value.isInfinite {
            return value < 0 ? "-inf" : "inf"
        }
        return value.description
    }

    static func needsText(_ width: Int) -> String {
        "needs \(width) \(width == 1 ? "byte" : "bytes")"
    }

    /// The rows of the numeric values, in the order the section shows
    /// them: the integers by width, then the floats.
    public static func rows(of bytes: [UInt8], endianness: DataEndianness) -> [DataInspectorRow] {
        func row(_ label: String, width: Int, text: (UInt64) -> String) -> DataInspectorRow {
            guard let raw = unsigned(bytes, width: width, endianness: endianness) else {
                return DataInspectorRow(label: label, value: needsText(width), hex: nil)
            }
            return DataInspectorRow(label: label, value: text(raw), hex: hexText(raw, width: width))
        }
        var result: [DataInspectorRow] = []
        result.append(row("int8", width: 1) { String(Int8(truncatingIfNeeded: $0)) })
        result.append(row("uint8", width: 1) { String($0) })
        result.append(row("int16", width: 2) { String(Int16(truncatingIfNeeded: $0)) })
        result.append(row("uint16", width: 2) { String($0) })
        result.append(row("int32", width: 4) { String(Int32(truncatingIfNeeded: $0)) })
        result.append(row("uint32", width: 4) { String($0) })
        result.append(row("int64", width: 8) { String(Int64(bitPattern: $0)) })
        result.append(row("uint64", width: 8) { String($0) })
        result.append(row("float32", width: 4) { floatText(Float(bitPattern: UInt32(truncatingIfNeeded: $0))) })
        result.append(row("float64", width: 8) { floatText(Double(bitPattern: $0)) })
        return result
    }

    /// The text of a C string at the start of `bytes`: the bytes up to the
    /// first NUL, at most `stringLimit` of them, in quotes. Printable ASCII
    /// stays, `\n`, `\t`, `\r`, `\\` and `\"` are escaped, any other byte is
    /// `\xNN`. Three dots follow when the limit ended the preview before a
    /// NUL. Nil without bytes.
    public static func cString(_ bytes: [UInt8]) -> String? {
        guard !bytes.isEmpty else {
            return nil
        }
        var text = ""
        var ended = false
        for byte in bytes.prefix(stringLimit) {
            if byte == 0 {
                ended = true
                break
            }
            switch byte {
            case 0x0a:
                text += "\\n"
            case 0x09:
                text += "\\t"
            case 0x0d:
                text += "\\r"
            case 0x5c:
                text += "\\\\"
            case 0x22:
                text += "\\\""
            case 0x20...0x7e:
                text += String(Character(UnicodeScalar(byte)))
            default:
                let digits = String(byte, radix: 16)
                text += "\\x" + (byte < 0x10 ? "0" : "") + digits
            }
        }
        let cut = !ended && bytes.count >= stringLimit
        return "\"" + text + "\"" + (cut ? "..." : "")
    }

    /// The section that holds `address`, nil when none does.
    public static func section(containing address: UInt64, in sections: [SectionSummary]) -> SectionSummary? {
        sections.first { address >= $0.address && address - $0.address < $0.size }
    }

    /// The first eight bytes as an address, with the section that holds
    /// it. Nil with fewer than eight bytes.
    public static func pointer(
        in bytes: [UInt8],
        endianness: DataEndianness,
        sections: [SectionSummary]
    ) -> DataPointer? {
        guard let value = unsigned(bytes, width: 8, endianness: endianness) else {
            return nil
        }
        return DataPointer(value: value, section: section(containing: value, in: sections))
    }

    /// The load that shows for the selection: the state of another
    /// address is still loading, and no selection has none.
    public static func load(of state: DataInspectorState, selection: UInt64?) -> DataInspectorLoad {
        guard let selection else {
            return .idle
        }
        return state.address == selection ? state.load : .loading
    }

    /// The line the section shows in place of the values, nil when the
    /// values show.
    public static func statusText(hasSelection: Bool, load: DataInspectorLoad) -> String? {
        guard hasSelection else {
            return noSelectionText
        }
        switch load {
        case .idle, .loading:
            return loadingText
        case let .failed(message):
            return message
        case .loaded:
            return nil
        }
    }

    /// The bytes a hex answer holds, in order. A pair that is not hex is
    /// left out.
    public static func bytes(of answer: HexResponse) -> [UInt8] {
        answer.rows.flatMap(\.hex).compactMap { UInt8($0, radix: 16) }
    }
}

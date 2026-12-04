import Foundation

/// The forms in which the listing copies its selected rows (MAC-F16).
public enum InstructionCopyFormat: String, CaseIterable, Sendable {
    case listing
    case hexBytes
    case cArray
    case pythonBytes
    case swiftArray

    public var title: String {
        switch self {
        case .listing:
            return "Listing"
        case .hexBytes:
            return "Hex Bytes"
        case .cArray:
            return "C Array"
        case .pythonBytes:
            return "Python bytes"
        case .swiftArray:
            return "Swift [UInt8]"
        }
    }

    /// False for the listing, which needs no instruction bytes.
    public var needsBytes: Bool {
        self != .listing
    }
}

public enum CopyFormatter {
    /// The bytes of each row as they lie in memory, or nil when they are
    /// not known. On arm64 and arm64e every instruction is one
    /// little-endian 32-bit word, and the row's word gives its bytes.
    /// Elsewhere (x86_64) a row has no word, and each row needs the
    /// `bytes` that the server sends with it.
    public static func bytesPerRow(for rows: [InstructionRow], architecture: String?) -> [[UInt8]]? {
        guard !rows.isEmpty else {
            return nil
        }
        guard let architecture, architecture.lowercased().hasPrefix("arm64") else {
            let bytes = rows.compactMap(\.bytes)
            return bytes.count == rows.count ? bytes : nil
        }
        var result: [[UInt8]] = []
        for row in rows {
            guard let word = row.opcode, word <= UInt64(UInt32.max) else {
                return nil
            }
            result.append((0..<4).map { UInt8((word >> (8 * UInt64($0))) & 0xff) })
        }
        return result
    }

    /// The text to copy, one line per instruction. Nil when the format
    /// needs bytes that are not known, or when there are no rows.
    public static func text(
        _ format: InstructionCopyFormat,
        rows: [InstructionRow],
        architecture: String?
    ) -> String? {
        guard !rows.isEmpty else {
            return nil
        }
        if format == .listing {
            return rows.map(DamselFormat.instructionRow).joined(separator: "\n")
        }
        guard let bytes = bytesPerRow(for: rows, architecture: architecture) else {
            return nil
        }
        switch format {
        case .listing:
            return nil
        case .hexBytes:
            return bytes.map { $0.map(hex).joined(separator: " ") }.joined(separator: "\n")
        case .cArray:
            return "const unsigned char bytes[] = {\n" + literalLines(bytes) + "\n};"
        case .pythonBytes:
            return "b\"" + bytes.joined().map { "\\x" + hex($0) }.joined() + "\""
        case .swiftArray:
            return "let bytes: [UInt8] = [\n" + literalLines(bytes) + "\n]"
        }
    }

    static func hex(_ byte: UInt8) -> String {
        let text = String(byte, radix: 16)
        return byte < 0x10 ? "0" + text : text
    }

    private static func literalLines(_ bytes: [[UInt8]]) -> String {
        bytes
            .map { "    " + $0.map { "0x" + hex($0) + "," }.joined(separator: " ") }
            .joined(separator: "\n")
    }
}

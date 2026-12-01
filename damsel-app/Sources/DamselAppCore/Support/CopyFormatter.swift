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
    /// not known. A row carries its instruction word, which gives the
    /// bytes only where every instruction is one little-endian 32-bit
    /// word: on arm64 and arm64e. Other architectures need a byte field
    /// from the server.
    public static func bytesPerRow(for rows: [InstructionRow], architecture: String?) -> [[UInt8]]? {
        guard let architecture, architecture.lowercased().hasPrefix("arm64"), !rows.isEmpty else {
            return nil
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

    private static func hex(_ byte: UInt8) -> String {
        let text = String(byte, radix: 16)
        return byte < 0x10 ? "0" + text : text
    }

    private static func literalLines(_ bytes: [[UInt8]]) -> String {
        bytes
            .map { "    " + $0.map { "0x" + hex($0) + "," }.joined(separator: " ") }
            .joined(separator: "\n")
    }
}

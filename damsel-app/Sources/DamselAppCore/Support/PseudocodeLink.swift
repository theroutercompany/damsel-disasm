import Foundation

/// The link between the pseudocode lines and the rows of the listing
/// when both show side by side (MAC-F07).
public enum PseudocodeLink {
    /// Where the choice to show the pseudocode beside the listing is kept.
    public static let splitDefaultsKey = "DamselPseudocodeBesideListing"

    /// The number a source address of a line stands for. The server
    /// writes the addresses in hex, with or without `0x`.
    public static func address(_ text: String) -> UInt64? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        let digits: Substring
        if trimmed.hasPrefix("0x") || trimmed.hasPrefix("0X") {
            digits = trimmed.dropFirst(2)
        } else {
            digits = Substring(trimmed)
        }
        guard !digits.isEmpty else {
            return nil
        }
        return UInt64(digits, radix: 16)
    }

    /// The lines whose source addresses contain `address`, in rising
    /// order. Empty when no instruction is selected or no line names
    /// the address.
    public static func highlightedLines(for address: UInt64?, in lines: [PseudocodeLine]) -> [Int] {
        guard let address else {
            return []
        }
        var marked: [Int] = []
        for (index, line) in lines.enumerated() {
            if line.addresses.contains(where: { self.address($0) == address }) {
                marked.append(index)
            }
        }
        return marked
    }

    /// The first source address of `line` that can be read. Nil for a
    /// line without addresses.
    public static func firstSourceAddress(of line: PseudocodeLine) -> UInt64? {
        for text in line.addresses {
            if let value = address(text) {
                return value
            }
        }
        return nil
    }

    /// The text of the lines, one line each, for the clipboard.
    public static func text(of lines: [PseudocodeLine]) -> String {
        lines.map(\.text).joined(separator: "\n")
    }

    /// The row of the instruction at `address`. Nil when the listing
    /// has no instruction that starts there.
    public static func instructionRow(for address: UInt64, in instructions: [InstructionRow]) -> Int? {
        instructions.firstIndex(where: { $0.address == address })
    }
}

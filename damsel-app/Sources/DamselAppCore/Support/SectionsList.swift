import Foundation

/// The band of an entropy value (issue 553): `high` is above 7.2 bits per
/// byte, which compressed or encrypted bytes reach; `absent` is no value.
enum SectionEntropyBand: Equatable {
    case absent
    case normal
    case high
}

/// The Sections navigator of an image (issue 553): the rules and the texts
/// of its list. The server measures once per image; the list asks once and
/// the Refresh button asks again.
enum SectionsList {
    /// Entropy above this many bits per byte is marked.
    static let highEntropyBits = 7.2

    /// Whether a row can be opened: only a section whose bytes are in the
    /// file has something to decode (not zero-fill, not unreadable).
    static func canOpen(_ entry: SectionEntry) -> Bool {
        entry.fileBacked == .file
    }

    static let cannotOpenHelp = "This section has no bytes in the file, so there is nothing to decode."

    static let noServerMessage = "The Damsel server is not running."
    static let noImageMessage = "No binary is loaded."
    static let loadingText = "Loading sections..."
    static let emptyText = "No sections."
    static let highEntropyText = "likely compressed or encrypted"
    static let noFileBytesText = "no file bytes"
    static let unreadableText = "unreadable"
    static let zeroFillText = "zero-fill"
    static let refreshTitle = "Refresh"
    static let retryTitle = "Retry"
    static let refreshHelp = "Ask the server for the sections again."
    static let flagsLegend = "r read, w write, x execute, ? the image does not say"

    private static let sizeUnits = ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"]

    // MARK: Names and flags

    /// The name of a section: `__TEXT,__text` for a Mach-O, the name alone
    /// where there is no segment (an ELF).
    static func displayName(for entry: SectionEntry) -> String {
        guard let segment = entry.segment, !segment.isEmpty else {
            return entry.name
        }
        return "\(segment),\(entry.name)"
    }

    /// The three permissions as `rwx`, with `-` for a permission that is
    /// off and `?` for one that the image does not say.
    static func flagsText(read: Bool?, write: Bool?, execute: Bool?) -> String {
        flag(read, "r") + flag(write, "w") + flag(execute, "x")
    }

    static func flagsText(for entry: SectionEntry) -> String {
        flagsText(read: entry.read, write: entry.write, execute: entry.execute)
    }

    private static func flag(_ value: Bool?, _ letter: String) -> String {
        guard let value else {
            return "?"
        }
        return value ? letter : "-"
    }

    // MARK: Sizes and ranges

    /// A size for the eye: bytes below 1024, then one decimal of the
    /// largest binary unit that keeps the value under 1024.
    static func sizeText(_ bytes: UInt64) -> String {
        guard bytes >= 1024 else {
            return "\(bytes) B"
        }
        var value = Double(bytes)
        var unit = -1
        while value >= 1024, unit < sizeUnits.count - 1 {
            value /= 1024
            unit += 1
        }
        // 1023.96 prints as 1024.0: move to the next unit instead.
        if (value * 10).rounded() / 10 >= 1024, unit < sizeUnits.count - 1 {
            value /= 1024
            unit += 1
        }
        return String(format: "%.1f", value) + " " + sizeUnits[unit]
    }

    /// The address range of a section, end excluded, or the address and
    /// "(empty)" for a section with no size. An end past the address
    /// space is cut at its last address.
    static func rangeText(for entry: SectionEntry, format: (UInt64) -> String) -> String {
        guard entry.size > 0 else {
            return format(entry.address) + " (empty)"
        }
        let (end, overflow) = entry.address.addingReportingOverflow(entry.size)
        return format(entry.address) + "-" + format(overflow ? UInt64.max : end)
    }

    /// The sizes of a row: in memory, then what the file holds.
    static func sizesText(for entry: SectionEntry) -> String {
        let memory = "\(sizeText(entry.size)) in memory"
        switch entry.fileBacked {
        case .file:
            return memory + " · \(sizeText(entry.fileSize)) in file"
        case .zeroFill:
            return memory + " · " + zeroFillText
        case .unreadable:
            return memory + " · " + unreadableText
        }
    }

    /// The tooltip of a row: where a click goes, the exact sizes, the
    /// permissions and the note of the server about them.
    static func helpText(for entry: SectionEntry, format: (UInt64) -> String) -> String {
        var lines = [
            "Jump to \(format(entry.address))",
            "Size in memory: \(format(entry.size))",
            "Size in file: \(format(entry.fileSize))",
            "Permissions: \(flagsText(for: entry)) (\(flagsLegend))",
        ]
        if let note = entry.note, !note.isEmpty {
            lines.append("Note: \(note)")
        }
        return lines.joined(separator: "\n")
    }

    // MARK: Entropy

    static func entropyBand(_ bits: Double?) -> SectionEntropyBand {
        guard let bits else {
            return .absent
        }
        return bits > highEntropyBits ? .high : .normal
    }

    /// The share of the bar that an entropy fills: 8 bits per byte is all
    /// of it, and no value is none.
    static func entropyFraction(_ bits: Double?) -> Double {
        guard let bits else {
            return 0
        }
        return min(max(bits / 8, 0), 1)
    }

    /// The entropy as text, or why there is none: a section that is not
    /// readable says so, any other has no bytes in the file.
    static func entropyText(bits: Double?, sampled: Bool, backing: SectionBacking) -> String {
        guard let bits else {
            return backing == .unreadable ? unreadableText : noFileBytesText
        }
        let value = String(format: "%.2f", bits) + " bits/byte"
        return sampled ? value + " (sampled)" : value
    }

    /// The entropy line of a row: the text, and the mark of a high value.
    static func entropyLine(bits: Double?, sampled: Bool, backing: SectionBacking) -> String {
        let text = entropyText(bits: bits, sampled: sampled, backing: backing)
        guard entropyBand(bits) == .high else {
            return text
        }
        return text + " · " + highEntropyText
    }

    static func entropyLine(for entry: SectionEntry) -> String {
        entropyLine(bits: entry.entropy, sampled: entry.sampled, backing: entry.fileBacked)
    }

    // MARK: List

    /// The line above the rows: the size and the entropy of the whole
    /// file, nil before an answer.
    static func headerText(file: SectionsFileSummary?) -> String? {
        guard let file else {
            return nil
        }
        let line = entropyLine(bits: file.entropy, sampled: file.sampled, backing: .file)
        return "File: \(sizeText(file.size)) · \(line)"
    }

    /// The count beside the title, empty before the first answer.
    static func countText(_ state: SectionsState) -> String {
        guard state.file != nil else {
            return ""
        }
        return "\(state.sections.count)"
    }

    /// What the list says in place of rows, nil while it has rows.
    static func statusText(load: SectionsLoad, rowsShown: Int) -> String? {
        switch load {
        case .idle, .loading:
            return rowsShown == 0 ? loadingText : nil
        case .loaded:
            return rowsShown == 0 ? emptyText : nil
        case .failed(let message):
            return message
        }
    }

    /// The title of the button that asks again: Retry after a refusal.
    static func buttonTitle(for load: SectionsLoad) -> String {
        if case .failed = load {
            return retryTitle
        }
        return refreshTitle
    }
}

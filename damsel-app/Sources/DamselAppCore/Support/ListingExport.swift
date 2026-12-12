import Foundation

/// The forms in which the listing of a function is exported (issue 544).
public enum ListingExportFormat: String, CaseIterable, Identifiable, Sendable {
    case text
    case markdown

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .text:
            return "Plain text"
        case .markdown:
            return "Markdown"
        }
    }

    /// The extension of the default file name: `s` for assembly text.
    public var fileExtension: String {
        switch self {
        case .text:
            return "s"
        case .markdown:
            return "md"
        }
    }
}

/// Where a function starts and, as far as the app knows, ends.
struct ListingExtent: Equatable, Sendable {
    /// The address of the first instruction.
    let start: UInt64
    /// The address after the last instruction, nil when nothing known ends
    /// the function.
    let end: UInt64?
    /// True when a row with a name, after the first row, ends the
    /// function too. That holds without a project, where `end` is only the
    /// next name the listing shows or the end of the section.
    let endsAtLabel: Bool
}

/// The rows of a function, and whether the rows that were cut hold a row
/// that ends it.
struct TrimmedListing: Equatable, Sendable {
    let rows: [InstructionRow]
    /// True when a row after the function was seen, so the function is
    /// whole in the rows that were cut.
    let isClosed: Bool
}

/// The text of Export Function Listing (issue 544): the pure rules of the
/// header, the lines, the escapes, the fence, the bound and the name of
/// the file.
enum ListingExport {
    /// The most instructions an export holds. A function above it is
    /// refused: the text would be a very large string.
    static let instructionLimit = 20_000
    /// How many instructions one request asks for when nothing known ends
    /// the function.
    static let pageSize = 4096
    /// How many requests one export sends at most for a bound of `limit`
    /// instructions: a page of the server may hold only a thousand
    /// instructions, and eight more requests cover the rows of the next
    /// function. A server that never reaches the end of the function
    /// stops here.
    static func maxRequests(limit: Int) -> Int {
        limit / 1000 + 8
    }
    /// How many lines the sheet previews.
    static let previewLines = 200

    static let noFunctionMessage = "No function holds the selected instruction."
    static let noListingReason = "Decode a listing first."
    static let fetchFailedMessage = "The server did not return the listing of the function."

    static func noRowsMessage(for name: String) -> String {
        "There are no instructions to export for \(escaped(name))."
    }

    static func tooLargeMessage(for name: String, limit: Int = instructionLimit) -> String {
        "\(escaped(name)) has more than \(limit) instructions: too many to export. Nothing was built."
    }

    // MARK: - Escapes

    /// The text with line ends and tabs as the escapes `\r`, `\n` and
    /// `\t`, and any other control, format or separator character as
    /// U+FFFD, so that a name or a comment of the binary or of the user
    /// never writes a raw control character.
    static func escaped(_ text: String) -> String {
        var result = ""
        for scalar in text.unicodeScalars {
            switch scalar {
            case "\r":
                result += "\\r"
            case "\n":
                result += "\\n"
            case "\t":
                result += "\\t"
            default:
                if isHidden(scalar) {
                    result += "\u{FFFD}"
                } else {
                    result.unicodeScalars.append(scalar)
                }
            }
        }
        return result
    }

    private static func isHidden(_ scalar: Unicode.Scalar) -> Bool {
        switch scalar.properties.generalCategory {
        case .control, .format, .lineSeparator, .paragraphSeparator:
            return true
        default:
            return false
        }
    }

    // MARK: - The text

    /// The export of `rows`: a header, then for each row the names above
    /// it and one line of address, bytes, instruction text and comment,
    /// the columns aligned. The Markdown form wraps the same lines in a
    /// fenced block that is longer than any run of backticks inside it.
    /// Every line ends with a line feed. Nil without rows and with more
    /// than `limit`.
    static func document(
        format: ListingExportFormat,
        file: String,
        architecture: String,
        function: String,
        rows: [InstructionRow],
        limit: Int = instructionLimit
    ) -> String? {
        guard !rows.isEmpty, rows.count <= limit else {
            return nil
        }
        let body = lines(file: file, architecture: architecture, function: function, rows: rows)
        switch format {
        case .text:
            return body.joined(separator: "\n") + "\n"
        case .markdown:
            let marker = fence(for: body)
            return ([marker + "asm"] + body + [marker]).joined(separator: "\n") + "\n"
        }
    }

    /// `1 instruction`, `16 instructions`.
    static func countText(_ count: Int) -> String {
        "\(count) \(count == 1 ? "instruction" : "instructions")"
    }

    /// The subtitle of the sheet: the escaped name and the count.
    static func subtitle(function: String, count: Int) -> String {
        escaped(function) + " \u{B7} " + countText(count)
    }

    static func lines(file: String, architecture: String, function: String, rows: [InstructionRow]) -> [String] {
        let addresses = rows.map { DamselFormat.address($0.address) }
        let addressWidth = addresses.map(\.count).max() ?? 0
        let bytes = rows.map { bytesText(of: $0, architecture: architecture) }
        let anyBytes = bytes.contains { !$0.isEmpty }
        let bytesWidth = max(2, bytes.map(\.count).max() ?? 0)

        var result = [
            trimmed("; file: " + escaped(file)),
            trimmed("; architecture: " + escaped(architecture)),
            trimmed("; function: " + escaped(function) + " (\(countText(rows.count)))"),
            "",
        ]
        for (index, row) in rows.enumerated() {
            let names = row.labels
                .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                .filter { !$0.isEmpty }
                .map(escaped)
            if !names.isEmpty {
                result.append(names.joined(separator: ", ") + ":")
            }
            var columns = [padded(addresses[index], to: addressWidth)]
            if anyBytes {
                columns.append(padded(bytes[index].isEmpty ? "--" : bytes[index], to: bytesWidth))
            }
            columns.append(escaped(row.rendered))
            var line = columns.joined(separator: "  ")
            let comment = escaped(InstructionComment.text(for: row))
            if !comment.isEmpty {
                line += "  ; " + comment
            }
            result.append(trimmed(line))
        }
        return result
    }

    /// The bytes of the row as hex pairs with spaces, empty when they are
    /// not known.
    static func bytesText(of row: InstructionRow, architecture: String) -> String {
        guard let bytes = CopyFormatter.bytesPerRow(for: [row], architecture: architecture)?.first else {
            return ""
        }
        return bytes.map(CopyFormatter.hex).joined(separator: " ")
    }

    /// The fence of a Markdown block: three backticks, or one more than
    /// the longest run of backticks in `lines`, so that nothing inside can
    /// close the block.
    static func fence(for lines: [String]) -> String {
        var longest = 0
        for line in lines {
            var run = 0
            for scalar in line.unicodeScalars {
                if scalar == "`" {
                    run += 1
                    longest = max(longest, run)
                } else {
                    run = 0
                }
            }
        }
        return String(repeating: "`", count: max(3, longest + 1))
    }

    private static func padded(_ text: String, to width: Int) -> String {
        text + String(repeating: " ", count: max(0, width - text.count))
    }

    private static func trimmed(_ line: String) -> String {
        var result = line
        while result.last == " " {
            result.removeLast()
        }
        return result
    }

    // MARK: - The preview

    /// The first `maxLines` lines of `text`, and when there are more a
    /// last line that counts the others. `text` is a document: each line
    /// ends with a line feed.
    static func preview(of text: String, maxLines: Int = previewLines) -> String {
        let total = text.utf8.filter { $0 == UInt8(ascii: "\n") }.count
        guard total > maxLines else {
            return text
        }
        let shown = text
            .split(separator: "\n", maxSplits: maxLines, omittingEmptySubsequences: false)
            .prefix(maxLines)
        return shown.joined(separator: "\n") + "\n; ... \(total - maxLines) more lines in the export\n"
    }

    // MARK: - The name of the file

    /// `<file>-<function>.s` or `.md`. Slashes, colons and control
    /// characters are written as underscores. Leading dots, dashes and
    /// spaces are dropped, so that a name never starts with `-`, each
    /// part is cut after 50 characters, and spaces at the ends are
    /// trimmed after each step. With neither part the name is
    /// `listing`.
    static func fileName(file: String?, function: String, format: ListingExportFormat) -> String {
        let parts = [fileNamePart(file ?? ""), fileNamePart(function)].filter { !$0.isEmpty }
        let base = parts.isEmpty ? "listing" : parts.joined(separator: "-")
        return base + "." + format.fileExtension
    }

    private static func fileNamePart(_ text: String) -> String {
        var safe = ""
        for scalar in text.unicodeScalars {
            if scalar == "/" || scalar == ":" || isHidden(scalar) {
                safe += "_"
            } else {
                safe.unicodeScalars.append(scalar)
            }
        }
        safe = String(safe.drop(while: { $0 == "." || $0 == "-" || $0.isWhitespace }))
        return String(safe.prefix(50)).trimmingCharacters(in: .whitespaces)
    }

    // MARK: - The extent of the function

    /// The end of the section of `sections` that holds `address`, nil
    /// when none holds it.
    static func sectionEnd(holding address: UInt64, in sections: [SectionSummary]) -> UInt64? {
        for section in sections where address >= section.address && address - section.address < section.size {
            let (end, overflow) = section.address.addingReportingOverflow(section.size)
            return overflow ? UInt64.max : end
        }
        return nil
    }

    /// Where the function that starts at `start` ends. In a project the
    /// next function ends it (`next`, nil when there is none). Without a
    /// project the next row with a name in `listing` ends it. In either
    /// case the end of the section ends it too, when that comes first.
    /// Without a project a name ends the function at any later row, when
    /// the end is only the end of the section or none is known.
    static func extent(
        start: UInt64,
        next: UInt64?,
        inProject: Bool,
        listing: [InstructionRow],
        sections: [SectionSummary]
    ) -> ListingExtent {
        var end = next
        if !inProject {
            end = listing.first { $0.address > start && ListingLayout.hasLabel($0) }?.address
        }
        var endsAtLabel = !inProject && end == nil
        if let sectionEnd = sectionEnd(holding: start, in: sections) {
            if let current = end {
                if sectionEnd < current {
                    end = sectionEnd
                    endsAtLabel = !inProject
                }
            } else {
                end = sectionEnd
            }
        }
        return ListingExtent(start: start, end: end, endsAtLabel: endsAtLabel)
    }

    /// The rows of `rows` from the one at `extent.start` up to, not
    /// including, the row that ends the function.
    static func trim(_ rows: [InstructionRow], to extent: ListingExtent) -> TrimmedListing {
        var kept: [InstructionRow] = []
        for row in rows {
            if row.address < extent.start {
                continue
            }
            if let end = extent.end, row.address >= end {
                return TrimmedListing(rows: kept, isClosed: true)
            }
            if extent.endsAtLabel, !kept.isEmpty, ListingLayout.hasLabel(row) {
                return TrimmedListing(rows: kept, isClosed: true)
            }
            kept.append(row)
        }
        return TrimmedListing(rows: kept, isClosed: false)
    }
}

/// The sheet of Export Function Listing: the function, the rows, and the
/// text of the chosen format.
public struct ListingExportState: Equatable, Sendable {
    public let functionName: String
    public let fileName: String
    public let architecture: String
    public let instructionCount: Int
    public private(set) var format: ListingExportFormat
    /// The whole text to copy or to save.
    public private(set) var text: String
    /// The first lines of `text`, which the sheet shows.
    public private(set) var preview: String
    let rows: [InstructionRow]

    init(functionName: String, fileName: String, architecture: String, rows: [InstructionRow]) {
        self.functionName = functionName
        self.fileName = fileName
        self.architecture = architecture
        self.rows = rows
        instructionCount = rows.count
        format = .text
        text = ""
        preview = ""
        render()
    }

    /// The name the save panel starts with.
    public var suggestedFileName: String {
        ListingExport.fileName(file: fileName, function: functionName, format: format)
    }

    mutating func show(_ format: ListingExportFormat) {
        self.format = format
        render()
    }

    private mutating func render() {
        text = ListingExport.document(
            format: format,
            file: fileName,
            architecture: architecture,
            function: functionName,
            rows: rows,
            limit: rows.count
        ) ?? ""
        preview = ListingExport.preview(of: text)
    }
}

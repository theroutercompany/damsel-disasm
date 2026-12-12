import Foundation

/// The Bytes navigator of an image (issue 537): the check of a pattern, and
/// the texts of its list.
///
/// A pattern is hex bytes with whitespace between groups and `??` for any
/// byte (`48 8b ?? 24`). The rules are those of the server (`Pattern::parse`
/// in `damsel-cli/src/ui/find_bytes.rs`), so that the field says what is
/// wrong before a request is made: a group has an even number of
/// characters, each pair is two hex digits or `??`, the pattern has 1 to
/// 256 bytes, and at least one byte is fixed. A byte is never split by
/// whitespace.
enum FindBytesPattern {
    /// The most bytes of a pattern.
    static let maxBytes = 256
    /// How many matches a request asks for.
    static let pageSize = 100

    static let emptyMessage = "the pattern is empty; give hex bytes, with `??` for any byte"
    static let noFixedByteMessage = "the pattern has no fixed byte; every byte is `??`"
    static let noServerMessage = "The Damsel server is not running."
    static let noImageMessage = "No binary is loaded."
    static let idleText = "Type hex bytes, with ?? for any byte, and press Return."
    static let loadingText = "Searching..."
    static let noMatchText = "No match."
    static let scanLimitNote = "Scan limit reached; Load More continues"
    static let noFunctionText = "no function"

    /// What the check of a pattern found.
    enum Check: Equatable {
        /// The pattern is fine and has this many bytes.
        case valid(bytes: Int)
        /// The pattern is not fine; the text says what is wrong.
        case invalid(String)
    }

    static func check(_ text: String) -> Check {
        var bytes = 0
        var fixed = 0
        for group in groups(of: text) {
            if !group.allSatisfy({ $0.isASCII }) {
                return .invalid("`\(String(group))` holds a character that is no hex digit")
            }
            let scalars = Array(group)
            if scalars.count % 2 != 0 {
                return .invalid(
                    "`\(String(group))` has an odd number of digits; write each byte as two hex digits or `??`"
                )
            }
            var index = 0
            while index < scalars.count {
                let high = scalars[index]
                let low = scalars[index + 1]
                index += 2
                if high == "?" && low == "?" {
                    bytes += 1
                } else if isHexDigit(high) && isHexDigit(low) {
                    bytes += 1
                    fixed += 1
                } else {
                    var pair = String.UnicodeScalarView()
                    pair.append(high)
                    pair.append(low)
                    return .invalid("`\(String(pair))` is no byte; write two hex digits or `??`")
                }
            }
        }
        if bytes == 0 {
            return .invalid(emptyMessage)
        }
        if bytes > maxBytes {
            return .invalid("the pattern has \(bytes) bytes; at most \(maxBytes) are allowed")
        }
        if fixed == 0 {
            return .invalid(noFixedByteMessage)
        }
        return .valid(bytes: bytes)
    }

    /// The message of a pattern that is no pattern, nil for a good one.
    static func problem(in text: String) -> String? {
        if case let .invalid(message) = check(text) {
            return message
        }
        return nil
    }

    /// The groups of `text` between ASCII whitespace (space, tab, line feed,
    /// form feed, carriage return), as the server splits them.
    private static func groups(of text: String) -> [String.UnicodeScalarView] {
        var groups: [String.UnicodeScalarView] = []
        var current = String.UnicodeScalarView()
        for scalar in text.unicodeScalars {
            if isASCIIWhitespace(scalar) {
                if !current.isEmpty {
                    groups.append(current)
                    current = String.UnicodeScalarView()
                }
            } else {
                current.append(scalar)
            }
        }
        if !current.isEmpty {
            groups.append(current)
        }
        return groups
    }

    private static func isASCIIWhitespace(_ scalar: Unicode.Scalar) -> Bool {
        switch scalar.value {
        case 0x20, 0x09, 0x0A, 0x0C, 0x0D:
            return true
        default:
            return false
        }
    }

    private static func isHexDigit(_ scalar: Unicode.Scalar) -> Bool {
        switch scalar.value {
        case 0x30...0x39, 0x41...0x46, 0x61...0x66:
            return true
        default:
            return false
        }
    }

    // MARK: - Texts of the list

    /// The function of a match and the distance from its start:
    /// `main+0x10`, or `main` at its start, or `no function`.
    static func functionText(for match: FindBytesMatch) -> String {
        guard let function = match.function else {
            return noFunctionText
        }
        guard match.address > function.address else {
            return function.name
        }
        return "\(function.name)+0x\(String(match.address - function.address, radix: 16))"
    }

    /// The second line of a row: the section and the function.
    static func detailText(for match: FindBytesMatch) -> String {
        "\(match.section) · \(functionText(for: match))"
    }

    /// The count beside the title, empty before the first match. A `+`
    /// says that the search did not reach the end of the image.
    static func countText(matches: Int, truncated: Bool) -> String {
        guard matches > 0 else {
            return ""
        }
        return "\(matches)\(truncated ? "+" : "") match\(matches == 1 && !truncated ? "" : "es")"
    }

    /// What the list says in place of rows, nil while it has rows or a
    /// note of its own.
    static func statusText(for load: FindBytesLoad, rowsShown: Int, truncated: Bool) -> String? {
        switch load {
        case .idle:
            return rowsShown == 0 ? idleText : nil
        case .loading:
            return rowsShown == 0 ? loadingText : nil
        case .loaded:
            return rowsShown == 0 && !truncated ? noMatchText : nil
        case .failed(let message):
            return message
        }
    }

    /// The note under the rows when the scan stopped the page, nil
    /// otherwise.
    static func stoppedNote(stopped: String?) -> String? {
        stopped == "scan_limit" ? scanLimitNote : nil
    }
}

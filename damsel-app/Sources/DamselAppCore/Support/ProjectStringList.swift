import Foundation

/// The Strings navigator of an open project (MAC-F27). A binary can have
/// very many strings, so the navigator never asks for them all: it asks
/// the server for one page at a time, in address order, and asks for the
/// next page when the list is scrolled to its end. The class picker asks
/// the server; the filter field narrows the rows that are loaded.
enum ProjectStringList {
    /// How many strings one request adds to the list.
    static let pageSize = 200
    /// How many characters a row shows of the text of a string.
    static let displayLimit = 160

    /// The classes the analysis gives strings, see `damsel strings
    /// --class`. The first choice asks for every class.
    static let classChoices: [ProjectStringClassChoice] = [
        ProjectStringClassChoice(value: nil, title: "All Classes"),
        ProjectStringClassChoice(value: "format", title: "Format"),
        ProjectStringClassChoice(value: "url", title: "URL"),
        ProjectStringClassChoice(value: "path", title: "Path"),
        ProjectStringClassChoice(value: "selector_like", title: "Selector-like"),
    ]

    static let needsProjectReason =
        "Open an analysed project first. Strings are read from a project."
    static let noSelectionReason = "Select a string in the Strings list first."
    static let noServerMessage = "The Damsel server is not running."
    static let loadingText = "Loading strings..."
    static let emptyText = "No strings to list."
    static let noMatchText = "No loaded string matches the filter."
    static let unreadableText = "(no text)"
    static let emptyStringText = "(empty)"

    /// The request for the first page of `stringClass`, or for the page
    /// after the address `after`.
    static func query(
        stringClass: String?,
        after: UInt64? = nil,
        pageSize: Int = ProjectStringList.pageSize
    ) -> ProjectStringsQuery {
        ProjectStringsQuery(after: after, stringClass: stringClass, limit: pageSize)
    }

    /// The strings of `answer` that come after `last`, each address once,
    /// so a page never repeats a row of the list.
    static func page(_ answer: [ProjectString], after last: UInt64?) -> [ProjectString] {
        var strings: [ProjectString] = []
        var previous = last
        for string in answer {
            if let listed = previous, string.address <= listed {
                continue
            }
            strings.append(string)
            previous = string.address
        }
        return strings
    }

    /// The rows of `strings` that the filter text keeps: those whose
    /// text contains it, upper and lower case alike. A text that starts
    /// with `0x` also keeps the rows whose address starts with it.
    static func filter(_ strings: [ProjectString], by filterText: String) -> [ProjectString] {
        let needle = filterText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !needle.isEmpty else {
            return strings
        }
        let byAddress = needle.hasPrefix("0x")
        return strings.filter { string in
            if let text = string.text, text.lowercased().contains(needle) {
                return true
            }
            return byAddress && AddressValue(string.address).requestString.hasPrefix(needle)
        }
    }

    /// The text of a row: one line, line ends and tabs as escapes, other
    /// control characters as U+FFFD, cut after `limit` characters. A
    /// text that is cut, here or by the server, ends with an ellipsis.
    static func displayText(for string: ProjectString, limit: Int = ProjectStringList.displayLimit) -> String {
        guard let text = string.text else {
            return unreadableText
        }
        if text.isEmpty, !string.truncated {
            return emptyStringText
        }
        var shown = ""
        var count = 0
        var cut = false
        for character in text {
            if count >= limit {
                cut = true
                break
            }
            switch character {
            case "\r\n":
                shown += "\\r\\n"
            case "\n":
                shown += "\\n"
            case "\r":
                shown += "\\r"
            case "\t":
                shown += "\\t"
            default:
                if let value = character.asciiValue, value < 0x20 || value == 0x7f {
                    shown += "\u{FFFD}"
                } else {
                    shown.append(character)
                }
            }
            count += 1
        }
        if cut || string.truncated {
            shown += "…"
        }
        return shown
    }

    /// The second line of a row: the address, the encoding, and the
    /// class and the section when there are.
    static func detailText(for string: ProjectString, address: String) -> String {
        var parts = [address, string.encoding]
        if let stringClass = string.stringClass {
            parts.append(stringClass)
        }
        if let section = string.section {
            parts.append(section)
        }
        return parts.joined(separator: " · ")
    }

    /// The count beside the title: how many rows are loaded of how many
    /// the project has, and with a filter how many of them it shows.
    static func countText(shown: Int, loaded: Int, total: Int?, filtered: Bool) -> String {
        guard let total else {
            return ""
        }
        if filtered {
            return "\(shown) of \(loaded) loaded, \(total) in all"
        }
        return "\(loaded) of \(total)"
    }

    /// The line the list shows below its rows or in their place, nil
    /// when the rows say it all.
    static func statusText(for load: ProjectStringsLoad, rowsShown: Int, filtered: Bool) -> String? {
        switch load {
        case .idle, .loading:
            return rowsShown == 0 ? loadingText : nil
        case let .failed(message):
            return message
        case .loaded:
            guard rowsShown == 0 else {
                return nil
            }
            return filtered ? noMatchText : emptyText
        }
    }
}

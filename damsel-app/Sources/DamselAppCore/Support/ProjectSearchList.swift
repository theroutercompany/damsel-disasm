import Foundation

/// The Search list of an open project (issue 489). The server ranks the
/// functions, symbols and imports of the project against the typed text,
/// and the list shows the hits in that order. There is one answer per
/// text, without pages.
enum ProjectSearchList {
    /// How many hits one request asks for; the route allows 500.
    static let limit = 100
    /// The pause after the last key before the text is asked for.
    static let delayNanoseconds: UInt64 = 220_000_000

    static let needsProjectReason =
        "Open an analysed project first. The search reads a project."
    static let noServerMessage = "The Damsel server is not running."
    static let hintText = "Type a name to search the functions, symbols and imports."
    static let searchingText = "Searching..."
    static let noMatchText = "No function, symbol or import matches."

    /// The text the server is asked for: the typed text without the
    /// spaces around it. Nil for a text without a character.
    static func searchText(_ typed: String) -> String? {
        let trimmed = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }

    static func query(text: String) -> ProjectSearchQuery {
        ProjectSearchQuery(text: text, limit: limit)
    }

    /// The second line of a row: the kind, and the address of a function.
    static func rowDetail(for hit: ProjectSearchHit, address: String?) -> String {
        let kind: String
        switch hit.kind {
        case "function":
            kind = "Function"
        case "symbol":
            kind = "Symbol"
        case "import":
            kind = "Import"
        default:
            kind = "Name"
        }
        guard let address else {
            return kind
        }
        return "\(kind) · \(address)"
    }

    /// The count beside the title, empty before the first answer.
    static func countText(shown: Int, total: Int?, truncated: Bool) -> String {
        guard let total else {
            return ""
        }
        if shown < total {
            return "\(shown) of \(total)"
        }
        return truncated ? "\(shown) or more" : "\(shown)"
    }

    /// The line the list shows below its rows or in their place, nil
    /// when the rows say it all.
    static func statusText(hasProject: Bool, text: String, load: ProjectSearchLoad, rowsShown: Int) -> String? {
        guard hasProject else {
            return needsProjectReason
        }
        guard searchText(text) != nil else {
            return hintText
        }
        switch load {
        case .idle, .loading:
            return rowsShown == 0 ? searchingText : nil
        case let .failed(message):
            return message
        case .loaded:
            return rowsShown == 0 ? noMatchText : nil
        }
    }
}

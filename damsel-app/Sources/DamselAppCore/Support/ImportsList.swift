import Foundation

/// The Imports navigator of an image (issue 542): the rules and the texts
/// of its list. The server filters and pages; the list asks for one page at
/// a time and Load More asks for the next.
enum ImportsList {
    /// How many imports one request asks for; the route allows 1000.
    static let pageSize = 100
    /// The pause after the last key before the filter is asked for.
    static let delayNanoseconds: UInt64 = 220_000_000

    static let noServerMessage = "The Damsel server is not running."
    static let noImageMessage = "No binary is loaded."
    static let loadingText = "Loading imports..."
    static let emptyText = "No imports."
    static let noMatchText = "No import matches the filter."
    static let noAddressText = "no address"
    static let noAddressHelp = "This import has no address in this image, so it cannot be opened."

    /// The filter the server is asked for: the typed text without the
    /// spaces around it. Nil for a text without a character, which asks
    /// for every import.
    static func queryText(_ typed: String) -> String? {
        let trimmed = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }

    /// The last component of the path of a library, nil for none.
    static func libraryName(_ path: String?) -> String? {
        guard let path, !path.isEmpty else {
            return nil
        }
        let parts = path.split(separator: "/", omittingEmptySubsequences: true)
        guard let last = parts.last else {
            return path
        }
        return String(last)
    }

    /// True when the import has an address to go to.
    static func canOpen(_ entry: ImportEntry) -> Bool {
        entry.address != nil
    }

    /// The second line of a row: the address, the library, and the marks
    /// that are set.
    static func detailText(for entry: ImportEntry, address: String?) -> String {
        var parts = [address ?? noAddressText]
        if let library = libraryName(entry.library) {
            parts.append(library)
        }
        if entry.isLazy == true {
            parts.append("lazy")
        }
        if entry.isWeak == true {
            parts.append("weak")
        }
        return parts.joined(separator: " · ")
    }

    /// The tooltip of a row: where a click goes, or why it cannot, and the
    /// full path of the library.
    static func helpText(for entry: ImportEntry, address: String?) -> String {
        var text = noAddressHelp
        if let address {
            text = "Jump to \(address)"
        }
        if let library = entry.library, !library.isEmpty {
            text += "\nLibrary: \(library)"
        }
        return text
    }

    /// The count beside the title, empty before the first answer.
    static func countText(shown: Int, total: Int?) -> String {
        guard let total else {
            return ""
        }
        if shown < total {
            return "\(shown) of \(total)"
        }
        return "\(total)"
    }

    /// What the list says in place of rows, nil while it has rows.
    static func statusText(load: ImportsLoad, rowsShown: Int, filtered: Bool) -> String? {
        switch load {
        case .idle, .loading:
            return rowsShown == 0 ? loadingText : nil
        case .loaded:
            guard rowsShown == 0 else {
                return nil
            }
            return filtered ? noMatchText : emptyText
        case .failed(let message):
            return message
        }
    }

    /// True when the server has more imports for the filter than the list
    /// shows, and no request runs.
    static func hasMore(_ state: ImportsState) -> Bool {
        guard state.load != .loading, !state.imports.isEmpty, let total = state.total else {
            return false
        }
        return state.imports.count < total
    }

    /// True when the first page failed, so no row offers Load More: the
    /// list offers to ask again.
    static func canRetry(_ state: ImportsState) -> Bool {
        if case .failed = state.load {
            return state.imports.isEmpty
        }
        return false
    }
}

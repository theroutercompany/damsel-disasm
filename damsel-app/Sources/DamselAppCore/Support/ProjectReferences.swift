import Foundation

/// How far the answer for the References panel is.
public enum ProjectReferencesLoad: Equatable, Sendable {
    /// The server was asked and has not answered yet.
    case loading
    /// The panel shows the answer of the server.
    case loaded
    /// The server could not be asked, or it refused. The text says why.
    case failed(String)
}

/// What the References panel shows (MAC-F10): the references to one
/// address of the open project.
public struct ProjectReferences: Equatable, Sendable {
    /// The address the references refer to.
    public let target: UInt64
    public var load: ProjectReferencesLoad
    /// The references in the order of the panel: by the address that
    /// refers, lowest first.
    public var xrefs: [ProjectXref]
    /// The row that was gone to last. Next Reference and Previous
    /// Reference step from it. Nil before the first one.
    public var position: Int?

    public init(
        target: UInt64,
        load: ProjectReferencesLoad,
        xrefs: [ProjectXref] = [],
        position: Int? = nil
    ) {
        self.target = target
        self.load = load
        self.xrefs = xrefs
        self.position = position
    }
}

/// One row of the References panel: the kind of the reference, the
/// address that refers, and the function that holds that address when
/// the Functions list tells.
public struct ProjectReferenceRow: Equatable, Identifiable, Sendable {
    /// The place of the row in the panel, from 0.
    public let index: Int
    public let kind: String
    public let address: UInt64
    public let function: ProjectFunction?

    public var id: Int { index }

    public init(index: Int, kind: String, address: UInt64, function: ProjectFunction?) {
        self.index = index
        self.kind = kind
        self.address = address
        self.function = function
    }
}

/// The rules of the References panel.
enum ProjectReferenceList {
    /// The key that lists the references to the selected row of the
    /// listing, without a modifier.
    static let listingKey = "x"
    /// How many rows the panel shows at most. A much used address can
    /// have very many references. Next Reference and Previous Reference
    /// walk them all.
    static let rowLimit = 500
    /// The height of the panel with rows, and with a status line only.
    static let rowsPanelHeight = 240.0
    static let statusPanelHeight = 84.0

    static let needsProjectReason =
        "Open an analysed project first. References are read from a project."
    static let notListedReason = "List the references to an address first."
    static let loadingReason = "Wait for the references to load."
    static let failedReason = "The references could not be loaded."
    static let emptyReason = "Nothing refers to the address."
    static let lastReason = "This is the last reference."
    static let firstReason = "This is the first reference."
    static let loadingText = "Loading references..."
    static let noServerMessage = "The Damsel server is not running."

    /// True for the characters of the listing key, in either case.
    static func isListingKey(_ characters: String?) -> Bool {
        characters?.lowercased() == listingKey
    }

    /// The references by the address that refers, lowest first. Those
    /// with the same address keep the order of the server.
    static func ordered(_ xrefs: [ProjectXref]) -> [ProjectXref] {
        xrefs.enumerated()
            .sorted { lhs, rhs in
                if lhs.element.from == rhs.element.from {
                    return lhs.offset < rhs.offset
                }
                return lhs.element.from < rhs.element.from
            }
            .map { $0.element }
    }

    /// What the panel says when no reference refers to `target`.
    static func emptyText(for target: UInt64) -> String {
        "Nothing refers to \(DamselFormat.address(target))."
    }

    /// The line the panel shows above or in place of its rows, nil when
    /// the rows say it all.
    static func statusText(for references: ProjectReferences) -> String? {
        switch references.load {
        case .loading:
            return loadingText
        case let .failed(message):
            return message
        case .loaded:
            return references.xrefs.isEmpty ? emptyText(for: references.target) : nil
        }
    }

    /// The rows the panel shows of `count` references: all of them up to
    /// `limit`. Of more, it shows `limit` rows around `position`, the
    /// row that was gone to last, and the first ones without a position.
    static func shownRows(count: Int, position: Int?, limit: Int = rowLimit) -> Range<Int> {
        guard limit > 0, count > limit else {
            return 0..<max(count, 0)
        }
        let start = min(max((position ?? 0) - limit / 2, 0), count - limit)
        return start..<(start + limit)
    }

    /// The line above the rows when the panel leaves out `count`
    /// references before them, nil when it leaves out none.
    static func hiddenBeforeText(_ count: Int) -> String? {
        count > 0 ? "\(count) more before these" : nil
    }

    /// The line below the rows when the panel leaves out `count`
    /// references after them, nil when it leaves out none.
    static func hiddenAfterText(_ count: Int) -> String? {
        count > 0 ? "and \(count) more" : nil
    }

    /// The height of the panel: less while it has a status line only.
    static func panelHeight(for references: ProjectReferences) -> Double {
        references.xrefs.isEmpty ? statusPanelHeight : rowsPanelHeight
    }

    /// How a row names the kind of a reference. The server sends the
    /// kind as it stores it, for example `call`.
    static func kindText(_ kind: String) -> String {
        kind.isEmpty ? "reference" : kind
    }

    /// The function that holds `address`: the one with the greatest
    /// start at or before it. `functions` are rows of the Functions list
    /// without a name filter, in address order, so no function is left
    /// out between two of them. The last row tells nothing when the
    /// server has more functions after it (`hasMore`), because one of
    /// those can start at or before the address.
    static func holder(
        of address: UInt64,
        in functions: [ProjectFunction],
        hasMore: Bool
    ) -> ProjectFunction? {
        // The count of the functions that start at or before the address.
        var low = 0
        var high = functions.count
        while low < high {
            let middle = (low + high) / 2
            if functions[middle].address <= address {
                low = middle + 1
            } else {
                high = middle
            }
        }
        guard low > 0 else {
            return nil
        }
        if low == functions.count, hasMore {
            return nil
        }
        return functions[low - 1]
    }

    /// The row a step goes to, nil when there is none. Without a
    /// position Next goes to the first row and Previous to the last. A
    /// step stops at the ends of the list.
    static func step(from position: Int?, _ direction: FindDirection, count: Int) -> Int? {
        guard count > 0 else {
            return nil
        }
        let index: Int
        switch direction {
        case .next:
            index = position.map { $0 + 1 } ?? 0
        case .previous:
            index = position.map { $0 - 1 } ?? count - 1
        }
        return (0..<count).contains(index) ? index : nil
    }
}

import Foundation

/// One row of the command palette, from any of its groups.
public enum DamselPaletteEntry: Equatable, Identifiable, Sendable {
    case address(DamselAddressPaletteResult)
    case workbenchRoute(DamselWorkbenchRoutePaletteResult)
    case bookmark(DamselBookmarkPaletteResult)
    case recentRoute(DamselRecentRoutePaletteResult)
    case goTo(DamselGoToPaletteResult)
    case symbol(DamselSymbolPaletteResult)
    case basicBlock(DamselBasicBlockPaletteResult)
    case analysisFact(DamselAnalysisFactPaletteResult)
    case instruction(DamselInstructionPaletteResult)
    case section(DamselSectionPaletteResult)
    case command(DamselCommandPaletteResult)

    /// Unique over all groups: the group name, a colon, the row's own id.
    public var id: String {
        switch self {
        case .address(let result):
            return "address:\(result.address.displayString)"
        case .workbenchRoute(let result):
            return "route:\(result.id)"
        case .bookmark(let result):
            return "bookmark:\(DamselFormat.address(result.id))"
        case .recentRoute(let result):
            return "recent:\(result.id)"
        case .goTo(let result):
            return "goto:\(result.id)"
        case .symbol(let result):
            return "symbol:\(result.id)"
        case .basicBlock(let result):
            return "block:\(result.id)"
        case .analysisFact(let result):
            return "fact:\(result.id)"
        case .instruction(let result):
            return "instruction:\(DamselFormat.address(result.id))"
        case .section(let result):
            return "section:\(result.id)"
        case .command(let result):
            return "command:\(result.id.rawValue)"
        }
    }

    /// False for a disabled command, for a block without an address and
    /// for a go-to row that shows a refusal.
    public var canRun: Bool {
        switch self {
        case .goTo(let result):
            return result.address != nil
        case .basicBlock(let result):
            return result.route != nil
        case .command(let result):
            return result.availability.isEnabled
        default:
            return true
        }
    }

    public var commandID: DamselCommandID? {
        if case .command(let result) = self {
            return result.id
        }
        return nil
    }

    /// The name of a symbol row, nil for any other row (MAC-F02).
    public var symbolName: String? {
        if case .symbol(let result) = self {
            return result.name
        }
        return nil
    }
}

/// A bookmark as a palette row (MAC-F11).
public struct DamselBookmarkPaletteResult: Equatable, Identifiable, Sendable {
    public let bookmark: Bookmark

    public var id: UInt64 {
        bookmark.address
    }

    public var title: String {
        bookmark.name
    }

    public var subtitle: String {
        "Bookmark · \(DamselFormat.address(bookmark.address))"
    }
}

public extension DamselCommandPalette {
    /// Every palette row for the query, in the order the palette shows
    /// them: address, route, bookmarks, recent routes, go to, symbols, blocks,
    /// analysis facts, instructions, sections, commands.
    ///
    /// A query that starts with `:bm` lists bookmarks only. `symbols`
    /// are the names the server answered for the query (MAC-F02).
    /// `goTo` is the answer of the resolve route for the query (issue 432).
    /// `commands` are the commands with the shortcuts of the keymap
    /// (MAC-F22).
    static func entries(
        matching query: String,
        recentRoutes: [WorkbenchRoute],
        sections: [SectionSummary],
        instructions: [InstructionRow],
        analysis: AnalysisPayload?,
        basicBlocks: [BasicBlockSummary]? = nil,
        bookmarks: [Bookmark] = [],
        symbols: [String] = [],
        goTo: DamselGoToPaletteResult? = nil,
        commands: [DamselCommandDescriptor] = DamselCommandRegistry.all,
        availability: (DamselCommandID) -> DamselCommandAvailability
    ) -> [DamselPaletteEntry] {
        if bookmarkOnlyQuery(query) != nil {
            return bookmarkResults(matching: query, bookmarks: bookmarks).map(DamselPaletteEntry.bookmark)
        }
        var entries: [DamselPaletteEntry] = []
        if let result = addressResult(matching: query) {
            entries.append(.address(result))
        }
        if let result = workbenchRouteResult(matching: query) {
            entries.append(.workbenchRoute(result))
        }
        entries += bookmarkResults(matching: query, bookmarks: bookmarks).map(DamselPaletteEntry.bookmark)
        entries += recentRouteResults(matching: query, routes: recentRoutes).map(DamselPaletteEntry.recentRoute)
        if let goTo {
            entries.append(.goTo(goTo))
        }
        entries += symbolResults(matching: query, symbols: symbols).map(DamselPaletteEntry.symbol)
        entries += basicBlockResults(matching: query, blocks: basicBlocks ?? analysis?.basicBlocks ?? [])
            .map(DamselPaletteEntry.basicBlock)
        entries += analysisFactResults(matching: query, analysis: analysis).map(DamselPaletteEntry.analysisFact)
        entries += instructionResults(matching: query, instructions: instructions).map(DamselPaletteEntry.instruction)
        entries += sectionResults(matching: query, sections: sections).map(DamselPaletteEntry.section)
        // The commands carry the shortcuts of the keymap (MAC-F22).
        entries += results(matching: query, descriptors: commands, availability: availability)
            .map(DamselPaletteEntry.command)
        return entries
    }

    /// The bookmarks that match the query on their name or their address
    /// (MAC-F11).
    ///
    /// `:bm` lists every bookmark in address order, and `:bm text` every
    /// bookmark that matches the text. Any other query gives at most
    /// `limit` bookmarks, and an empty query gives none. A query that is
    /// a bookmark listing word (`isBookmarkListingWord`) gives the first
    /// `limit` bookmarks: those that match the word, then the others in
    /// address order.
    static func bookmarkResults(
        matching query: String,
        bookmarks: [Bookmark],
        limit: Int = 8
    ) -> [DamselBookmarkPaletteResult] {
        if let text = bookmarkOnlyQuery(query) {
            return rankedBookmarks(bookmarks, query: text).map { DamselBookmarkPaletteResult(bookmark: $0) }
        }
        let normalizedQuery = SearchText.normalize(query)
        guard !normalizedQuery.isEmpty else {
            return []
        }
        var listed = rankedBookmarks(bookmarks, query: normalizedQuery)
        if isBookmarkListingWord(query) {
            // The bookmarks that match the word itself stay first.
            let matched = Set(listed.map(\.address))
            listed += rankedBookmarks(bookmarks, query: "").filter { !matched.contains($0.address) }
        }
        return listed
            .prefix(limit)
            .map { DamselBookmarkPaletteResult(bookmark: $0) }
    }

    /// The text after the `:bm` prefix, empty for the prefix alone. Nil
    /// when the query does not start with the prefix.
    static func bookmarkOnlyQuery(_ query: String) -> String? {
        let normalizedQuery = SearchText.normalize(query)
        if normalizedQuery == ":bm" {
            return ""
        }
        if normalizedQuery.hasPrefix(":bm ") {
            return String(normalizedQuery.dropFirst(":bm ".count))
        }
        return nil
    }

    /// True when the whole query, trimmed and in lower case, is
    /// `bookmark` or `bookmarks`, or is the start of `bookmarks` with at
    /// least 4 characters, for example `book`. A shorter start (`boo`)
    /// and a longer query (`bookmark x`) are not listing words.
    static func isBookmarkListingWord(_ query: String) -> Bool {
        let word = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return word.count >= 4 && "bookmarks".hasPrefix(word)
    }

    /// The bookmarks that match, best match first. Equal matches keep
    /// the address order. An empty query keeps every bookmark.
    private static func rankedBookmarks(_ bookmarks: [Bookmark], query: String) -> [Bookmark] {
        let ordered = bookmarks.sorted { $0.address < $1.address }
        guard !query.isEmpty else {
            return ordered
        }
        var scored: [(score: Int, bookmark: Bookmark)] = []
        for bookmark in ordered {
            if let score = bookmarkScore(bookmark, query: query) {
                scored.append((score: score, bookmark: bookmark))
            }
        }
        return scored
            .sorted { lhs, rhs in
                if lhs.score == rhs.score {
                    return lhs.bookmark.address < rhs.bookmark.address
                }
                return lhs.score < rhs.score
            }
            .map { $0.bookmark }
    }

    private static func bookmarkScore(_ bookmark: Bookmark, query: String) -> Int? {
        let name = SearchText.normalize(bookmark.name)
        let address = SearchText.normalize(DamselFormat.address(bookmark.address))
        let tokens = query.split(separator: " ").map(String.init)
        guard SearchText.matchesAllTokens(tokens, in: [name, address]) else {
            return nil
        }
        if name == query || address == query {
            return 0
        }
        if name.hasPrefix(query) {
            return 10
        }
        if name.contains(query) {
            return 20
        }
        if address.contains(query) {
            return 30
        }
        return 50
    }

    /// The row that Return runs before the user moves the highlight
    /// (MAC-D14).
    ///
    /// 1. A typed address or route, because it names one place.
    /// 2. An enabled command when the query is a command word
    ///    (`isCommandWordQuery`), so that `route` runs Copy Selected Route
    ///    and does not open a recent route. When several commands match,
    ///    the one whose title has the fewest words that are not words of
    ///    the query wins, so that `hex` runs Show Hex and not Copy as Hex
    ///    Bytes. Titles that tie keep the order of `entries`.
    /// 3. The first row that can run, in the order of `entries`. A
    ///    symbol row comes before the rows of the listing (MAC-F02).
    static func defaultEntry(matching query: String, in entries: [DamselPaletteEntry]) -> DamselPaletteEntry? {
        for entry in entries {
            switch entry {
            case .address, .workbenchRoute:
                return entry
            default:
                break
            }
        }
        let queryWords = Set(SearchText.normalize(query).split(separator: " ").map(String.init))
        var command: DamselPaletteEntry?
        var commandExtraWords = Int.max
        for entry in entries {
            guard case .command(let result) = entry, entry.canRun,
                  isCommandWordQuery(query, title: result.descriptor.title) else {
                continue
            }
            let extraWords = SearchText.normalize(result.descriptor.title)
                .split(separator: " ")
                .filter { !queryWords.contains(String($0)) }
                .count
            if extraWords < commandExtraWords {
                command = entry
                commandExtraWords = extraWords
            }
        }
        return command ?? entries.first(where: \.canRun)
    }

    /// True when the query names the command by its title: the query is
    /// the title, each query word is a whole word of the title, or the
    /// query is the start of the title.
    ///
    /// Short queries are excluded (under 3 characters for words, under 4
    /// for the start of the title), because they are more often a
    /// mnemonic or part of a symbol name, for example `in` or `add`.
    /// A query written like a symbol or a route (`_open`, `objc.copy`,
    /// `block:1`) is never a command word.
    static func isCommandWordQuery(_ query: String, title: String) -> Bool {
        guard !query.contains(where: { "_.:@".contains($0) }) else {
            return false
        }
        let normalizedQuery = SearchText.normalize(query)
        let normalizedTitle = SearchText.normalize(title)
        guard !normalizedQuery.isEmpty else {
            return false
        }
        if normalizedQuery == normalizedTitle {
            return true
        }
        guard normalizedQuery.count >= 3 else {
            return false
        }
        let titleWords = Set(normalizedTitle.split(separator: " ").map(String.init))
        let queryWords = normalizedQuery.split(separator: " ").map(String.init)
        if queryWords.allSatisfy({ titleWords.contains($0) }) {
            return true
        }
        return normalizedQuery.count >= 4 && normalizedTitle.hasPrefix(normalizedQuery)
    }
}

/// The highlighted row of the command palette (MAC-F03). It stores only
/// the row the user moved to. Until then, and when that row is gone or
/// can no longer run, the default row is highlighted.
public struct PaletteSelection: Equatable, Sendable {
    public private(set) var selectedID: String?

    public init() {}

    /// Forgets the user's choice, so the default row is highlighted.
    public mutating func reset() {
        selectedID = nil
    }

    /// The highlighted row.
    public func entry(
        in entries: [DamselPaletteEntry],
        default defaultEntry: DamselPaletteEntry?
    ) -> DamselPaletteEntry? {
        if let selectedID, let entry = entries.first(where: { $0.id == selectedID && $0.canRun }) {
            return entry
        }
        return defaultEntry
    }

    /// Moves the highlight by `delta` rows that can run. It stops at the
    /// first and the last such row.
    public mutating func move(
        by delta: Int,
        in entries: [DamselPaletteEntry],
        default defaultEntry: DamselPaletteEntry?
    ) {
        let runnable = entries.filter(\.canRun)
        guard !runnable.isEmpty else {
            selectedID = nil
            return
        }
        let current = entry(in: entries, default: defaultEntry)
        guard let index = runnable.firstIndex(where: { $0.id == current?.id }) else {
            selectedID = (delta < 0 ? runnable.last : runnable.first)?.id
            return
        }
        let target = min(max(index + delta, 0), runnable.count - 1)
        selectedID = runnable[target].id
    }

    /// The rows to move for a key: Down is 1, Up is -1.
    public static func moveDelta(forKeyCode keyCode: UInt16) -> Int? {
        switch keyCode {
        case 125:
            return 1
        case 126:
            return -1
        default:
            return nil
        }
    }
}

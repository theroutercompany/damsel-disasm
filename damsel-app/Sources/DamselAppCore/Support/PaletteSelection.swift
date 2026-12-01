import Foundation

/// One row of the command palette, from any of its groups.
public enum DamselPaletteEntry: Equatable, Identifiable, Sendable {
    case address(DamselAddressPaletteResult)
    case workbenchRoute(DamselWorkbenchRoutePaletteResult)
    case recentRoute(DamselRecentRoutePaletteResult)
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
        case .recentRoute(let result):
            return "recent:\(result.id)"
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

    /// False for a disabled command and for a block without an address.
    public var canRun: Bool {
        switch self {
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
}

public extension DamselCommandPalette {
    /// Every palette row for the query, in the order the palette shows
    /// them: address, route, recent routes, blocks, analysis facts,
    /// instructions, sections, commands.
    static func entries(
        matching query: String,
        recentRoutes: [WorkbenchRoute],
        sections: [SectionSummary],
        instructions: [InstructionRow],
        analysis: AnalysisPayload?,
        basicBlocks: [BasicBlockSummary]? = nil,
        availability: (DamselCommandID) -> DamselCommandAvailability
    ) -> [DamselPaletteEntry] {
        var entries: [DamselPaletteEntry] = []
        if let result = addressResult(matching: query) {
            entries.append(.address(result))
        }
        if let result = workbenchRouteResult(matching: query) {
            entries.append(.workbenchRoute(result))
        }
        entries += recentRouteResults(matching: query, routes: recentRoutes).map(DamselPaletteEntry.recentRoute)
        entries += basicBlockResults(matching: query, blocks: basicBlocks ?? analysis?.basicBlocks ?? [])
            .map(DamselPaletteEntry.basicBlock)
        entries += analysisFactResults(matching: query, analysis: analysis).map(DamselPaletteEntry.analysisFact)
        entries += instructionResults(matching: query, instructions: instructions).map(DamselPaletteEntry.instruction)
        entries += sectionResults(matching: query, sections: sections).map(DamselPaletteEntry.section)
        entries += results(matching: query, availability: availability).map(DamselPaletteEntry.command)
        return entries
    }

    /// The row that Return runs before the user moves the highlight
    /// (MAC-D14).
    ///
    /// 1. A typed address or route, because it names one place.
    /// 2. An enabled command when the query is a command word
    ///    (`isCommandWordQuery`), so that `route` runs Copy Selected Route
    ///    and does not open a recent route.
    /// 3. The first row that can run, in the order of `entries`.
    static func defaultEntry(matching query: String, in entries: [DamselPaletteEntry]) -> DamselPaletteEntry? {
        for entry in entries {
            switch entry {
            case .address, .workbenchRoute:
                return entry
            default:
                break
            }
        }
        let command = entries.first { entry in
            guard case .command(let result) = entry, entry.canRun else {
                return false
            }
            return isCommandWordQuery(query, title: result.descriptor.title)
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

import Foundation

/// The queries the search field of the instruction listing remembers
/// (MAC-F20): the ones the user submitted last and the ones the user
/// pinned.
///
/// A query is kept trimmed. Two queries that differ only in case are the
/// same query.
public struct SavedQueries: Equatable, Sendable {
    public static let recentLimit = 10
    public static let recentDefaultsKey = "DamselInstructionRecentQueries"
    public static let pinnedDefaultsKey = "DamselInstructionPinnedQueries"

    /// Submitted queries, newest first.
    public private(set) var recent: [String]
    /// Pinned queries in the order they were pinned.
    public private(set) var pinned: [String]

    public init(recent: [String] = [], pinned: [String] = []) {
        self.recent = Array(Self.cleaned(recent).prefix(Self.recentLimit))
        self.pinned = Self.cleaned(pinned)
    }

    /// Reads the lists a `save(to:)` call stored. A missing or
    /// unreadable value gives an empty list.
    public init(defaults: UserDefaults) {
        self.init(
            recent: defaults.stringArray(forKey: Self.recentDefaultsKey) ?? [],
            pinned: defaults.stringArray(forKey: Self.pinnedDefaultsKey) ?? []
        )
    }

    public func save(to defaults: UserDefaults) {
        defaults.set(recent, forKey: Self.recentDefaultsKey)
        defaults.set(pinned, forKey: Self.pinnedDefaultsKey)
    }

    /// The recent queries that are not pinned, so a menu lists each
    /// query once.
    public var unpinnedRecent: [String] {
        recent.filter { !isPinned($0) }
    }

    /// Puts a submitted query first in the recent list.
    public mutating func record(_ query: String) {
        let trimmed = Self.trimmed(query)
        guard !trimmed.isEmpty else {
            return
        }
        recent.removeAll { Self.same($0, trimmed) }
        recent.insert(trimmed, at: 0)
        if recent.count > Self.recentLimit {
            recent.removeLast(recent.count - Self.recentLimit)
        }
    }

    public mutating func clearRecent() {
        recent = []
    }

    public mutating func pin(_ query: String) {
        let trimmed = Self.trimmed(query)
        guard !trimmed.isEmpty, !isPinned(trimmed) else {
            return
        }
        pinned.append(trimmed)
    }

    public mutating func unpin(_ query: String) {
        let trimmed = Self.trimmed(query)
        pinned.removeAll { Self.same($0, trimmed) }
    }

    public func isPinned(_ query: String) -> Bool {
        let trimmed = Self.trimmed(query)
        return pinned.contains { Self.same($0, trimmed) }
    }

    private static func trimmed(_ query: String) -> String {
        query.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private static func same(_ left: String, _ right: String) -> Bool {
        left.caseInsensitiveCompare(right) == .orderedSame
    }

    /// Trims each query and drops the empty ones and the repeats. The
    /// first spelling of a query stays.
    private static func cleaned(_ queries: [String]) -> [String] {
        var result: [String] = []
        for query in queries {
            let text = Self.trimmed(query)
            if text.isEmpty || result.contains(where: { Self.same($0, text) }) {
                continue
            }
            result.append(text)
        }
        return result
    }
}

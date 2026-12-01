import Foundation

/// One entry of Open Recent: a binary, or the folder of a project that
/// reopens as a project (MAC-F12).
public struct RecentItem: Equatable, Hashable, Identifiable, Sendable {
    public enum Kind: String, Sendable {
        case binary
        case project
    }

    public let kind: Kind
    /// The path without a slash at the end, as `URL.path` has it.
    public let path: String

    public init(kind: Kind, path: String) {
        self.kind = kind
        self.path = StoredSession.normalizedPath(path)
    }

    public var id: String {
        path
    }

    public var url: URL {
        URL(fileURLWithPath: path, isDirectory: kind == .project)
    }

    public var name: String {
        url.lastPathComponent
    }

    /// The title in Open Recent. A project says that it is one.
    public var menuTitle: String {
        switch kind {
        case .binary:
            return name
        case .project:
            return "\(name) (project)"
        }
    }
}

/// The binaries and projects that were opened, the newest first, one
/// entry per path. The list is kept in the defaults database as plain
/// entries of a kind and a path. An entry that cannot be read is left
/// out.
public struct RecentItems: Equatable, Sendable {
    public static let defaultsKey = "DamselRecentItems"
    /// The list keeps this many entries.
    public static let limit = 10

    public private(set) var items: [RecentItem]

    public init(_ items: [RecentItem] = []) {
        var seen: Set<String> = []
        var kept: [RecentItem] = []
        for item in items where !seen.contains(item.path) {
            seen.insert(item.path)
            kept.append(item)
        }
        self.items = Array(kept.prefix(Self.limit))
    }

    public init(defaults: UserDefaults) {
        let entries = defaults.array(forKey: Self.defaultsKey) ?? []
        let items = entries.compactMap { entry -> RecentItem? in
            guard let fields = entry as? [String: Any],
                  let kindText = fields["kind"] as? String,
                  let kind = RecentItem.Kind(rawValue: kindText),
                  let path = fields["path"] as? String,
                  path.hasPrefix("/")
            else {
                return nil
            }
            return RecentItem(kind: kind, path: path)
        }
        self.init(items)
    }

    public var isEmpty: Bool {
        items.isEmpty
    }

    /// Puts the binary or the project at `url` first.
    public mutating func record(_ kind: RecentItem.Kind, url: URL) {
        let item = RecentItem(kind: kind, path: url.path)
        items.removeAll { $0.path == item.path }
        items.insert(item, at: 0)
        if items.count > Self.limit {
            items.removeSubrange(Self.limit...)
        }
    }

    public func save(to defaults: UserDefaults) {
        let entries = items.map { ["kind": $0.kind.rawValue, "path": $0.path] }
        defaults.set(entries, forKey: Self.defaultsKey)
    }
}

import Foundation

/// A named place in the listing (MAC-F11).
public struct Bookmark: Codable, Equatable, Identifiable, Sendable {
    public let address: UInt64
    public var name: String

    public init(address: UInt64, name: String) {
        self.address = address
        self.name = name
    }

    public var id: UInt64 { address }
}

/// The bookmarks of one binary, in address order, one per address.
///
/// A name is kept trimmed. A bookmark without a name takes its address
/// as the name.
public struct BookmarkList: Equatable, Sendable {
    public private(set) var items: [Bookmark]

    /// Sorts the bookmarks and cleans their names. The first bookmark of
    /// an address stays.
    public init(_ bookmarks: [Bookmark] = []) {
        var seen: Set<UInt64> = []
        var cleaned: [Bookmark] = []
        for bookmark in bookmarks {
            if seen.contains(bookmark.address) {
                continue
            }
            seen.insert(bookmark.address)
            cleaned.append(
                Bookmark(
                    address: bookmark.address,
                    name: Self.cleanedName(bookmark.name, address: bookmark.address)
                )
            )
        }
        items = cleaned.sorted { $0.address < $1.address }
    }

    public var isEmpty: Bool {
        items.isEmpty
    }

    public var count: Int {
        items.count
    }

    public func bookmark(at address: UInt64) -> Bookmark? {
        items.first { $0.address == address }
    }

    public func contains(_ address: UInt64) -> Bool {
        bookmark(at: address) != nil
    }

    /// The name of each bookmark by its address, for the listing.
    public var namesByAddress: [UInt64: String] {
        var names: [UInt64: String] = [:]
        for bookmark in items {
            names[bookmark.address] = bookmark.name
        }
        return names
    }

    /// Adds a bookmark at the address, or removes the one that is there.
    /// Returns true when the address has a bookmark afterwards.
    @discardableResult
    public mutating func toggle(address: UInt64, defaultName: String) -> Bool {
        if let index = items.firstIndex(where: { $0.address == address }) {
            items.remove(at: index)
            return false
        }
        let bookmark = Bookmark(address: address, name: Self.cleanedName(defaultName, address: address))
        let index = items.firstIndex(where: { $0.address > address }) ?? items.count
        items.insert(bookmark, at: index)
        return true
    }

    /// Gives the bookmark at the address another name. Returns false
    /// when there is no bookmark, when the name is empty, and when the
    /// bookmark has that name already.
    @discardableResult
    public mutating func rename(address: UInt64, to name: String) -> Bool {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty,
              let index = items.firstIndex(where: { $0.address == address }),
              items[index].name != trimmed
        else {
            return false
        }
        items[index].name = trimmed
        return true
    }

    /// The first bookmark above `address`, or the first bookmark of all
    /// when there is none above or no address is given.
    public func next(after address: UInt64?) -> Bookmark? {
        guard let address else {
            return items.first
        }
        return items.first(where: { $0.address > address }) ?? items.first
    }

    /// The last bookmark below `address`, or the last bookmark of all
    /// when there is none below or no address is given.
    public func previous(before address: UInt64?) -> Bookmark? {
        guard let address else {
            return items.last
        }
        return items.last(where: { $0.address < address }) ?? items.last
    }

    /// The name a new bookmark on the row takes: the symbol of the row,
    /// else the symbol of the block that starts at the row, else the
    /// address. The symbol of a branch or call target names another
    /// address, so it is not used.
    public static func defaultName(for row: InstructionRow, blocks: [BasicBlockSummary] = []) -> String {
        for annotation in row.annotations {
            guard case let .object(fields) = annotation,
                  case let .string(kind)? = fields["type"],
                  kind == "symbol",
                  case let .string(name)? = fields["name"]
            else {
                continue
            }
            let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                return trimmed
            }
        }
        for block in blocks where block.startAddress == row.address {
            for name in block.symbolNames {
                let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
                if !trimmed.isEmpty {
                    return trimmed
                }
            }
        }
        return DamselFormat.address(row.address)
    }

    private static func cleanedName(_ name: String, address: UInt64) -> String {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? DamselFormat.address(address) : trimmed
    }
}

/// What tells one binary from another in the bookmark file: its path,
/// its size and its modification time. A binary that changed has another
/// key, so it starts without bookmarks.
public struct BookmarkFileKey: Codable, Equatable, Hashable, Sendable {
    public let path: String
    public let size: Int64
    /// Milliseconds since 1970. A whole number reads back from the file
    /// as it was written.
    public let modifiedMilliseconds: Int64

    public init(path: String, size: Int64, modifiedMilliseconds: Int64) {
        self.path = path
        self.size = size
        self.modifiedMilliseconds = modifiedMilliseconds
    }

    public init(path: String, size: Int64, modified: Date) {
        self.init(
            path: path,
            size: size,
            modifiedMilliseconds: Int64((modified.timeIntervalSince1970 * 1000).rounded())
        )
    }

    /// The key of the file at `url`, nil when the file cannot be read.
    /// The path is the one without symbolic links, so one file has one
    /// key by whichever link it was opened. It asks the file system, so
    /// the caller keeps it off the main actor.
    public static func make(for url: URL, fileManager: FileManager = .default) -> BookmarkFileKey? {
        let path = url.resolvingSymlinksInPath().path
        guard let attributes = try? fileManager.attributesOfItem(atPath: path),
              let size = attributes[.size] as? NSNumber,
              let modified = attributes[.modificationDate] as? Date
        else {
            return nil
        }
        return BookmarkFileKey(path: path, size: size.int64Value, modified: modified)
    }
}

/// Keeps the bookmarks of each binary in one JSON file (MAC-F11).
///
/// A missing file gives no bookmarks. A file that cannot be decoded is
/// moved to `bookmarks.json.bak`, so the next save does not destroy it,
/// and gives no bookmarks. A file that exists and cannot be read gives
/// no bookmarks and is left alone. A save that fails reports false and
/// changes nothing.
public struct BookmarkStore: Sendable {
    public static let fileName = "bookmarks.json"
    /// The file keeps this many binaries. A save over the limit drops
    /// the binaries that were saved first.
    public static let binaryLimit = 200

    public let directory: URL

    public init(directory: URL) {
        self.directory = directory
    }

    /// The store in the user's Application Support directory.
    public static var standard: BookmarkStore? {
        guard let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first else {
            return nil
        }
        return BookmarkStore(directory: support.appendingPathComponent("Damsel Workbench", isDirectory: true))
    }

    public var fileURL: URL {
        directory.appendingPathComponent(Self.fileName)
    }

    /// Where a file that cannot be decoded is kept.
    public var backupURL: URL {
        directory.appendingPathComponent(Self.fileName + ".bak")
    }

    public func load(for key: BookmarkFileKey) -> BookmarkList {
        guard let entry = readFile()?.binaries.first(where: { $0.key == key }) else {
            return BookmarkList()
        }
        return BookmarkList(entry.bookmarks)
    }

    /// Writes the bookmarks of the binary. Entries of the same path with
    /// another size or time belong to a binary that changed, so they go.
    /// An empty list removes the entry of the binary.
    @discardableResult
    public func save(_ list: BookmarkList, for key: BookmarkFileKey) -> Bool {
        // A file that is there but cannot be read holds the bookmarks of
        // other binaries, so it is not replaced.
        guard var file = readFile() else {
            return false
        }
        file.binaries.removeAll { $0.key.path == key.path }
        if !list.isEmpty {
            file.binaries.append(StoredBinary(key: key, bookmarks: list.items))
        }
        if file.binaries.count > Self.binaryLimit {
            file.binaries.removeFirst(file.binaries.count - Self.binaryLimit)
        }
        do {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
            let data = try encoder.encode(file)
            // The new file replaces the old one in one step.
            try data.write(to: fileURL, options: .atomic)
            return true
        } catch {
            return false
        }
    }

    /// Nil when the file exists and cannot be read, or cannot be decoded
    /// and cannot be moved to the backup.
    private func readFile() -> StoredFile? {
        guard let data = try? Data(contentsOf: fileURL) else {
            return FileManager.default.fileExists(atPath: fileURL.path) ? nil : StoredFile()
        }
        guard let file = try? JSONDecoder().decode(StoredFile.self, from: data) else {
            // The file stays for the user under another name. An older
            // backup makes room for it.
            try? FileManager.default.removeItem(at: backupURL)
            do {
                try FileManager.default.moveItem(at: fileURL, to: backupURL)
            } catch {
                // Without a backup the file is not replaced.
                return nil
            }
            return StoredFile()
        }
        return file
    }

    private struct StoredFile: Codable {
        var version = 1
        var binaries: [StoredBinary] = []
    }

    private struct StoredBinary: Codable {
        var key: BookmarkFileKey
        var bookmarks: [Bookmark]
    }
}

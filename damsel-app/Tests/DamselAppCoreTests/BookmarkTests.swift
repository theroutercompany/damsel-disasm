import Foundation
import XCTest
@testable import DamselAppCore

/// Named bookmarks on instructions (MAC-F11): the list, the stepping,
/// the file that keeps them per binary, the palette group, the commands
/// and the store.
final class BookmarkTests: XCTestCase {
    private static let b0: UInt64 = 0x1000004b0
    private static let b4: UInt64 = 0x1000004b4
    private static let b8: UInt64 = 0x1000004b8
    private static let bc: UInt64 = 0x1000004bc
    private static let c0: UInt64 = 0x1000004c0

    // MARK: - Toggle and order

    func testToggleAddsInAddressOrderAndRemoves() {
        var list = BookmarkList()
        XCTAssertTrue(list.isEmpty)

        XCTAssertTrue(list.toggle(address: Self.b8, defaultName: "_helper"), "added")
        XCTAssertTrue(list.toggle(address: Self.b0, defaultName: ""))
        XCTAssertTrue(list.toggle(address: Self.c0, defaultName: "  end  "))

        XCTAssertEqual(
            list.items,
            [
                Bookmark(address: Self.b0, name: "0x1000004b0"),
                Bookmark(address: Self.b8, name: "_helper"),
                Bookmark(address: Self.c0, name: "end"),
            ],
            "address order, an empty name becomes the address, names are trimmed"
        )
        XCTAssertEqual(list.count, 3)
        XCTAssertTrue(list.contains(Self.b8))
        XCTAssertFalse(list.contains(Self.b4))
        XCTAssertEqual(list.bookmark(at: Self.b8)?.name, "_helper")
        XCTAssertNil(list.bookmark(at: Self.b4))
        XCTAssertEqual(
            list.namesByAddress,
            [Self.b0: "0x1000004b0", Self.b8: "_helper", Self.c0: "end"]
        )

        XCTAssertFalse(list.toggle(address: Self.b8, defaultName: "other"), "removed")
        XCTAssertEqual(list.items.map(\.address), [Self.b0, Self.c0])
        XCTAssertFalse(list.contains(Self.b8))
    }

    func testStoredBookmarksAreSortedAndCleaned() {
        let list = BookmarkList([
            Bookmark(address: Self.c0, name: "z"),
            Bookmark(address: Self.b0, name: " a "),
            Bookmark(address: Self.c0, name: "second name of one address"),
            Bookmark(address: Self.b4, name: "  "),
        ])

        XCTAssertEqual(
            list.items,
            [
                Bookmark(address: Self.b0, name: "a"),
                Bookmark(address: Self.b4, name: "0x1000004b4"),
                Bookmark(address: Self.c0, name: "z"),
            ]
        )
    }

    // MARK: - Stepping

    func testNextMovesUpInAddressOrderAndWraps() {
        let list = BookmarkList([
            Bookmark(address: Self.bc, name: "second"),
            Bookmark(address: Self.b4, name: "first"),
        ])

        XCTAssertEqual(list.next(after: nil)?.address, Self.b4, "no selection starts at the first bookmark")
        XCTAssertEqual(list.next(after: Self.b0)?.address, Self.b4)
        XCTAssertEqual(list.next(after: Self.b4)?.address, Self.bc)
        XCTAssertEqual(list.next(after: Self.b8)?.address, Self.bc, "an address between two bookmarks")
        XCTAssertEqual(list.next(after: Self.bc)?.address, Self.b4, "the last bookmark wraps to the first")
        XCTAssertEqual(list.next(after: Self.c0)?.address, Self.b4)
    }

    func testPreviousMovesDownInAddressOrderAndWraps() {
        let list = BookmarkList([
            Bookmark(address: Self.b4, name: "first"),
            Bookmark(address: Self.bc, name: "second"),
        ])

        XCTAssertEqual(list.previous(before: nil)?.address, Self.bc, "no selection starts at the last bookmark")
        XCTAssertEqual(list.previous(before: Self.c0)?.address, Self.bc)
        XCTAssertEqual(list.previous(before: Self.bc)?.address, Self.b4)
        XCTAssertEqual(list.previous(before: Self.b8)?.address, Self.b4, "an address between two bookmarks")
        XCTAssertEqual(list.previous(before: Self.b4)?.address, Self.bc, "the first bookmark wraps to the last")
        XCTAssertEqual(list.previous(before: Self.b0)?.address, Self.bc)
    }

    func testSteppingWithOneOrNoBookmark() {
        let single = BookmarkList([Bookmark(address: Self.b8, name: "only")])

        XCTAssertEqual(single.next(after: Self.b8)?.address, Self.b8)
        XCTAssertEqual(single.previous(before: Self.b8)?.address, Self.b8)
        XCTAssertNil(BookmarkList().next(after: Self.b8))
        XCTAssertNil(BookmarkList().previous(before: nil))
    }

    // MARK: - Rename

    func testRename() {
        var list = BookmarkList([
            Bookmark(address: Self.b4, name: "first"),
            Bookmark(address: Self.bc, name: "second"),
        ])

        XCTAssertTrue(list.rename(address: Self.b4, to: "  loop start "))
        XCTAssertEqual(list.bookmark(at: Self.b4)?.name, "loop start", "trimmed")
        XCTAssertFalse(list.rename(address: Self.b4, to: "loop start"), "the same name changes nothing")
        XCTAssertFalse(list.rename(address: Self.b4, to: "   "), "an empty name is refused")
        XCTAssertEqual(list.bookmark(at: Self.b4)?.name, "loop start")
        XCTAssertFalse(list.rename(address: Self.b8, to: "no bookmark here"))
        XCTAssertEqual(list.items.map(\.name), ["loop start", "second"])
        XCTAssertEqual(list.items.map(\.address), [Self.b4, Self.bc], "a rename keeps the order")
    }

    // MARK: - Default name

    func testDefaultNameIsTheSymbolOfTheAddressElseTheAddress() throws {
        let rows = try bookmarkSampleRows()
        let blocks = try bookmarkSampleBlocks()

        XCTAssertEqual(BookmarkList.defaultName(for: rows[0]), "0x1000004b0", "no symbol is known")
        XCTAssertEqual(
            BookmarkList.defaultName(for: rows[0], blocks: blocks),
            "_main",
            "the block that starts at the address names it"
        )
        XCTAssertEqual(
            BookmarkList.defaultName(for: rows[1]),
            "_helper",
            "the symbol of the row, not the symbol of its target"
        )
        XCTAssertEqual(
            BookmarkList.defaultName(for: rows[2], blocks: blocks),
            "0x1000004b8",
            "the symbol of a target does not name the row, and no block starts here"
        )
        XCTAssertEqual(
            BookmarkList.defaultName(for: rows[4], blocks: blocks),
            "_tail",
            "the symbol of the row wins over the block"
        )
    }

    // MARK: - Key of a binary

    func testKeyIsThePathSizeAndModificationTime() throws {
        let directory = try makeTemporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let binary = directory.appendingPathComponent("sample.bin")
        try Data([1, 2, 3, 4]).write(to: binary)
        try setModificationTime(1_700_000_000, of: binary)

        let key = try XCTUnwrap(BookmarkFileKey.make(for: binary))
        XCTAssertEqual(key.path, binary.resolvingSymlinksInPath().path)
        XCTAssertEqual(key.size, 4)
        XCTAssertEqual(key.modifiedMilliseconds, 1_700_000_000_000)
        XCTAssertEqual(BookmarkFileKey.make(for: binary), key, "an unchanged binary keeps its key")

        try setModificationTime(1_700_000_060, of: binary)
        let touched = try XCTUnwrap(BookmarkFileKey.make(for: binary))
        XCTAssertNotEqual(touched, key, "a new modification time is a new key")
        XCTAssertEqual(touched.modifiedMilliseconds, 1_700_000_060_000)

        try Data([1, 2, 3, 4, 5]).write(to: binary)
        try setModificationTime(1_700_000_000, of: binary)
        let grown = try XCTUnwrap(BookmarkFileKey.make(for: binary))
        XCTAssertNotEqual(grown, key, "a new size is a new key")
        XCTAssertEqual(grown.size, 5)

        XCTAssertNil(BookmarkFileKey.make(for: directory.appendingPathComponent("missing.bin")))
    }

    func testKeyFromADate() {
        let key = BookmarkFileKey(path: "/tmp/a.out", size: 7, modified: Date(timeIntervalSince1970: 12.3456))

        XCTAssertEqual(key, BookmarkFileKey(path: "/tmp/a.out", size: 7, modifiedMilliseconds: 12_346))
    }

    // MARK: - The file

    func testBookmarksComeBackForTheSameBinaryOnly() throws {
        let directory = try makeTemporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        // The store creates its directory with the first save.
        let store = BookmarkStore(directory: directory.appendingPathComponent("support/Damsel"))
        let key = BookmarkFileKey(path: "/tmp/a.out", size: 100, modifiedMilliseconds: 1_700_000_000_000)
        let list = BookmarkList([
            Bookmark(address: Self.b4, name: "loop start"),
            Bookmark(address: Self.bc, name: "_helper"),
        ])

        XCTAssertEqual(store.load(for: key), BookmarkList(), "no file yet")
        XCTAssertTrue(store.save(list, for: key))
        XCTAssertEqual(store.fileURL.lastPathComponent, BookmarkStore.fileName)
        XCTAssertTrue(FileManager.default.fileExists(atPath: store.fileURL.path))

        let relaunched = BookmarkStore(directory: directory.appendingPathComponent("support/Damsel"))
        XCTAssertEqual(relaunched.load(for: key), list)

        let grown = BookmarkFileKey(path: "/tmp/a.out", size: 101, modifiedMilliseconds: 1_700_000_000_000)
        let touched = BookmarkFileKey(path: "/tmp/a.out", size: 100, modifiedMilliseconds: 1_700_000_000_001)
        let moved = BookmarkFileKey(path: "/tmp/b.out", size: 100, modifiedMilliseconds: 1_700_000_000_000)
        XCTAssertTrue(relaunched.load(for: grown).isEmpty, "a changed binary starts with none")
        XCTAssertTrue(relaunched.load(for: touched).isEmpty)
        XCTAssertTrue(relaunched.load(for: moved).isEmpty)
    }

    func testEachBinaryKeepsItsOwnBookmarks() throws {
        let directory = try makeTemporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let store = BookmarkStore(directory: directory)
        let first = BookmarkFileKey(path: "/tmp/a.out", size: 100, modifiedMilliseconds: 1)
        let second = BookmarkFileKey(path: "/tmp/b.out", size: 200, modifiedMilliseconds: 2)
        let firstList = BookmarkList([Bookmark(address: Self.b4, name: "in a")])
        let secondList = BookmarkList([Bookmark(address: Self.bc, name: "in b")])

        XCTAssertTrue(store.save(firstList, for: first))
        XCTAssertTrue(store.save(secondList, for: second))
        XCTAssertEqual(store.load(for: first), firstList)
        XCTAssertEqual(store.load(for: second), secondList)

        // A save for a changed binary replaces what the old one had.
        let changedFirst = BookmarkFileKey(path: "/tmp/a.out", size: 101, modifiedMilliseconds: 3)
        let changedList = BookmarkList([Bookmark(address: Self.c0, name: "in the new a")])
        XCTAssertTrue(store.save(changedList, for: changedFirst))
        XCTAssertTrue(store.load(for: first).isEmpty)
        XCTAssertEqual(store.load(for: changedFirst), changedList)
        XCTAssertEqual(store.load(for: second), secondList)

        // An empty list removes the entry of the binary.
        XCTAssertTrue(store.save(BookmarkList(), for: second))
        XCTAssertTrue(store.load(for: second).isEmpty)
        XCTAssertEqual(store.load(for: changedFirst), changedList)
    }

    func testUnreadableFileGivesNoBookmarksAndIsReplaced() throws {
        let directory = try makeTemporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let store = BookmarkStore(directory: directory)
        let key = BookmarkFileKey(path: "/tmp/a.out", size: 100, modifiedMilliseconds: 1)
        try Data("not json".utf8).write(to: store.fileURL)

        XCTAssertTrue(store.load(for: key).isEmpty)

        let list = BookmarkList([Bookmark(address: Self.b4, name: "kept")])
        XCTAssertTrue(store.save(list, for: key))
        XCTAssertEqual(store.load(for: key), list)
    }

    /// A file that cannot be decoded is kept under another name before a
    /// save can overwrite it.
    func testUndecodableFileIsMovedToABackup() throws {
        let directory = try makeTemporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let store = BookmarkStore(directory: directory)
        let key = BookmarkFileKey(path: "/tmp/a.out", size: 100, modifiedMilliseconds: 1)
        XCTAssertEqual(store.backupURL.lastPathComponent, "bookmarks.json.bak")

        try Data("first damaged file".utf8).write(to: store.fileURL)
        XCTAssertTrue(store.load(for: key).isEmpty)
        XCTAssertFalse(FileManager.default.fileExists(atPath: store.fileURL.path), "the damaged file was moved")
        XCTAssertEqual(try Data(contentsOf: store.backupURL), Data("first damaged file".utf8))

        // A save finds the damaged file first and moves it too. The
        // older backup makes room.
        try Data("second damaged file".utf8).write(to: store.fileURL)
        let list = BookmarkList([Bookmark(address: Self.b4, name: "kept")])
        XCTAssertTrue(store.save(list, for: key))
        XCTAssertEqual(try Data(contentsOf: store.backupURL), Data("second damaged file".utf8))
        XCTAssertEqual(store.load(for: key), list)

        // A file that can be decoded leaves the backup alone.
        XCTAssertTrue(store.save(BookmarkList(), for: key))
        XCTAssertTrue(store.load(for: key).isEmpty)
        XCTAssertEqual(try Data(contentsOf: store.backupURL), Data("second damaged file".utf8))
    }

    /// A directory that cannot be made must not stop the app.
    /// A file that is there but cannot be read may hold the bookmarks of
    /// other binaries, so a save leaves it alone.
    func testFileThatCannotBeReadIsNotReplaced() throws {
        let directory = try makeTemporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let store = BookmarkStore(directory: directory)
        let key = BookmarkFileKey(path: "/tmp/a.out", size: 100, modifiedMilliseconds: 1)
        // A directory under the file's name exists and has no data to read.
        try FileManager.default.createDirectory(at: store.fileURL, withIntermediateDirectories: true)

        XCTAssertTrue(store.load(for: key).isEmpty)
        XCTAssertFalse(store.save(BookmarkList([Bookmark(address: Self.b4, name: "kept out")]), for: key))
        var isDirectory: ObjCBool = false
        XCTAssertTrue(FileManager.default.fileExists(atPath: store.fileURL.path, isDirectory: &isDirectory))
        XCTAssertTrue(isDirectory.boolValue, "the unreadable item is still there")
        XCTAssertFalse(FileManager.default.fileExists(atPath: store.backupURL.path))
    }

    /// A damaged file that cannot be moved to the backup is not replaced.
    func testDamagedFileWithoutABackupIsNotReplaced() throws {
        let directory = try makeTemporaryDirectory()
        let store = BookmarkStore(directory: directory)
        let key = BookmarkFileKey(path: "/tmp/a.out", size: 100, modifiedMilliseconds: 1)
        // A backup that cannot be removed: a directory that is not
        // writable and holds a file.
        try FileManager.default.createDirectory(at: store.backupURL, withIntermediateDirectories: true)
        try Data([0]).write(to: store.backupURL.appendingPathComponent("held"))
        try FileManager.default.setAttributes([.posixPermissions: 0o555], ofItemAtPath: store.backupURL.path)
        defer {
            try? FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: store.backupURL.path)
            try? FileManager.default.removeItem(at: directory)
        }
        try Data("damaged file".utf8).write(to: store.fileURL)

        XCTAssertTrue(store.load(for: key).isEmpty)
        XCTAssertFalse(store.save(BookmarkList([Bookmark(address: Self.b4, name: "kept out")]), for: key))
        XCTAssertEqual(try Data(contentsOf: store.fileURL), Data("damaged file".utf8))
    }

    func testFailedSaveReportsFalse() throws {
        let directory = try makeTemporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let blocker = directory.appendingPathComponent("blocker")
        try Data([0]).write(to: blocker)
        let store = BookmarkStore(directory: blocker.appendingPathComponent("inside-a-file"))
        let key = BookmarkFileKey(path: "/tmp/a.out", size: 100, modifiedMilliseconds: 1)

        XCTAssertFalse(store.save(BookmarkList([Bookmark(address: Self.b4, name: "lost")]), for: key))
        XCTAssertTrue(store.load(for: key).isEmpty)
    }

    func testOldestBinariesAreDroppedAtTheLimit() throws {
        let directory = try makeTemporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let store = BookmarkStore(directory: directory)
        let list = BookmarkList([Bookmark(address: Self.b4, name: "mark")])
        let keys = (0...BookmarkStore.binaryLimit).map { number in
            BookmarkFileKey(path: "/tmp/binary-\(number)", size: 1, modifiedMilliseconds: 1)
        }

        for key in keys {
            XCTAssertTrue(store.save(list, for: key))
        }

        XCTAssertTrue(store.load(for: keys[0]).isEmpty, "the binary saved first made room")
        XCTAssertEqual(store.load(for: keys[1]), list)
        XCTAssertEqual(store.load(for: keys[BookmarkStore.binaryLimit]), list)
    }

    // MARK: - Commands

    func testBookmarkCommandsAreInTheNavigateMenu() {
        let toggle = DamselCommandRegistry.descriptor(for: .toggleBookmark)
        XCTAssertEqual(toggle.title, "Toggle Bookmark")
        XCTAssertEqual(toggle.menuPath, ["Navigate"])
        XCTAssertEqual(toggle.shortcut, DamselCommandShortcut("d"))
        XCTAssertEqual(toggle.shortcut?.displayText, "Cmd-D")

        let rename = DamselCommandRegistry.descriptor(for: .renameBookmark)
        XCTAssertEqual(rename.title, "Rename Bookmark...")
        XCTAssertEqual(rename.menuPath, ["Navigate"])
        XCTAssertNil(rename.shortcut)

        let next = DamselCommandRegistry.descriptor(for: .nextBookmark)
        XCTAssertEqual(next.title, "Next Bookmark")
        XCTAssertEqual(next.menuPath, ["Navigate"])
        XCTAssertEqual(next.shortcut, DamselCommandShortcut("g", modifiers: [.command, .option]))
        XCTAssertEqual(next.shortcut?.displayText, "Opt-Cmd-G")

        let previous = DamselCommandRegistry.descriptor(for: .previousBookmark)
        XCTAssertEqual(previous.title, "Previous Bookmark")
        XCTAssertEqual(previous.menuPath, ["Navigate"])
        XCTAssertEqual(previous.shortcut, DamselCommandShortcut("g", modifiers: [.command, .option, .shift]))
        XCTAssertEqual(previous.shortcut?.displayText, "Opt-Shift-Cmd-G")
    }

    // MARK: - Palette

    func testBookmarkPrefixListsOnlyBookmarks() {
        let bookmarks = paletteBookmarks()

        XCTAssertEqual(
            paletteEntries(matching: ":bm", bookmarks: bookmarks).map(\.id),
            ["bookmark:0x1000004b4", "bookmark:0x1000004bc", "bookmark:0x1000004c0"],
            "every bookmark in address order, and no command"
        )
        XCTAssertEqual(paletteEntries(matching: ":bm help", bookmarks: bookmarks).map(\.id), ["bookmark:0x1000004bc"])
        XCTAssertEqual(paletteEntries(matching: " :BM  Loop ", bookmarks: bookmarks).map(\.id), ["bookmark:0x1000004b4"])
        XCTAssertEqual(
            paletteEntries(matching: ":bm 4c0", bookmarks: bookmarks).map(\.id),
            ["bookmark:0x1000004c0"],
            "the address matches too"
        )
        XCTAssertEqual(paletteEntries(matching: ":bm missing", bookmarks: bookmarks).map(\.id), [])
        XCTAssertEqual(paletteEntries(matching: ":bm", bookmarks: []).map(\.id), [])
    }

    func testBookmarksMatchOnNameAndAddressInOtherQueries() {
        let bookmarks = paletteBookmarks()

        let empty = paletteEntries(matching: "", bookmarks: bookmarks)
        XCTAssertFalse(empty.isEmpty)
        XCTAssertTrue(empty.allSatisfy { $0.commandID != nil }, "an empty query lists the commands only")

        let byName = paletteEntries(matching: "loop start", bookmarks: bookmarks)
        XCTAssertEqual(byName.map(\.id), ["bookmark:0x1000004b4"])
        XCTAssertEqual(DamselCommandPalette.defaultEntry(matching: "loop start", in: byName)?.id, "bookmark:0x1000004b4")
        XCTAssertTrue(byName[0].canRun)

        let bySymbol = paletteEntries(matching: "_helper", bookmarks: bookmarks)
        XCTAssertEqual(bySymbol.map(\.id), ["bookmark:0x1000004bc"])

        // A typed address stays the first row and the default.
        let byAddress = paletteEntries(matching: "0x1000004b4", bookmarks: bookmarks)
        XCTAssertEqual(byAddress.map(\.id), ["address:0x1000004b4", "bookmark:0x1000004b4"])
        XCTAssertEqual(DamselCommandPalette.defaultEntry(matching: "0x1000004b4", in: byAddress)?.id, "address:0x1000004b4")
    }

    /// Bookmarks come before the recent routes. A match on the name comes
    /// before a match on the address.
    func testBookmarkGroupOrder() {
        let route = WorkbenchRoute(address: Self.b0)
        let entries = paletteEntries(matching: "1000004", routes: [route], bookmarks: paletteBookmarks())

        XCTAssertEqual(
            entries.map(\.id),
            [
                "bookmark:0x1000004c0",
                "bookmark:0x1000004b4",
                "bookmark:0x1000004bc",
                "recent:\(route.rawValue)",
            ],
            "bookmarks stand before recent routes, a name match before an address match"
        )
    }

    /// Only the word itself, or its start from four characters, lists
    /// every bookmark. Other text must be in the name or the address.
    func testOnlyTheBookmarkWordListsEveryBookmark() {
        let bookmarks = paletteBookmarks()
        let all = ["bookmark:0x1000004b4", "bookmark:0x1000004bc", "bookmark:0x1000004c0"]
        func bookmarkIDs(_ query: String) -> [String] {
            paletteEntries(matching: query, bookmarks: bookmarks).map(\.id).filter { $0.hasPrefix("bookmark:") }
        }

        XCTAssertEqual(bookmarkIDs("book"), all, "four characters of the word")
        XCTAssertEqual(bookmarkIDs("  Bookmarks "), all)
        XCTAssertEqual(bookmarkIDs("bookmark"), all)
        XCTAssertEqual(bookmarkIDs("boo"), [], "too short to be the word")
        // A bookmark whose name has the word comes before the others.
        let named = bookmarks + [Bookmark(address: 0x1_0000_0600, name: "bookkeeping")]
        XCTAssertEqual(
            paletteEntries(matching: "book", bookmarks: named).map(\.id).filter { $0.hasPrefix("bookmark:") },
            ["bookmark:0x100000600"] + all
        )
        XCTAssertEqual(bookmarkIDs("mark"), [], "not the start of the word")
        XCTAssertEqual(bookmarkIDs("ok"), [])
        XCTAssertEqual(bookmarkIDs("bookmark loop"), [], "more than the word matches on name and address")
        XCTAssertEqual(bookmarkIDs("bookmarksx"), [])

        XCTAssertTrue(DamselCommandPalette.isBookmarkListingWord("book"))
        XCTAssertTrue(DamselCommandPalette.isBookmarkListingWord("BOOKMARKS"))
        XCTAssertFalse(DamselCommandPalette.isBookmarkListingWord("boo"))
        XCTAssertFalse(DamselCommandPalette.isBookmarkListingWord(""))
        XCTAssertFalse(DamselCommandPalette.isBookmarkListingWord("bookmark start"))

        // The commands of the word are still found by its short start.
        XCTAssertEqual(
            paletteEntries(matching: "boo", bookmarks: bookmarks).compactMap(\.commandID),
            [.nextBookmark, .previousBookmark, .renameBookmark, .toggleBookmark]
        )
    }

    func testBookmarkWordListsBookmarksAndTheirCommands() {
        let entries = paletteEntries(matching: "bookmark", bookmarks: paletteBookmarks())

        XCTAssertEqual(
            entries.prefix(3).map(\.id),
            ["bookmark:0x1000004b4", "bookmark:0x1000004bc", "bookmark:0x1000004c0"]
        )
        XCTAssertEqual(
            entries.dropFirst(3).compactMap(\.commandID),
            [.nextBookmark, .previousBookmark, .renameBookmark, .toggleBookmark]
        )
        XCTAssertEqual(
            DamselCommandPalette.defaultEntry(matching: "bookmark", in: entries)?.commandID,
            .nextBookmark,
            "a command word runs a command"
        )
    }

    func testBookmarkRowsAreBoundedOutsideThePrefix() {
        let bookmarks = (0..<10).map { Bookmark(address: Self.b0 + UInt64($0) * 4, name: "mark \($0)") }

        XCTAssertEqual(paletteEntries(matching: ":bm", bookmarks: bookmarks).count, 10)
        let mixed = paletteEntries(matching: "mark", bookmarks: bookmarks)
        XCTAssertEqual(mixed.filter { $0.id.hasPrefix("bookmark:") }.count, 8)
        XCTAssertEqual(mixed.first?.id, "bookmark:0x1000004b0")
    }

    func testBookmarkRowText() {
        let result = DamselBookmarkPaletteResult(bookmark: Bookmark(address: Self.b4, name: "loop start"))

        XCTAssertEqual(result.title, "loop start")
        XCTAssertEqual(result.subtitle, "Bookmark · 0x1000004b4")
        XCTAssertEqual(result.id, Self.b4)
    }

    // MARK: - The store

    @MainActor
    func testStoreTogglesAndRenamesTheBookmarkOfTheSelection() async throws {
        let store = WorkbenchStore(client: BookmarkClient(), loadedImage: bookmarkSampleImage())

        XCTAssertEqual(store.commandAvailability(for: .toggleBookmark), .disabled("Select an instruction first."))
        XCTAssertEqual(store.commandAvailability(for: .renameBookmark), .disabled("Select an instruction first."))
        XCTAssertEqual(store.commandAvailability(for: .nextBookmark), .disabled("Add a bookmark first."))
        XCTAssertEqual(store.commandAvailability(for: .previousBookmark), .disabled("Add a bookmark first."))
        XCTAssertFalse(store.toggleBookmarkOnSelection(), "no instruction is selected")
        XCTAssertNil(store.selectedBookmark)

        try await store.runDisassembly()
        XCTAssertEqual(store.selectedInstructionAddress, Self.b0)
        XCTAssertEqual(store.commandAvailability(for: .toggleBookmark), .enabled)
        XCTAssertEqual(
            store.commandAvailability(for: .renameBookmark),
            .disabled("Bookmark the selected instruction first.")
        )

        XCTAssertTrue(store.toggleBookmarkOnSelection())
        XCTAssertEqual(store.bookmarks.items, [Bookmark(address: Self.b0, name: "0x1000004b0")])
        XCTAssertEqual(store.selectedBookmark, Bookmark(address: Self.b0, name: "0x1000004b0"))
        XCTAssertEqual(store.commandAvailability(for: .renameBookmark), .enabled)
        XCTAssertEqual(store.commandAvailability(for: .nextBookmark), .enabled)

        // Row 1 has a symbol, which names its bookmark.
        let rows = store.visibleInstructions
        XCTAssertTrue(store.toggleBookmark(on: rows[1]))
        XCTAssertEqual(
            store.bookmarks.items,
            [Bookmark(address: Self.b0, name: "0x1000004b0"), Bookmark(address: Self.b4, name: "_helper")]
        )
        XCTAssertEqual(store.selectedInstructionAddress, Self.b0, "a bookmark does not move the selection")

        XCTAssertTrue(store.renameBookmark(at: Self.b4, to: " entry check "))
        XCTAssertEqual(store.bookmarks.bookmark(at: Self.b4)?.name, "entry check")
        XCTAssertFalse(store.renameBookmark(at: Self.b8, to: "no bookmark here"))

        XCTAssertFalse(store.toggleBookmarkOnSelection(), "the second toggle removes the bookmark")
        XCTAssertEqual(store.bookmarks.items, [Bookmark(address: Self.b4, name: "entry check")])
        XCTAssertNil(store.selectedBookmark)
        XCTAssertEqual(
            store.commandAvailability(for: .renameBookmark),
            .disabled("Bookmark the selected instruction first.")
        )
    }

    @MainActor
    func testStoreStepsThroughBookmarksInTheListing() async throws {
        let store = WorkbenchStore(client: BookmarkClient(), loadedImage: bookmarkSampleImage())
        try await store.runDisassembly()
        let rows = store.visibleInstructions
        XCTAssertTrue(store.toggleBookmark(on: rows[3]))
        XCTAssertTrue(store.toggleBookmark(on: rows[1]))
        XCTAssertEqual(store.bookmarks.items.map(\.address), [Self.b4, Self.bc])
        XCTAssertEqual(store.selectedInstructionAddress, Self.b0)

        let reveals = store.selectionRevealRequest
        let stepped = await store.selectBookmark(.next)
        XCTAssertTrue(stepped)
        XCTAssertEqual(store.selectedInstructionAddress, Self.b4)
        XCTAssertEqual(store.selectionRevealRequest, reveals + 1, "the table must show the row")
        XCTAssertEqual(store.backAddressRoutes, [], "a step inside the listing is not a Back entry")
        XCTAssertEqual(store.disassembly?.target, "__TEXT:__text", "a row of the listing needs no decode")

        await store.selectBookmark(.next)
        XCTAssertEqual(store.selectedInstructionAddress, Self.bc)
        await store.selectBookmark(.next)
        XCTAssertEqual(store.selectedInstructionAddress, Self.b4, "the last bookmark wraps to the first")
        await store.selectBookmark(.previous)
        XCTAssertEqual(store.selectedInstructionAddress, Self.bc, "the first bookmark wraps to the last")
        await store.selectBookmark(.previous)
        XCTAssertEqual(store.selectedInstructionAddress, Self.b4)
        XCTAssertEqual(store.backAddressRoutes, [], "no step left the listing")
    }

    /// The step shows a bookmark that the filter hides.
    @MainActor
    func testStepClearsAFilterThatHidesTheBookmark() async throws {
        let store = WorkbenchStore(client: BookmarkClient(), loadedImage: bookmarkSampleImage())
        try await store.runDisassembly()
        XCTAssertTrue(store.toggleBookmark(on: store.visibleInstructions[1]))

        store.instructionFilterText = "ret"
        XCTAssertEqual(store.visibleInstructions.map(\.address), [Self.c0])
        XCTAssertEqual(store.selectedInstructionAddress, Self.c0)

        let stepped = await store.selectBookmark(.next)
        XCTAssertTrue(stepped)
        XCTAssertEqual(store.instructionFilterText, "")
        XCTAssertEqual(store.selectedInstructionAddress, Self.b4)
        XCTAssertEqual(store.backAddressRoutes, [])
    }

    /// A filter that stays through the decode must not hide the bookmark.
    @MainActor
    func testStepOutsideTheListingClearsAFilterThatHidesTheBookmark() async throws {
        let store = WorkbenchStore(client: BookmarkClient(), loadedImage: bookmarkSampleImage())
        try await store.runDisassembly()
        XCTAssertTrue(store.toggleBookmark(on: store.visibleInstructions[1]))
        await store.jump(to: 0x100000600)
        store.instructionFilterText = "ret"
        XCTAssertEqual(store.visibleInstructions.map(\.address), [])

        let stepped = await store.selectBookmark(.previous)
        XCTAssertTrue(stepped)
        XCTAssertEqual(store.disassembly?.instructions.map(\.address), [Self.b4])
        XCTAssertEqual(store.instructionFilterText, "")
        XCTAssertEqual(store.selectedInstructionAddress, Self.b4)

        // The palette opens a bookmark with a jump, which does the same.
        store.instructionFilterText = "ret"
        await store.jump(to: 0x100000600)
        XCTAssertEqual(store.disassembly?.instructions.map(\.address), [0x100000600])
        XCTAssertEqual(store.instructionFilterText, "")
        XCTAssertEqual(store.selectedInstructionAddress, 0x100000600)
    }

    /// A bookmark outside the listing is decoded, as any other jump.
    @MainActor
    func testStepDecodesABookmarkOutsideTheListing() async throws {
        let store = WorkbenchStore(client: BookmarkClient(), loadedImage: bookmarkSampleImage())
        try await store.runDisassembly()
        XCTAssertTrue(store.toggleBookmark(on: store.visibleInstructions[1]))

        await store.jump(to: 0x100000600)
        XCTAssertEqual(store.disassembly?.instructions.map(\.address), [0x100000600])
        XCTAssertEqual(store.selectedInstructionAddress, 0x100000600)
        XCTAssertEqual(store.bookmarks.items.map(\.address), [Self.b4], "another listing keeps the bookmarks")

        let stepped = await store.selectBookmark(.previous)
        XCTAssertTrue(stepped)
        XCTAssertEqual(store.disassembly?.instructions.map(\.address), [Self.b4])
        XCTAssertEqual(store.selectedInstructionAddress, Self.b4)
        XCTAssertEqual(store.addressText, "0x1000004b4")
        XCTAssertEqual(store.backAddressRoutes.first, 0x100000600, "a step that leaves the listing is a Back entry")
    }

    @MainActor
    func testStepWithoutBookmarksDoesNothing() async throws {
        let store = WorkbenchStore(client: BookmarkClient(), loadedImage: bookmarkSampleImage())
        try await store.runDisassembly()

        let stepped = await store.selectBookmark(.next)
        XCTAssertFalse(stepped)
        XCTAssertEqual(store.selectedInstructionAddress, Self.b0)
        XCTAssertEqual(store.backAddressRoutes, [])
    }

    /// The same unchanged binary gets its bookmarks back in a new store.
    /// Another binary and a changed binary start with none.
    @MainActor
    func testStoreKeepsBookmarksPerBinary() async throws {
        let directory = try makeTemporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let binary = directory.appendingPathComponent("sample.bin")
        let other = directory.appendingPathComponent("other.bin")
        try Data([1, 2, 3, 4]).write(to: binary)
        try Data([5, 6, 7, 8]).write(to: other)
        let bookmarkStore = BookmarkStore(directory: directory.appendingPathComponent("support"))

        let first = WorkbenchStore(client: BookmarkClient(), bookmarkStore: bookmarkStore)
        await first.loadFile(binary)
        XCTAssertNil(first.bannerMessage)
        XCTAssertEqual(first.selectedInstructionAddress, Self.b0)
        XCTAssertTrue(first.bookmarks.isEmpty)
        XCTAssertTrue(first.toggleBookmarkOnSelection())
        XCTAssertTrue(first.renameBookmark(at: Self.b0, to: "entry"))

        await first.loadFile(other)
        XCTAssertTrue(first.bookmarks.isEmpty, "another binary has its own bookmarks")
        XCTAssertTrue(first.toggleBookmark(on: first.visibleInstructions[3]))

        await first.loadFile(binary)
        XCTAssertEqual(first.bookmarks.items, [Bookmark(address: Self.b0, name: "entry")])

        let relaunched = WorkbenchStore(client: BookmarkClient(), bookmarkStore: bookmarkStore)
        XCTAssertTrue(relaunched.bookmarks.isEmpty, "no binary is loaded yet")
        await relaunched.loadFile(binary)
        XCTAssertEqual(relaunched.bookmarks.items, [Bookmark(address: Self.b0, name: "entry")])
        await relaunched.loadFile(other)
        XCTAssertEqual(relaunched.bookmarks.items, [Bookmark(address: Self.bc, name: "0x1000004bc")])

        // Removing the last bookmark is kept too.
        XCTAssertFalse(relaunched.toggleBookmark(on: relaunched.visibleInstructions[3]))
        let afterRemoval = WorkbenchStore(client: BookmarkClient(), bookmarkStore: bookmarkStore)
        await afterRemoval.loadFile(other)
        XCTAssertTrue(afterRemoval.bookmarks.isEmpty)

        try Data([1, 2, 3, 4, 5]).write(to: binary)
        let afterChange = WorkbenchStore(client: BookmarkClient(), bookmarkStore: bookmarkStore)
        await afterChange.loadFile(binary)
        XCTAssertTrue(afterChange.bookmarks.isEmpty, "a changed binary starts with none")
    }

    /// A store without a bookmark file keeps its bookmarks in memory.
    @MainActor
    func testStoreWithoutABookmarkFileStillBookmarks() async throws {
        let directory = try makeTemporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let binary = directory.appendingPathComponent("sample.bin")
        try Data([1, 2, 3, 4]).write(to: binary)

        let store = WorkbenchStore(client: BookmarkClient())
        await store.loadFile(binary)
        XCTAssertTrue(store.toggleBookmarkOnSelection())
        XCTAssertEqual(store.bookmarks.items.map(\.address), [Self.b0])

        await store.loadFile(binary)
        XCTAssertTrue(store.bookmarks.isEmpty, "nothing was kept")
    }

    // MARK: - Fixtures

    private func makeTemporaryDirectory() throws -> URL {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("damsel-bookmark-tests-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        return directory
    }

    private func setModificationTime(_ seconds: TimeInterval, of url: URL) throws {
        try FileManager.default.setAttributes(
            [.modificationDate: Date(timeIntervalSince1970: seconds)],
            ofItemAtPath: url.path
        )
    }

    private func paletteBookmarks() -> [Bookmark] {
        [
            Bookmark(address: Self.b4, name: "loop start"),
            Bookmark(address: Self.bc, name: "_helper"),
            Bookmark(address: Self.c0, name: "0x1000004c0"),
        ]
    }

    private func paletteEntries(
        matching query: String,
        routes: [WorkbenchRoute] = [],
        bookmarks: [Bookmark]
    ) -> [DamselPaletteEntry] {
        DamselCommandPalette.entries(
            matching: query,
            recentRoutes: routes,
            sections: [],
            instructions: [],
            analysis: nil,
            bookmarks: bookmarks,
            availability: { _ in .enabled }
        )
    }

    private func bookmarkSampleRows() throws -> [InstructionRow] {
        try JSONDecoder().decode([InstructionRow].self, from: Data(bookmarkSampleInstructionsJSON.utf8))
    }

    /// One block, which starts at the first row and has the name `_main`.
    private func bookmarkSampleBlocks() throws -> [BasicBlockSummary] {
        let json = """
        [
          {
            "id": 0, "start_address": 4294968496, "end_address": 4294968516,
            "symbol_names": ["_main"], "function_start": true, "instruction_count": 5,
            "terminator_mnemonic": "ret", "terminator_kind": "return",
            "entry": true, "exit": true, "primary_entry_reachable": true, "loop_header": false,
            "predecessors": [], "successors": []
          }
        ]
        """
        return try JSONDecoder().decode([BasicBlockSummary].self, from: Data(json.utf8))
    }
}

/// Five rows from 0x1000004b0, four bytes each. Row 1 has the symbol
/// `_helper`. Row 2 has only the symbol of its target. Row 4 has the
/// symbol `_tail` after the symbol of a target.
private let bookmarkSampleInstructionsJSON = """
[
  {
    "address": 4294968496, "opcode": 3573751839, "mnemonic": "nop",
    "rendered": "nop", "references": []
  },
  {
    "address": 4294968500, "opcode": 2852127712, "mnemonic": "mov",
    "rendered": "mov x0, x1", "references": [],
    "annotations": [{"type": "symbol", "name": "_helper"}]
  },
  {
    "address": 4294968504, "opcode": 2483028030, "mnemonic": "bl",
    "rendered": "bl 0x100000600",
    "references": [{"type": "call", "target": 4294968832}],
    "annotations": [{"type": "target_symbol", "address": 4294968832, "name": "_printf"}]
  },
  {
    "address": 4294968508, "opcode": 2852324322, "mnemonic": "mov",
    "rendered": "mov x2, x3", "references": []
  },
  {
    "address": 4294968512, "opcode": 3596551104, "mnemonic": "ret",
    "rendered": "ret", "references": [],
    "annotations": [
      {"type": "target_symbol", "address": 4294968832, "name": "_printf"},
      {"type": "symbol", "name": "_tail"}
    ]
  }
]
"""

private func bookmarkSampleImage() -> ImageUploadResponse {
    ImageUploadResponse(
        imageId: "fixture",
        fileName: "bookmark-sample",
        architecture: "arm64",
        entryPoint: 0x1000004b0,
        sections: [
            SectionSummary(
                name: "__TEXT:__text",
                shortName: "__text",
                segmentName: "__TEXT",
                address: 0x1000004b0,
                size: 256,
                executable: true
            ),
        ],
        defaultSection: "__TEXT:__text"
    )
}

/// Answers a section decode with the five sample rows and an address
/// decode with one row at that address. The payload goes through the
/// real `JSONDecoder`.
private actor BookmarkClient: WorkbenchAPIClient {
    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        bookmarkSampleImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        var instructions = bookmarkSampleInstructionsJSON
        if payload.target.kind == .address, let address = AddressValue(text: payload.target.value) {
            instructions = """
            [
              {
                "address": \(address.rawValue), "opcode": 3573751839, "mnemonic": "nop",
                "rendered": "nop", "references": []
              }
            ]
            """
        }
        let json = """
        {
          "target": "\(payload.target.value)",
          "start_address": 4294968496,
          "end_address": 4294968516,
          "instruction_count": 5,
          "stop_reason": "limit",
          "instructions": \(instructions)
        }
        """
        return try JSONDecoder().decode(DisassemblyResponse.self, from: Data(json.utf8))
    }
}

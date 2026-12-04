import Combine
import Foundation
import XCTest
@testable import DamselAppCore

/// The keymap editor of the Settings window (MAC-F22): the defaults come
/// from the registry, the conflict detector, recording a key, what is
/// stored and what a damaged store gives, reset, and the shortcuts the
/// menus, the palette and the tooltips read.
final class KeymapTests: XCTestCase {
    private var defaults: UserDefaults!
    private var suiteName = ""

    override func setUp() {
        super.setUp()
        suiteName = "damsel.tests.keymap.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)
    }

    override func tearDown() {
        defaults?.removePersistentDomain(forName: suiteName)
        defaults = nil
        super.tearDown()
    }

    private let cmdJ = DamselCommandShortcut("j")
    private let cmdK = DamselCommandShortcut("k")
    private let cmdD = DamselCommandShortcut("d")
    private let cmdG = DamselCommandShortcut("g")

    // MARK: - Defaults

    /// Without a choice of the user every command has the shortcut of the
    /// registry, and the descriptors are those of the registry.
    func testDefaultKeymapIsTheRegistry() {
        let keymap = Keymap()

        XCTAssertEqual(keymap.descriptors, DamselCommandRegistry.all)
        for descriptor in DamselCommandRegistry.all {
            XCTAssertEqual(keymap.shortcut(for: descriptor.id), descriptor.shortcut, descriptor.title)
            XCTAssertEqual(Keymap.defaultShortcut(for: descriptor.id), descriptor.shortcut, descriptor.title)
            XCTAssertFalse(keymap.isCustomized(descriptor.id))
        }
        XCTAssertTrue(keymap.overrides.isEmpty)
    }

    /// The defaults follow every rule and no two commands share one, so
    /// Reset All always gives a keymap without a conflict.
    func testNoDefaultShortcutHasAConflict() {
        let keymap = Keymap()
        for descriptor in DamselCommandRegistry.all {
            guard let shortcut = descriptor.shortcut else {
                continue
            }
            XCTAssertNil(KeymapRules.conflict(for: shortcut), descriptor.title)
            XCTAssertNil(keymap.conflict(for: shortcut, assigningTo: descriptor.id), descriptor.title)
        }
    }

    /// The detector refuses every shortcut of the MAC-D20 test.
    func testReservedSetHoldsTheShortcutsOfMACD20() {
        let mac20: [DamselCommandShortcut] = [
            DamselCommandShortcut("d", modifiers: [.command, .option]),
            DamselCommandShortcut("h"),
            DamselCommandShortcut("h", modifiers: [.command, .option]),
            DamselCommandShortcut("m"),
            DamselCommandShortcut("q"),
            DamselCommandShortcut(" "),
            DamselCommandShortcut("q", modifiers: [.command, .control]),
            DamselCommandShortcut("3", modifiers: [.command, .shift]),
            DamselCommandShortcut("4", modifiers: [.command, .shift]),
            DamselCommandShortcut("5", modifiers: [.command, .shift]),
        ]
        let reserved = KeymapRules.systemReserved.map(\.shortcut)
        for shortcut in mac20 {
            XCTAssertTrue(reserved.contains(shortcut), shortcut.displayText)
            guard case .systemReserved = KeymapRules.conflict(for: shortcut) else {
                return XCTFail("\(shortcut.displayText) is not refused as reserved")
            }
        }
    }

    // MARK: - Conflicts

    /// A shortcut of another command is refused with a message that names
    /// that command, and nothing changes.
    func testShortcutOfAnotherCommandIsRefusedWithItsName() {
        var keymap = Keymap()

        let conflict = keymap.assign(cmdG, to: .toggleBookmark)

        XCTAssertEqual(conflict, .otherCommand(.findNext))
        XCTAssertEqual(conflict?.canMove, true)
        XCTAssertEqual(
            conflict?.message(for: cmdG),
            "Cmd-G is the shortcut of Find Next in the Navigate menu."
        )
        XCTAssertEqual(keymap, Keymap())
    }

    /// Moving takes the shortcut from the other command, which then has
    /// none.
    func testMovingTakesTheShortcutFromTheOtherCommand() {
        var keymap = Keymap()

        XCTAssertNil(keymap.assign(cmdG, to: .toggleBookmark, moving: true))

        XCTAssertEqual(keymap.shortcut(for: .toggleBookmark), cmdG)
        XCTAssertNil(keymap.shortcut(for: .findNext))
        XCTAssertTrue(keymap.isCustomized(.toggleBookmark))
        XCTAssertTrue(keymap.isCustomized(.findNext))
        XCTAssertNil(keymap.command(using: cmdD, except: .toggleBookmark))
    }

    /// A shortcut macOS takes is refused, also when moving is asked for.
    func testSystemShortcutIsRefusedAndCannotBeMoved() {
        var keymap = Keymap()
        let reserved: [DamselCommandShortcut] = [
            DamselCommandShortcut("q"),
            DamselCommandShortcut("h"),
            DamselCommandShortcut("3", modifiers: [.command, .shift]),
            DamselCommandShortcut(" "),
            DamselCommandShortcut("\t"),
            DamselCommandShortcut("\u{F702}", modifiers: [.control]),
            DamselCommandShortcut("\u{1b}", modifiers: [.command, .option]),
        ]
        for shortcut in reserved {
            let conflict = keymap.assign(shortcut, to: .goToGraphBlock, moving: true)
            guard case .systemReserved = conflict else {
                return XCTFail("\(shortcut.displayText) gave \(String(describing: conflict))")
            }
            XCTAssertEqual(conflict?.canMove, false)
            XCTAssertTrue(conflict?.message(for: shortcut).hasPrefix("macOS reserves \(shortcut.displayText)") == true)
        }
        XCTAssertEqual(
            KeymapRules.conflict(for: DamselCommandShortcut("q"))?.message(for: DamselCommandShortcut("q")),
            "macOS reserves Cmd-Q: it quits the app."
        )
        XCTAssertEqual(keymap, Keymap())
    }

    /// The menu items that are no command, such as Copy, keep their keys.
    func testShortcutOfAStandardMenuItemIsRefused() {
        var keymap = Keymap()
        let copy = DamselCommandShortcut("c")

        let conflict = keymap.assign(copy, to: .copySelectedRow, moving: true)

        XCTAssertEqual(conflict, .standardMenuItem("Copy in the Edit menu"))
        XCTAssertEqual(conflict?.message(for: copy), "Cmd-C is Copy in the Edit menu.")
        XCTAssertNil(keymap.shortcut(for: .copySelectedRow))
    }

    /// Copying a screenshot and the search of the Help menu are macOS's.
    func testScreenshotCopyAndHelpSearchAreReserved() {
        let keys: [DamselCommandShortcut] = [
            DamselCommandShortcut("3", modifiers: [.command, .control, .shift]),
            DamselCommandShortcut("4", modifiers: [.command, .control, .shift]),
            DamselCommandShortcut("/", modifiers: [.command, .shift]),
        ]
        for shortcut in keys {
            guard case .systemReserved = KeymapRules.conflict(for: shortcut) else {
                return XCTFail("\(shortcut.displayText) is not refused as reserved")
            }
        }
    }

    /// Undo and Redo keep Cmd-Z and Shift-Cmd-Z, because the text fields
    /// undo typing with the same keys: no command takes them, they get no
    /// other key, they cannot be cleared, and a stored entry is ignored.
    @MainActor
    func testUndoAndRedoKeepTheirShortcuts() {
        let cmdZ = DamselCommandShortcut("z")
        let shiftCmdZ = DamselCommandShortcut("z", modifiers: [.command, .shift])
        var keymap = Keymap()

        let taken = keymap.assign(cmdZ, to: .toggleBookmark, moving: true)
        XCTAssertEqual(taken, .standardMenuItem("Undo in the Edit menu"))
        XCTAssertEqual(taken?.canMove, false)
        XCTAssertEqual(keymap.assign(shiftCmdZ, to: .toggleBookmark, moving: true), .standardMenuItem("Redo in the Edit menu"))

        let moved = keymap.assign(cmdJ, to: .undoAnnotation, moving: true)
        XCTAssertEqual(moved, .fixedCommand("Undo in the Edit menu"))
        XCTAssertEqual(moved?.canMove, false)
        XCTAssertEqual(
            moved?.message(for: cmdJ),
            "Undo in the Edit menu keeps its shortcut: the text fields undo and redo typing with the same keys."
        )
        keymap.clear(.redoAnnotation)
        XCTAssertNil(keymap.reset(.undoAnnotation))
        XCTAssertEqual(keymap, Keymap())
        XCTAssertTrue(KeymapRules.isFixed(.undoAnnotation))
        XCTAssertFalse(KeymapRules.isFixed(.toggleBookmark))

        defaults.set(
            ["edit.undo": "cmd+j", "edit.redo": "none"] as [String: Any],
            forKey: KeymapStore.defaultsKey
        )
        let store = KeymapStore(defaults: defaults)
        XCTAssertEqual(store.shortcut(for: .undoAnnotation), cmdZ)
        XCTAssertEqual(store.shortcut(for: .redoAnnotation), shiftCmdZ)
        XCTAssertTrue(store.current.overrides.isEmpty)
    }

    /// Return and the arrow keys without Command or Control belong to the
    /// listing and the graph. With Command they can be shortcuts.
    func testKeysTheAppNeedsPlainAreRefused() {
        let keymap = Keymap()
        let plain: [DamselCommandShortcut] = [
            DamselCommandShortcut("\r", modifiers: []),
            DamselCommandShortcut("\r", modifiers: [.shift]),
            DamselCommandShortcut("\u{F700}", modifiers: []),
            DamselCommandShortcut("\u{F701}", modifiers: [.option]),
            DamselCommandShortcut("\u{F702}", modifiers: []),
            DamselCommandShortcut("\u{F703}", modifiers: [.shift]),
        ]
        for shortcut in plain {
            guard case .plainKey(let reason) = keymap.conflict(for: shortcut, assigningTo: .goToGraphBlock) else {
                return XCTFail("\(shortcut.displayText) is not refused as a plain key")
            }
            XCTAssertTrue(reason.contains("graph"), reason)
        }
        XCTAssertTrue(
            KeymapRules.conflict(for: DamselCommandShortcut("\r", modifiers: []))?
                .message(for: DamselCommandShortcut("\r", modifiers: []))
                .hasPrefix("Return") == true
        )
        XCTAssertNil(keymap.conflict(for: DamselCommandShortcut("\u{F700}", modifiers: [.command]), assigningTo: .goToGraphBlock))
        XCTAssertNil(keymap.conflict(for: DamselCommandShortcut("\r", modifiers: [.control]), assigningTo: .goToGraphBlock))
        XCTAssertEqual(
            keymap.conflict(for: DamselCommandShortcut("\r"), assigningTo: .goToGraphBlock),
            .otherCommand(.runDisassembly)
        )
    }

    /// A shortcut needs Command or Control: a key with no modifier, or
    /// with only Shift or Option, is typed into the text fields.
    func testShortcutNeedsCommandOrControl() {
        let keymap = Keymap()

        XCTAssertEqual(keymap.conflict(for: DamselCommandShortcut("j", modifiers: []), assigningTo: .goToGraphBlock), .needsModifier)
        XCTAssertEqual(keymap.conflict(for: DamselCommandShortcut("j", modifiers: [.shift]), assigningTo: .goToGraphBlock), .needsModifier)
        XCTAssertEqual(keymap.conflict(for: DamselCommandShortcut("j", modifiers: [.option, .shift]), assigningTo: .goToGraphBlock), .needsModifier)
        XCTAssertEqual(keymap.conflict(for: DamselCommandShortcut("x", modifiers: []), assigningTo: .showReferences), .needsModifier)
        XCTAssertTrue(
            KeymapConflict.needsModifier.message(for: DamselCommandShortcut("j", modifiers: []))
                .hasPrefix("J needs Command or Control")
        )
        XCTAssertNil(keymap.conflict(for: DamselCommandShortcut("j", modifiers: [.control]), assigningTo: .goToGraphBlock))
        XCTAssertNil(keymap.conflict(for: cmdJ, assigningTo: .goToGraphBlock))
        XCTAssertNil(keymap.conflict(for: DamselCommandShortcut("j", modifiers: [.command, .option, .shift]), assigningTo: .goToGraphBlock))
        // The command may keep its own shortcut.
        XCTAssertNil(keymap.conflict(for: cmdG, assigningTo: .findNext))
    }

    // MARK: - Recording a key

    func testRecordedKeyBecomesAShortcut() {
        XCTAssertEqual(
            KeyRecording.outcome(characters: "G", modifiers: [.command, .shift]),
            .shortcut(DamselCommandShortcut("g", modifiers: [.command, .shift]))
        )
        XCTAssertEqual(
            KeyRecording.outcome(characters: "j", modifiers: [.control]),
            .shortcut(DamselCommandShortcut("j", modifiers: [.control]))
        )
        // Enter is Return, and Backspace is Delete.
        XCTAssertEqual(KeyRecording.outcome(characters: "\u{3}", modifiers: [.command]), .shortcut(DamselCommandShortcut("\r")))
        XCTAssertEqual(KeyRecording.outcome(characters: "\r", modifiers: [.command]), .shortcut(DamselCommandShortcut("\r")))
        // The Delete key of a Mac keyboard arrives as 0x7F. A menu item
        // takes 0x08 for that key; 0x7F there is Forward Delete.
        XCTAssertEqual(KeyRecording.outcome(characters: "\u{8}", modifiers: [.command]), .shortcut(DamselCommandShortcut("\u{8}")))
        XCTAssertEqual(KeyRecording.outcome(characters: "\u{7f}", modifiers: [.command]), .shortcut(DamselCommandShortcut("\u{8}")))
        XCTAssertEqual(KeymapCodec.encode(DamselCommandShortcut("\u{8}")), "cmd+delete")
        XCTAssertEqual(KeymapCodec.decode("cmd+delete"), DamselCommandShortcut("\u{8}"))
        XCTAssertNotNil(KeymapRules.plainKeyReason("\u{8}"))
        XCTAssertEqual(
            KeyRecording.outcome(characters: "\u{F700}", modifiers: [.command]),
            .shortcut(DamselCommandShortcut("\u{F700}"))
        )
        // A plain key is recorded; the conflict detector refuses it.
        XCTAssertEqual(
            KeyRecording.outcome(characters: "x", modifiers: []),
            .shortcut(DamselCommandShortcut("x", modifiers: []))
        )
    }

    func testEscapeCancelsAndOtherKeysAreIgnored() {
        XCTAssertEqual(KeyRecording.outcome(characters: "\u{1b}", modifiers: []), .cancel)
        XCTAssertEqual(
            KeyRecording.outcome(characters: "\u{1b}", modifiers: [.command]),
            .shortcut(DamselCommandShortcut("\u{1b}"))
        )
        XCTAssertEqual(KeyRecording.outcome(characters: nil, modifiers: [.command]), .ignore)
        XCTAssertEqual(KeyRecording.outcome(characters: "", modifiers: [.command]), .ignore)
        XCTAssertEqual(KeyRecording.outcome(characters: "ab", modifiers: [.command]), .ignore)
        // F1 and the other function keys.
        XCTAssertEqual(KeyRecording.outcome(characters: "\u{F704}", modifiers: [.command]), .ignore)
        XCTAssertEqual(KeyRecording.outcome(characters: "\u{1}", modifiers: [.command]), .ignore)
    }

    func testArrowKeysHaveNames() {
        XCTAssertEqual(DamselCommandShortcut("\u{F700}").displayText, "Cmd-Up Arrow")
        XCTAssertEqual(DamselCommandShortcut("\u{F701}", modifiers: [.control]).displayText, "Ctrl-Down Arrow")
        XCTAssertEqual(DamselCommandShortcut("\u{F702}").spokenText, "Command Left Arrow")
        XCTAssertEqual(DamselCommandShortcut("\u{F703}").displayText, "Cmd-Right Arrow")
    }

    // MARK: - Stored text

    func testStoredTextRoundTrips() {
        let shortcuts: [DamselCommandShortcut] = [
            DamselCommandShortcut("g", modifiers: [.command, .shift]),
            DamselCommandShortcut("+", modifiers: [.command, .option, .control]),
            DamselCommandShortcut("\r"),
            DamselCommandShortcut(" ", modifiers: [.control, .shift]),
            DamselCommandShortcut("\u{F700}"),
            DamselCommandShortcut("\u{8}", modifiers: [.command, .shift]),
            DamselCommandShortcut("[", modifiers: [.control]),
            DamselCommandShortcut("1"),
        ]
        for shortcut in shortcuts {
            XCTAssertEqual(KeymapCodec.decode(KeymapCodec.encode(shortcut)), shortcut, KeymapCodec.encode(shortcut))
        }
        XCTAssertEqual(KeymapCodec.encode(DamselCommandShortcut("g", modifiers: [.command, .shift])), "shift+cmd+g")
        XCTAssertEqual(KeymapCodec.encode(DamselCommandShortcut("+", modifiers: [.command, .option, .control])), "ctrl+opt+cmd+plus")
        XCTAssertEqual(KeymapCodec.encode(DamselCommandShortcut("\r")), "cmd+return")
        XCTAssertEqual(KeymapCodec.encode(DamselCommandShortcut("\u{F700}")), "cmd+up")
    }

    func testDamagedStoredTextIsNoShortcut() {
        for text in ["", "cmd+", "+g", "foo+g", "cmd+cmd+g", "cmd+gg", "cmd+\u{1}", "cmd++", "cmd+\r", "cmd+\u{F704}", "none"] {
            XCTAssertNil(KeymapCodec.decode(text), text.debugDescription)
        }
        XCTAssertEqual(KeymapCodec.decode("cmd+G"), DamselCommandShortcut("g"))
    }

    // MARK: - The store

    /// A choice is kept in the defaults database and read at the next
    /// launch. A cleared shortcut is kept as `none`.
    @MainActor
    func testChoicesAreStoredAndReadBack() {
        let store = KeymapStore(defaults: defaults)
        XCTAssertNil(store.assign(cmdJ, to: .goToGraphBlock))
        store.clear(.findPrevious)

        XCTAssertEqual(
            defaults.object(forKey: KeymapStore.defaultsKey) as? [String: String],
            ["graph.go_to_block": "cmd+j", "navigation.find_previous": "none"]
        )

        let next = KeymapStore(defaults: defaults)
        XCTAssertEqual(next.shortcut(for: .goToGraphBlock), cmdJ)
        XCTAssertNil(next.shortcut(for: .findPrevious))
        XCTAssertEqual(next.shortcut(for: .findNext), cmdG)
        XCTAssertEqual(next.current, store.current)
    }

    /// A refused shortcut changes nothing and stores nothing.
    @MainActor
    func testRefusedShortcutStoresNothing() {
        let store = KeymapStore(defaults: defaults)

        XCTAssertEqual(store.assign(cmdD, to: .goToGraphBlock), .otherCommand(.toggleBookmark))
        XCTAssertNil(defaults.object(forKey: KeymapStore.defaultsKey))
        XCTAssertNil(store.shortcut(for: .goToGraphBlock))
    }

    @MainActor
    func testStoreWithoutDefaultsKeepsTheKeymapInMemory() {
        let first = KeymapStore()
        first.assign(cmdJ, to: .goToGraphBlock)
        XCTAssertEqual(first.shortcut(for: .goToGraphBlock), cmdJ)

        XCTAssertNil(KeymapStore().shortcut(for: .goToGraphBlock))
    }

    /// The default of a command is no choice: giving a command its own
    /// default leaves no entry.
    @MainActor
    func testDefaultShortcutLeavesNoEntry() {
        let store = KeymapStore(defaults: defaults)
        store.assign(cmdJ, to: .findNext)
        store.assign(cmdG, to: .findNext)

        XCTAssertFalse(store.current.isCustomized(.findNext))
        XCTAssertNil(defaults.object(forKey: KeymapStore.defaultsKey))
    }

    // MARK: - Reset

    @MainActor
    func testResetPutsTheDefaultBack() {
        let store = KeymapStore(defaults: defaults)
        store.assign(cmdJ, to: .findNext)
        store.clear(.toggleBookmark)

        XCTAssertNil(store.reset(.findNext))

        XCTAssertEqual(store.shortcut(for: .findNext), cmdG)
        XCTAssertFalse(store.current.isCustomized(.findNext))
        XCTAssertEqual(
            defaults.object(forKey: KeymapStore.defaultsKey) as? [String: String],
            ["navigation.toggle_bookmark": "none"]
        )
    }

    /// The default of a command that another command has now is refused
    /// like any shortcut, or moved back on request.
    @MainActor
    func testResetOfAMovedShortcutIsRefusedOrMoved() {
        let store = KeymapStore(defaults: defaults)
        XCTAssertNil(store.assign(cmdD, to: .renameBookmark, moving: true))
        XCTAssertNil(store.shortcut(for: .toggleBookmark))

        XCTAssertEqual(store.reset(.toggleBookmark), .otherCommand(.renameBookmark))
        XCTAssertNil(store.shortcut(for: .toggleBookmark))

        XCTAssertNil(store.reset(.toggleBookmark, moving: true))
        XCTAssertEqual(store.shortcut(for: .toggleBookmark), cmdD)
        XCTAssertNil(store.shortcut(for: .renameBookmark))
        XCTAssertEqual(store.current, Keymap())
        XCTAssertNil(defaults.object(forKey: KeymapStore.defaultsKey))
    }

    @MainActor
    func testResetAllPutsEveryDefaultBackAndStoresNothing() {
        let store = KeymapStore(defaults: defaults)
        store.assign(cmdJ, to: .goToGraphBlock)
        store.assign(cmdG, to: .toggleBookmark, moving: true)
        store.clear(.openBinary)

        store.resetAll()

        XCTAssertEqual(store.current, Keymap())
        XCTAssertEqual(store.descriptors, DamselCommandRegistry.all)
        XCTAssertNil(defaults.object(forKey: KeymapStore.defaultsKey))
        XCTAssertEqual(KeymapStore(defaults: defaults).current, Keymap())
    }

    // MARK: - Damaged data

    /// A stored keymap that is no dictionary gives the defaults.
    @MainActor
    func testUnreadableStoredKeymapGivesTheDefaults() {
        let values: [Any] = ["cmd+j", Data([0x01, 0x02]), 42, true, ["cmd+j"]]
        for value in values {
            defaults.set(value, forKey: KeymapStore.defaultsKey)
            XCTAssertEqual(KeymapStore(defaults: defaults).current, Keymap(), "\(value)")
        }
    }

    /// Each entry that cannot be read, names no command, or breaks a rule
    /// gives its command the default. The other entries stay.
    @MainActor
    func testDamagedEntriesFallBackToTheDefaultOneByOne() {
        defaults.set(
            [
                "graph.go_to_block": "cmd+k",
                "no.such.command": "cmd+j",
                "navigation.toggle_bookmark": 5,
                "navigation.find_next": "cmd+cmd",
                "view.show_hex": "cmd+q",
                "edit.copy_selected_row": "x",
                "edit.copy_selected_route": "cmd+c",
                "navigation.find_previous": "",
                "graph.successor_block": "none",
            ] as [String: Any],
            forKey: KeymapStore.defaultsKey
        )

        let store = KeymapStore(defaults: defaults)

        XCTAssertEqual(store.shortcut(for: .goToGraphBlock), cmdK)
        XCTAssertEqual(store.shortcut(for: .toggleBookmark), cmdD)
        XCTAssertEqual(store.shortcut(for: .findNext), cmdG)
        XCTAssertEqual(store.shortcut(for: .showHex), DamselCommandShortcut("4"))
        XCTAssertNil(store.shortcut(for: .copySelectedRow))
        XCTAssertNil(store.shortcut(for: .copySelectedRoute))
        XCTAssertEqual(store.shortcut(for: .findPrevious), DamselCommandShortcut("g", modifiers: [.command, .shift]))
        XCTAssertEqual(Set(store.current.overrides.keys), [.goToGraphBlock])
    }

    /// Two commands that would share a shortcut both get their defaults
    /// back. A moved shortcut whose old command was cleared stays.
    @MainActor
    func testStoredEntriesThatShareAShortcutFallBack() {
        defaults.set(["graph.go_to_block": "cmd+d"], forKey: KeymapStore.defaultsKey)
        let taken = KeymapStore(defaults: defaults)
        XCTAssertNil(taken.shortcut(for: .goToGraphBlock))
        XCTAssertEqual(taken.shortcut(for: .toggleBookmark), cmdD)

        defaults.set(["graph.go_to_block": "cmd+k", "edit.rename_function": "cmd+k"], forKey: KeymapStore.defaultsKey)
        let twice = KeymapStore(defaults: defaults)
        XCTAssertNil(twice.shortcut(for: .goToGraphBlock))
        XCTAssertNil(twice.shortcut(for: .renameFunction))

        defaults.set(
            ["graph.go_to_block": "cmd+d", "navigation.toggle_bookmark": "none"],
            forKey: KeymapStore.defaultsKey
        )
        let moved = KeymapStore(defaults: defaults)
        XCTAssertEqual(moved.shortcut(for: .goToGraphBlock), cmdD)
        XCTAssertNil(moved.shortcut(for: .toggleBookmark))
    }

    /// A workbench launches with a damaged keymap, with the defaults.
    @MainActor
    func testWorkbenchLaunchesWithADamagedKeymap() {
        defaults.set(Data([0xff]), forKey: KeymapStore.defaultsKey)

        let store = WorkbenchStore(client: nil, defaults: defaults)

        XCTAssertEqual(store.keymap.current, Keymap())
    }

    // MARK: - Menus, palette and tooltips

    /// The workbench reads the stored keymap: the menus take the shortcut
    /// of a command from `store.keymap`.
    @MainActor
    func testWorkbenchReadsTheStoredKeymapForTheMenus() {
        defaults.set(["graph.go_to_block": "opt+cmd+k", "navigation.find_next": "none"], forKey: KeymapStore.defaultsKey)

        let store = WorkbenchStore(client: nil, defaults: defaults)

        XCTAssertEqual(store.keymap.shortcut(for: .goToGraphBlock), DamselCommandShortcut("k", modifiers: [.command, .option]))
        XCTAssertNil(store.keymap.shortcut(for: .findNext))
        XCTAssertEqual(store.keymap.descriptor(for: .goToGraphBlock).title, "Go to Block")
        XCTAssertEqual(store.keymap.descriptor(for: .goToGraphBlock).shortcut?.displayText, "Opt-Cmd-K")
    }

    /// A change of the keymap is announced as a change of the workbench,
    /// so the views that show a shortcut follow it.
    @MainActor
    func testKeymapChangeIsAnnouncedByTheWorkbench() {
        let store = WorkbenchStore(client: nil, defaults: defaults)
        var announcements = 0
        let observation = store.objectWillChange.sink { _ in
            announcements += 1
        }

        store.keymap.assign(cmdJ, to: .goToGraphBlock)

        XCTAssertGreaterThan(announcements, 0)
        observation.cancel()
    }

    /// The palette shows the shortcut the command has now, and a rebind
    /// keeps the commands of the palette and their order.
    @MainActor
    func testPaletteShowsTheShortcutOfTheKeymap() {
        let keymap = KeymapStore()
        keymap.assign(cmdJ, to: .findNext)
        keymap.clear(.findPrevious)

        let entries = DamselCommandPalette.entries(
            matching: "find",
            recentRoutes: [],
            sections: [],
            instructions: [],
            analysis: nil,
            commands: keymap.descriptors
        ) { _ in .enabled }
        let results = entries.compactMap { entry -> DamselCommandPaletteResult? in
            if case .command(let result) = entry {
                return result
            }
            return nil
        }

        XCTAssertEqual(results.first(where: { $0.id == .findNext })?.descriptor.shortcut, cmdJ)
        XCTAssertEqual(results.first(where: { $0.id == .findPrevious })?.descriptor.shortcut, nil)
        XCTAssertTrue(results.contains { $0.id == .findPrevious })
        let defaultResults = DamselCommandPalette.results(matching: "find") { _ in .enabled }
        XCTAssertEqual(results.map(\.id), defaultResults.map(\.id))
        XCTAssertEqual(
            defaultResults.first(where: { $0.id == .findNext })?.descriptor.shortcut,
            cmdG,
            "the palette without a keymap shows the defaults"
        )
    }

    /// The tooltip of the find status names the shortcuts of now.
    func testFindTooltipNamesTheShortcutsOfTheKeymap() {
        var keymap = Keymap()
        XCTAssertEqual(
            keymap.findMatchesHelp,
            "Find Next (Cmd-G) and Find Previous (Shift-Cmd-G) step through the matches."
        )

        keymap.assign(cmdJ, to: .findNext)
        keymap.clear(.findPrevious)

        XCTAssertEqual(keymap.findMatchesHelp, "Find Next (Cmd-J) and Find Previous step through the matches.")
    }

    // MARK: - Search in Settings

    func testSearchMatchesTitleMenuIdAndShortcut() {
        var keymap = Keymap()

        XCTAssertEqual(keymap.descriptors(matching: "").count, DamselCommandRegistry.all.count)
        XCTAssertEqual(keymap.descriptors(matching: "toggle bookmark").map(\.id), [.toggleBookmark])
        XCTAssertTrue(keymap.descriptors(matching: "help").map(\.id).contains(.copyDiagnostics))
        XCTAssertTrue(keymap.descriptors(matching: "graph.go").map(\.id).contains(.goToGraphBlock))
        XCTAssertTrue(keymap.descriptors(matching: "shift cmd g").map(\.id).contains(.findPrevious))
        XCTAssertTrue(keymap.descriptors(matching: "zzzz").isEmpty)
        XCTAssertFalse(keymap.descriptors(matching: "opt cmd k").map(\.id).contains(.goToGraphBlock))

        keymap.assign(DamselCommandShortcut("k", modifiers: [.command, .option]), to: .goToGraphBlock)
        XCTAssertTrue(keymap.descriptors(matching: "opt cmd k").map(\.id).contains(.goToGraphBlock))
    }
}

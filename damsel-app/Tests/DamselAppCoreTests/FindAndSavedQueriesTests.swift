import Foundation
import XCTest
@testable import DamselAppCore

/// Find mode with match stepping (MAC-F19) and the recent and pinned
/// queries of the filter field (MAC-F20).
final class FindAndSavedQueriesTests: XCTestCase {
    private static let firstAddress: UInt64 = 0x1000004b0

    // MARK: - Matching rows (MAC-F19)

    /// Find marks the rows that Filter would keep.
    func testFindMatchesAgreeWithTheFilter() throws {
        let rows = try findSampleRows()

        for query in ["mov", "MOV x2", "0x1000004b8", "ret", "x0", "missing"] {
            let filtered = rows.indices.filter { InstructionFilter.matches(rows[$0], query: query) }
            XCTAssertEqual(FindMatches.matching(query, in: rows).rows, filtered, query)
        }
        XCTAssertEqual(FindMatches.matching("mov", in: rows).rows, [1, 3])
        XCTAssertEqual(FindMatches.matching("missing", in: rows), FindMatches.empty)
    }

    /// An empty query keeps every row in Filter. In Find it marks none.
    func testEmptyQueryMarksNoRow() throws {
        let rows = try findSampleRows()

        XCTAssertTrue(FindMatches.matching("", in: rows).isEmpty)
        XCTAssertTrue(FindMatches.matching("   ", in: rows).isEmpty)
        XCTAssertEqual(FindMatches.matching("mov", in: []).count, 0)
    }

    func testMatchRowsAreSortedAndUnique() {
        let matches = FindMatches(rows: [7, 2, 7, 4])

        XCTAssertEqual(matches.rows, [2, 4, 7])
        XCTAssertEqual(matches.count, 3)
        XCTAssertTrue(matches.contains(4))
        XCTAssertFalse(matches.contains(3))
        XCTAssertFalse(FindMatches.empty.contains(0))
    }

    // MARK: - Stepping (MAC-F19)

    func testNextMovesForwardAndWraps() {
        let matches = FindMatches(rows: [2, 4, 7])

        XCTAssertEqual(matches.next(after: nil), 2, "no selection starts at the first match")
        XCTAssertEqual(matches.next(after: 0), 2)
        XCTAssertEqual(matches.next(after: 2), 4)
        XCTAssertEqual(matches.next(after: 3), 4, "a row between two matches")
        XCTAssertEqual(matches.next(after: 7), 2, "the last match wraps to the first")
        XCTAssertEqual(matches.next(after: 99), 2)
    }

    func testPreviousMovesBackwardAndWraps() {
        let matches = FindMatches(rows: [2, 4, 7])

        XCTAssertEqual(matches.previous(before: nil), 7, "no selection starts at the last match")
        XCTAssertEqual(matches.previous(before: 99), 7)
        XCTAssertEqual(matches.previous(before: 7), 4)
        XCTAssertEqual(matches.previous(before: 5), 4, "a row between two matches")
        XCTAssertEqual(matches.previous(before: 2), 7, "the first match wraps to the last")
        XCTAssertEqual(matches.previous(before: 0), 7)
    }

    func testSteppingWithOneOrNoMatch() {
        let single = FindMatches(rows: [3])

        XCTAssertEqual(single.next(after: 3), 3)
        XCTAssertEqual(single.previous(before: 3), 3)
        XCTAssertNil(FindMatches.empty.next(after: 3))
        XCTAssertNil(FindMatches.empty.previous(before: nil))
    }

    func testPositionLabel() {
        let matches = FindMatches(rows: [2, 4, 7])

        XCTAssertEqual(matches.position(of: 2), 1)
        XCTAssertEqual(matches.position(of: 7), 3)
        XCTAssertNil(matches.position(of: 3))
        XCTAssertNil(matches.position(of: nil))

        XCTAssertEqual(matches.label(selectedRow: 4), "2 of 3")
        XCTAssertEqual(matches.label(selectedRow: 7), "3 of 3")
        XCTAssertEqual(matches.label(selectedRow: 3), "3 matches", "the selected row is not a match")
        XCTAssertEqual(matches.label(selectedRow: nil), "3 matches")
        XCTAssertEqual(FindMatches(rows: [5]).label(selectedRow: nil), "1 match")
        XCTAssertEqual(FindMatches.empty.label(selectedRow: 4), "No matches")
    }

    // MARK: - Find mode in the store (MAC-F19)

    /// Filter stays the mode a new store starts in.
    @MainActor
    func testFilterIsTheDefaultMode() async throws {
        let store = WorkbenchStore(client: FindClient(), loadedImage: findSampleImage())
        try await store.runDisassembly()

        XCTAssertEqual(store.instructionSearchMode, .filter)
        store.instructionFilterText = "mov"
        XCTAssertEqual(store.visibleInstructions.map(\.address), [0x1000004b4, 0x1000004bc])
        XCTAssertTrue(store.findMatches.isEmpty, "Filter marks no row")
        XCTAssertNil(store.findStatusText)
        XCTAssertFalse(store.selectFindMatch(.next))
        XCTAssertEqual(
            store.commandAvailability(for: .findNext),
            .disabled("Switch the instruction search to Find first.")
        )
    }

    @MainActor
    func testFindKeepsEveryRowAndStepsThroughMatches() async throws {
        let store = WorkbenchStore(client: FindClient(), loadedImage: findSampleImage())
        try await store.runDisassembly()
        store.instructionSearchMode = .find

        XCTAssertNil(store.findStatusText, "no query yet")
        XCTAssertEqual(
            store.commandAvailability(for: .findNext),
            .disabled("Type a search in the Find field first.")
        )

        store.instructionFilterText = "mov"
        XCTAssertEqual(store.visibleInstructions.count, 5, "Find hides no row")
        XCTAssertEqual(store.findMatches.rows, [1, 3])
        XCTAssertEqual(store.selectedInstructionAddress, Self.firstAddress, "typing does not move the selection")
        XCTAssertEqual(store.findStatusText, "2 matches")
        XCTAssertEqual(store.commandAvailability(for: .findNext), .enabled)
        XCTAssertEqual(store.commandAvailability(for: .findPrevious), .enabled)

        var reveals = store.selectionRevealRequest
        XCTAssertTrue(store.selectFindMatch(.next))
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000004b4)
        XCTAssertEqual(store.selectionRevealRequest, reveals + 1, "the table must show the row")
        XCTAssertEqual(store.findStatusText, "1 of 2")

        XCTAssertTrue(store.selectFindMatch(.next))
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000004bc)
        XCTAssertEqual(store.findStatusText, "2 of 2")

        XCTAssertTrue(store.selectFindMatch(.next))
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000004b4, "the last match wraps to the first")

        reveals = store.selectionRevealRequest
        XCTAssertTrue(store.selectFindMatch(.previous))
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000004bc, "the first match wraps to the last")
        XCTAssertEqual(store.selectionRevealRequest, reveals + 1)
        XCTAssertEqual(store.backAddressRoutes, [], "a step is not a Back entry")

        store.instructionFilterText = "missing"
        XCTAssertEqual(store.visibleInstructions.count, 5)
        XCTAssertEqual(store.findStatusText, "No matches")
        XCTAssertFalse(store.selectFindMatch(.next))
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000004bc, "the selection stays")
        XCTAssertEqual(
            store.commandAvailability(for: .findPrevious),
            .disabled("No instruction matches the search.")
        )
    }

    /// The query stays when the mode changes, and the selection stays on
    /// a row the listing shows.
    @MainActor
    func testSwitchingModeKeepsTheQuery() async throws {
        let store = WorkbenchStore(client: FindClient(), loadedImage: findSampleImage())
        try await store.runDisassembly()
        store.instructionSearchMode = .find
        store.instructionFilterText = "mov"
        XCTAssertEqual(store.selectedInstructionAddress, Self.firstAddress)

        store.instructionSearchMode = .filter
        XCTAssertEqual(store.instructionFilterText, "mov")
        XCTAssertEqual(store.visibleInstructions.map(\.address), [0x1000004b4, 0x1000004bc])
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000004b4, "the first row left in view")
        XCTAssertTrue(store.findMatches.isEmpty)

        store.instructionSearchMode = .find
        XCTAssertEqual(store.visibleInstructions.count, 5)
        XCTAssertEqual(store.findMatches.rows, [1, 3])
        XCTAssertEqual(store.findStatusText, "1 of 2")
    }

    @MainActor
    func testFindCommandsNeedAListing() {
        let store = WorkbenchStore(client: FindClient(), loadedImage: findSampleImage())
        store.instructionSearchMode = .find

        XCTAssertEqual(
            store.commandAvailability(for: .findNext),
            .disabled("Run disassembly before searching instructions.")
        )
        XCTAssertFalse(store.selectFindMatch(.next))
    }

    @MainActor
    func testSearchModePersists() {
        let (defaults, suiteName) = makeDefaults()
        defer { defaults.removePersistentDomain(forName: suiteName) }

        let first = WorkbenchStore(client: FindClient(), loadedImage: findSampleImage(), defaults: defaults)
        XCTAssertEqual(first.instructionSearchMode, .filter)
        first.instructionSearchMode = .find

        let second = WorkbenchStore(client: FindClient(), loadedImage: findSampleImage(), defaults: defaults)
        XCTAssertEqual(second.instructionSearchMode, .find)
    }

    // MARK: - Commands (MAC-F19)

    func testFindCommandsHaveTheStandardShortcuts() {
        let next = DamselCommandRegistry.descriptor(for: .findNext)
        XCTAssertEqual(next.title, "Find Next")
        XCTAssertEqual(next.menuPath, ["Navigate"])
        XCTAssertEqual(next.shortcut, DamselCommandShortcut("g"))
        XCTAssertEqual(next.shortcut?.displayText, "Cmd-G")

        let previous = DamselCommandRegistry.descriptor(for: .findPrevious)
        XCTAssertEqual(previous.title, "Find Previous")
        XCTAssertEqual(previous.menuPath, ["Navigate"])
        XCTAssertEqual(previous.shortcut, DamselCommandShortcut("g", modifiers: [.command, .shift]))
        XCTAssertEqual(previous.shortcut?.displayText, "Shift-Cmd-G")
    }

    func testNoTwoCommandsShareAShortcut() {
        let withShortcut = DamselCommandRegistry.all.filter { $0.shortcut != nil }

        for (index, descriptor) in withShortcut.enumerated() {
            for other in withShortcut.dropFirst(index + 1) {
                XCTAssertNotEqual(
                    descriptor.shortcut,
                    other.shortcut,
                    "\(descriptor.title) and \(other.title)"
                )
            }
        }
    }

    // MARK: - Recent queries (MAC-F20)

    func testRecentQueriesAreNewestFirstWithoutDuplicates() {
        var queries = SavedQueries()
        queries.record("mov")
        queries.record("  bl _printf  ")
        queries.record("")
        queries.record("   ")
        XCTAssertEqual(queries.recent, ["bl _printf", "mov"], "trimmed, empty ignored")

        queries.record("MOV")
        XCTAssertEqual(queries.recent, ["MOV", "bl _printf"], "the same query in another case moves to the front")

        queries.record("MOV")
        XCTAssertEqual(queries.recent, ["MOV", "bl _printf"])
    }

    func testRecentQueriesAreBounded() {
        var queries = SavedQueries()
        for number in 1...15 {
            queries.record("query \(number)")
        }

        XCTAssertEqual(SavedQueries.recentLimit, 10)
        XCTAssertEqual(queries.recent.count, 10)
        XCTAssertEqual(queries.recent.first, "query 15")
        XCTAssertEqual(queries.recent.last, "query 6")
    }

    func testClearRecentKeepsPinnedQueries() {
        var queries = SavedQueries()
        queries.record("mov")
        queries.pin("ret")
        queries.clearRecent()

        XCTAssertEqual(queries.recent, [])
        XCTAssertEqual(queries.pinned, ["ret"])
    }

    // MARK: - Pinned queries (MAC-F20)

    func testPinAndUnpin() {
        var queries = SavedQueries()
        queries.pin("  objc_msgSend ")
        queries.pin("ret")
        queries.pin("RET")
        queries.pin(" ")

        XCTAssertEqual(queries.pinned, ["objc_msgSend", "ret"], "trimmed, no duplicates, empty ignored")
        XCTAssertTrue(queries.isPinned("Ret "))
        XCTAssertFalse(queries.isPinned("mov"))
        XCTAssertFalse(queries.isPinned(""))

        queries.unpin("OBJC_MSGSEND")
        XCTAssertEqual(queries.pinned, ["ret"])
        queries.unpin("not pinned")
        XCTAssertEqual(queries.pinned, ["ret"])
    }

    /// A pinned query is listed once: the recent list leaves it out.
    func testRecentListLeavesOutPinnedQueries() {
        var queries = SavedQueries()
        queries.record("mov")
        queries.record("ret")
        queries.pin("MOV")

        XCTAssertEqual(queries.recent, ["ret", "mov"])
        XCTAssertEqual(queries.unpinnedRecent, ["ret"])

        queries.unpin("mov")
        XCTAssertEqual(queries.unpinnedRecent, ["ret", "mov"])
    }

    func testStoredListsAreCleanedWhenRead() {
        let queries = SavedQueries(
            recent: [" mov ", "", "MOV", "ret"] + (1...20).map { "query \($0)" },
            pinned: ["ret", " ", "Ret", "bl"]
        )

        XCTAssertEqual(queries.recent.count, SavedQueries.recentLimit)
        XCTAssertEqual(Array(queries.recent.prefix(3)), ["mov", "ret", "query 1"])
        XCTAssertEqual(queries.pinned, ["ret", "bl"])
    }

    // MARK: - Persistence (MAC-F20)

    func testSavedQueriesPersistInUserDefaults() {
        let (defaults, suiteName) = makeDefaults()
        defer { defaults.removePersistentDomain(forName: suiteName) }

        XCTAssertEqual(SavedQueries(defaults: defaults), SavedQueries(), "nothing stored yet")

        var queries = SavedQueries()
        queries.record("mov")
        queries.record("ret")
        queries.pin("objc_msgSend")
        queries.save(to: defaults)

        let restored = SavedQueries(defaults: defaults)
        XCTAssertEqual(restored, queries)
        XCTAssertEqual(restored.recent, ["ret", "mov"])
        XCTAssertEqual(restored.pinned, ["objc_msgSend"])
    }

    func testUnreadableStoredValuesGiveEmptyLists() {
        let (defaults, suiteName) = makeDefaults()
        defer { defaults.removePersistentDomain(forName: suiteName) }
        defaults.set(42, forKey: SavedQueries.recentDefaultsKey)
        defaults.set("not a list", forKey: SavedQueries.pinnedDefaultsKey)

        XCTAssertEqual(SavedQueries(defaults: defaults), SavedQueries())
    }

    @MainActor
    func testStoreRemembersSubmittedAndPinnedQueries() async throws {
        let (defaults, suiteName) = makeDefaults()
        defer { defaults.removePersistentDomain(forName: suiteName) }

        let store = WorkbenchStore(client: FindClient(), loadedImage: findSampleImage(), defaults: defaults)
        try await store.runDisassembly()

        store.instructionFilterText = " mov "
        XCTAssertEqual(store.savedQueries.recent, [], "typing alone records nothing")
        store.submitInstructionQuery()
        XCTAssertEqual(store.savedQueries.recent, ["mov"])

        store.instructionFilterText = ""
        store.submitInstructionQuery()
        XCTAssertEqual(store.savedQueries.recent, ["mov"])

        store.pinQuery("ret")
        store.applySavedQuery("ret")
        XCTAssertEqual(store.instructionFilterText, "ret")
        XCTAssertEqual(store.visibleInstructions.map(\.address), [0x1000004c0])
        XCTAssertEqual(store.savedQueries.recent, ["ret", "mov"])
        XCTAssertEqual(store.savedQueries.pinned, ["ret"])

        let next = WorkbenchStore(client: FindClient(), loadedImage: findSampleImage(), defaults: defaults)
        XCTAssertEqual(next.savedQueries.recent, ["ret", "mov"])
        XCTAssertEqual(next.savedQueries.pinned, ["ret"])

        next.unpinQuery("RET")
        next.clearRecentQueries()
        XCTAssertEqual(SavedQueries(defaults: defaults), SavedQueries())
    }

    /// A store without a defaults database keeps its queries in memory.
    @MainActor
    func testStoreWithoutDefaultsStillRemembersQueries() {
        let store = WorkbenchStore(client: FindClient(), loadedImage: findSampleImage())

        store.applySavedQuery("mov")
        store.pinQuery("mov")

        XCTAssertEqual(store.savedQueries.recent, ["mov"])
        XCTAssertEqual(store.savedQueries.pinned, ["mov"])
    }

    // MARK: - Fixtures

    private func makeDefaults() -> (UserDefaults, String) {
        let suiteName = "damsel.tests.saved-queries.\(UUID().uuidString)"
        guard let defaults = UserDefaults(suiteName: suiteName) else {
            preconditionFailure("A test defaults database must open")
        }
        return (defaults, suiteName)
    }

    private func findSampleRows() throws -> [InstructionRow] {
        try JSONDecoder().decode([InstructionRow].self, from: Data(findSampleInstructionsJSON.utf8))
    }
}

/// Five rows. `mov` is in rows 1 and 3.
private let findSampleInstructionsJSON = """
[
  {
    "address": 4294968496, "opcode": 3573751839, "mnemonic": "nop",
    "rendered": "nop", "references": []
  },
  {
    "address": 4294968500, "opcode": 2852127712, "mnemonic": "mov",
    "rendered": "mov x0, x1", "references": []
  },
  {
    "address": 4294968504, "opcode": 1476395040, "mnemonic": "ldr",
    "rendered": "ldr x0, 0x100004010",
    "references": [{"type": "data", "target": 4294983696}]
  },
  {
    "address": 4294968508, "opcode": 2852324322, "mnemonic": "mov",
    "rendered": "mov x2, x3", "references": []
  },
  {
    "address": 4294968512, "opcode": 3596551104, "mnemonic": "ret",
    "rendered": "ret", "references": []
  }
]
"""

private func findSampleImage() -> ImageUploadResponse {
    ImageUploadResponse(
        imageId: "fixture",
        fileName: "find-sample",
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

/// Answers every decode with the five sample rows. The payload goes
/// through the real `JSONDecoder`.
private actor FindClient: WorkbenchAPIClient {
    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        findSampleImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        let json = """
        {
          "target": "\(payload.target.value)",
          "start_address": 4294968496,
          "end_address": 4294968516,
          "instruction_count": 5,
          "stop_reason": "limit",
          "instructions": \(findSampleInstructionsJSON)
        }
        """
        return try JSONDecoder().decode(DisassemblyResponse.self, from: Data(json.utf8))
    }
}

import XCTest
@testable import DamselAppCore

/// Palette default row and keyboard selection, graph layout and graph
/// accessibility, shortcut text and shortcut conflicts.
final class PaletteAndGraphTests: XCTestCase {
    // MARK: - Graph layout (MAC-D15)

    /// A loop between two blocks must not push them to the right: the
    /// edge that closes the loop takes no part in the layering.
    func testLoopBetweenTwoBlocksKeepsColumns() {
        let response = loopResponse()
        let placements = CfgLayout.placements(for: response)
        let columns = Dictionary(uniqueKeysWithValues: placements.map { ($0.blockAddress, $0.column) })

        XCTAssertEqual(columns["0xa"], 0, "the entry block stays in the first column")
        XCTAssertEqual(columns["0xb"], 1)
        XCTAssertEqual(columns["0xc"], 2)
        XCTAssertEqual(
            CfgLayout.canvasSize(for: placements).width,
            3 * CfgLayout.blockWidth + 2 * CfgLayout.columnSpacing + 40
        )
    }

    /// A longer loop (A, B, C, back to A) with an exit after it.
    func testLongerLoopKeepsColumns() {
        let response = CfgResponse(
            function: "loop3",
            blocks: [
                block(0, "0xa", targets: ["0xb"]),
                block(1, "0xb", targets: ["0xc"]),
                block(2, "0xc", targets: ["0xa", "0xd"]),
                block(3, "0xd", targets: []),
            ],
            edges: [
                CfgEdge(from: "0xa", to: "0xb", kind: "fallthrough"),
                CfgEdge(from: "0xb", to: "0xc", kind: "fallthrough"),
                CfgEdge(from: "0xc", to: "0xa", kind: "taken"),
                CfgEdge(from: "0xc", to: "0xd", kind: "fallthrough"),
            ]
        )
        let placements = CfgLayout.placements(for: response)

        XCTAssertEqual(placements.map(\.column), [0, 1, 2, 3])
    }

    // MARK: - Shortcut conflicts (MAC-D20)

    /// No command may use a shortcut that macOS takes for itself, because
    /// the command would never fire.
    func testNoCommandUsesAShortcutTheSystemReserves() {
        let reserved: [DamselCommandShortcut] = [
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

        for descriptor in DamselCommandRegistry.all {
            guard let shortcut = descriptor.shortcut else {
                continue
            }
            XCTAssertFalse(
                reserved.contains(shortcut),
                "\(descriptor.title) uses a shortcut that the system reserves"
            )
        }
    }

    /// A block that the entry does not reach, with an edge to the entry,
    /// must not move the entry out of the first column.
    func testEdgeIntoTheEntryKeepsTheEntryFirst() {
        let response = CfgResponse(
            function: "orphan",
            blocks: [
                block(0, "0xa", targets: []),
                block(1, "0xb", targets: ["0xa"]),
            ],
            edges: [CfgEdge(from: "0xb", to: "0xa", kind: "taken")]
        )

        XCTAssertEqual(CfgLayout.placements(for: response).map(\.column), [0, 0])
    }

    // MARK: - Graph loop edges and spoken summaries (MAC-D15, MAC-D18)

    func testLoopClosingEdgesAreReported() {
        XCTAssertEqual(CfgLayout.backEdgeIDs(for: loopResponse()), ["0xb->0xa"])
    }

    func testBlockSummaryNamesAddressSizeTerminatorAndSuccessors() {
        let response = loopResponse()

        XCTAssertEqual(
            CfgAccessibility.label(for: response.blocks[0], in: response),
            "Block 0xa, 1 statement, ends in branch, successor 0xb"
        )
        XCTAssertEqual(
            CfgAccessibility.label(for: response.blocks[1], in: response),
            "Block 0xb, 2 statements, ends in cond branch, successors 0xa (loop), 0xc"
        )
        XCTAssertEqual(
            CfgAccessibility.label(for: response.blocks[2], in: response),
            "Block 0xc, 3 statements, ends in return, no successors"
        )
    }

    // MARK: - Shortcut text (MAC-D19)

    func testShortcutTextNamesSpecialKeys() {
        XCTAssertEqual(DamselCommandShortcut("\r").displayText, "Cmd-Return")
        XCTAssertEqual(DamselCommandShortcut(".").displayText, "Cmd-Period")
        XCTAssertEqual(DamselCommandShortcut("[").displayText, "Cmd-[")
        XCTAssertEqual(DamselCommandShortcut("o").displayText, "Cmd-O")
        XCTAssertEqual(DamselCommandShortcut("\r").spokenText, "Command Return")
    }

    func testShortcutTextUsesTheSystemModifierOrder() {
        let shortcut = DamselCommandShortcut("d", modifiers: [.command, .shift, .option, .control])

        XCTAssertEqual(shortcut.displayText, "Ctrl-Opt-Shift-Cmd-D")
        XCTAssertEqual(shortcut.spokenText, "Control Option Shift Command D")
    }

    // MARK: - Palette default row (MAC-D14)

    func testCommandWordWinsOverRecentRoutes() {
        let entries = paletteEntries(matching: "route", routes: [WorkbenchRoute(address: 0x1000004b0)])

        XCTAssertTrue(entries.contains { $0.id.hasPrefix("recent:") }, "the recent route is listed")
        XCTAssertEqual(
            DamselCommandPalette.defaultEntry(matching: "route", in: entries)?.commandID,
            .copySelectedRoute
        )
    }

    /// Show Hex, Show in Hex and Copy as Hex Bytes all have `hex` as a
    /// whole word. Return runs Show Hex, the title with the fewest other
    /// words, whether or not an instruction is selected (issue 464).
    func testHexQueryRunsShowHexWithAndWithoutASelectedInstruction() {
        let selected = paletteEntries(matching: "hex")
        XCTAssertTrue(selected.contains { $0.commandID == .copyBytes && $0.canRun }, "Copy as Hex Bytes can run")
        XCTAssertTrue(selected.contains { $0.commandID == .showInHex && $0.canRun }, "Show in Hex can run")
        XCTAssertEqual(DamselCommandPalette.defaultEntry(matching: "hex", in: selected)?.commandID, .showHex)

        let none = paletteEntries(
            matching: "hex",
            availability: { $0 == .copyBytes || $0 == .showInHex ? .disabled("No selection.") : .enabled }
        )
        XCTAssertEqual(DamselCommandPalette.defaultEntry(matching: "hex", in: none)?.commandID, .showHex)
    }

    /// Titles with the same number of other words keep the order of the
    /// rows: the first one wins. Both titles start with the query, so
    /// they have the same score and are ordered by title.
    func testCommandWordTiesKeepTheRowOrder() {
        let entries = commandEntries(
            matching: "alpha",
            titles: [(.copySelectedRow, "Alpha Gamma"), (.copySelectedAddress, "Alpha Beta")]
        )

        XCTAssertEqual(entries.compactMap(\.commandID), [.copySelectedAddress, .copySelectedRow])
        XCTAssertEqual(DamselCommandPalette.defaultEntry(matching: "alpha", in: entries)?.commandID, .copySelectedAddress)
    }

    /// A title with fewer other words wins over an earlier row.
    func testTighterCommandTitleWinsOverAnEarlierRow() {
        let entries = commandEntries(
            matching: "alpha",
            titles: [(.copySelectedRoute, "Alpha Beta Gamma"), (.copySelectedRow, "Zeta Alpha")]
        )

        XCTAssertEqual(entries.compactMap(\.commandID), [.copySelectedRoute, .copySelectedRow])
        XCTAssertEqual(DamselCommandPalette.defaultEntry(matching: "alpha", in: entries)?.commandID, .copySelectedRow)
    }

    func testCommandTitleWinsOverBackEdgeBlocks() throws {
        let entries = paletteEntries(matching: "back", blocks: try sampleBlocks())

        XCTAssertTrue(entries.contains { $0.id.hasPrefix("block:") }, "the back-edge block is listed")
        XCTAssertEqual(
            DamselCommandPalette.defaultEntry(matching: "back", in: entries)?.commandID,
            .navigateBack
        )
    }

    func testTypedAddressWinsOverCommands() {
        let entries = paletteEntries(matching: "0x1000004b0")

        XCTAssertEqual(DamselCommandPalette.defaultEntry(matching: "0x1000004b0", in: entries)?.id, "address:0x1000004b0")
    }

    /// A disabled command cannot be the default row. The first row that
    /// can run is.
    func testDisabledCommandIsNotTheDefault() {
        let entries = paletteEntries(
            matching: "route",
            routes: [WorkbenchRoute(address: 0x1000004b0)],
            availability: { $0 == .copySelectedRoute ? .disabled("No selection.") : .enabled }
        )

        XCTAssertEqual(
            DamselCommandPalette.defaultEntry(matching: "route", in: entries)?.id,
            "recent:\(WorkbenchRoute(address: 0x1000004b0).rawValue)"
        )
    }

    /// A query that is no command word leaves the group order in charge:
    /// `loop` opens the loop block. A short query never selects a command
    /// over a listing row, because mnemonics are short.
    func testOtherQueriesKeepTheGroupOrder() throws {
        let blocks = try sampleBlocks()

        let loop = paletteEntries(matching: "loop", blocks: blocks)
        XCTAssertEqual(DamselCommandPalette.defaultEntry(matching: "loop", in: loop)?.id, "block:1")

        // `in` is a word of three command titles and part of `_main`.
        let short = paletteEntries(matching: "in", blocks: blocks)
        XCTAssertEqual(DamselCommandPalette.defaultEntry(matching: "in", in: short)?.id, "block:0")
        XCTAssertFalse(DamselCommandPalette.isCommandWordQuery("in", title: "Show in Hex"))
        XCTAssertFalse(DamselCommandPalette.isCommandWordQuery("add", title: "Copy Selected Address"))
        XCTAssertTrue(DamselCommandPalette.isCommandWordQuery("address", title: "Copy Selected Address"))
        XCTAssertTrue(DamselCommandPalette.isCommandWordQuery("disas", title: "Disassemble"))
        XCTAssertTrue(DamselCommandPalette.isCommandWordQuery("Copy  Route", title: "Copy Selected Route"))
        // A symbol or a route is not a command word.
        XCTAssertFalse(DamselCommandPalette.isCommandWordQuery("_open", title: "Open Binary..."))
        XCTAssertFalse(DamselCommandPalette.isCommandWordQuery("objc.copy", title: "Copy Binary Path"))
        XCTAssertFalse(DamselCommandPalette.isCommandWordQuery("block:back", title: "Back"))
    }

    // MARK: - Palette keyboard selection (MAC-F03)

    func testArrowKeysMoveTheHighlight() {
        XCTAssertEqual(PaletteSelection.moveDelta(forKeyCode: 125), 1, "Down")
        XCTAssertEqual(PaletteSelection.moveDelta(forKeyCode: 126), -1, "Up")
        XCTAssertNil(PaletteSelection.moveDelta(forKeyCode: 36), "Return is not a move")
    }

    func testHighlightStartsOnTheDefaultRowAndMoves() {
        let entries = paletteEntries(matching: "route", routes: [WorkbenchRoute(address: 0x1000004b0)])
        let defaultEntry = DamselCommandPalette.defaultEntry(matching: "route", in: entries)
        var selection = PaletteSelection()

        XCTAssertEqual(selection.entry(in: entries, default: defaultEntry)?.commandID, .copySelectedRoute)

        selection.move(by: -1, in: entries, default: defaultEntry)
        XCTAssertEqual(
            selection.entry(in: entries, default: defaultEntry)?.id,
            "recent:\(WorkbenchRoute(address: 0x1000004b0).rawValue)",
            "Up moves from the command to the row above it"
        )

        selection.move(by: -1, in: entries, default: defaultEntry)
        XCTAssertEqual(
            selection.entry(in: entries, default: defaultEntry)?.id,
            "recent:\(WorkbenchRoute(address: 0x1000004b0).rawValue)",
            "the highlight stops at the first row"
        )

        selection.move(by: 1, in: entries, default: defaultEntry)
        XCTAssertEqual(selection.entry(in: entries, default: defaultEntry)?.commandID, .copySelectedRoute)
    }

    func testHighlightSkipsRowsThatCannotRun() {
        let entries = paletteEntries(
            matching: "copy selected",
            availability: { $0 == .copySelectedInstruction ? .disabled("No selection.") : .enabled }
        )
        let ids = entries.compactMap(\.commandID)
        XCTAssertEqual(ids, [.copySelectedAddress, .copySelectedInstruction, .copySelectedRoute, .copySelectedRow])
        let defaultEntry = DamselCommandPalette.defaultEntry(matching: "copy selected", in: entries)
        var selection = PaletteSelection()

        XCTAssertEqual(selection.entry(in: entries, default: defaultEntry)?.commandID, .copySelectedAddress)
        selection.move(by: 1, in: entries, default: defaultEntry)
        XCTAssertEqual(selection.entry(in: entries, default: defaultEntry)?.commandID, .copySelectedRoute)
        selection.move(by: 5, in: entries, default: defaultEntry)
        XCTAssertEqual(selection.entry(in: entries, default: defaultEntry)?.commandID, .copySelectedRow, "stops at the last row")
    }

    /// When the highlighted row leaves the results, the default row takes
    /// over again.
    func testHighlightFallsBackWhenItsRowIsGone() {
        let wide = paletteEntries(matching: "copy selected")
        var selection = PaletteSelection()
        selection.move(by: 1, in: wide, default: wide.first)
        XCTAssertEqual(selection.entry(in: wide, default: wide.first)?.commandID, .copySelectedInstruction)

        let narrow = paletteEntries(matching: "copy selected row")
        XCTAssertEqual(selection.entry(in: narrow, default: narrow.first)?.commandID, .copySelectedRow)

        selection.reset()
        XCTAssertEqual(selection.entry(in: wide, default: wide.first)?.commandID, .copySelectedAddress)
    }

    // MARK: - Fixtures

    private func block(_ id: Int, _ address: String, terminator: String = "branch", targets: [String]) -> CfgBlock {
        CfgBlock(id: id, address: address, statements: id + 1, terminator: terminator, targets: targets)
    }

    /// A to B, B back to A, B to C.
    private func loopResponse() -> CfgResponse {
        CfgResponse(
            function: "loop",
            blocks: [
                block(0, "0xa", targets: ["0xb"]),
                block(1, "0xb", terminator: "cond_branch", targets: ["0xa", "0xc"]),
                block(2, "0xc", terminator: "return", targets: []),
            ],
            edges: [
                CfgEdge(from: "0xa", to: "0xb", kind: "fallthrough"),
                CfgEdge(from: "0xb", to: "0xa", kind: "taken"),
                CfgEdge(from: "0xb", to: "0xc", kind: "fallthrough"),
            ]
        )
    }

    private func paletteEntries(
        matching query: String,
        routes: [WorkbenchRoute] = [],
        blocks: [BasicBlockSummary] = [],
        availability: (DamselCommandID) -> DamselCommandAvailability = { _ in .enabled }
    ) -> [DamselPaletteEntry] {
        DamselCommandPalette.entries(
            matching: query,
            recentRoutes: routes,
            sections: [],
            instructions: [],
            analysis: nil,
            basicBlocks: blocks,
            availability: availability
        )
    }

    private func commandEntries(
        matching query: String,
        titles: [(DamselCommandID, String)]
    ) -> [DamselPaletteEntry] {
        DamselCommandPalette.entries(
            matching: query,
            recentRoutes: [],
            sections: [],
            instructions: [],
            analysis: nil,
            basicBlocks: [],
            commands: titles.map { DamselCommandDescriptor(id: $0.0, title: $0.1, menuPath: ["Edit"]) },
            availability: { _ in .enabled }
        )
    }

    /// Block 0 is the entry. Block 1 is a loop header with a back edge.
    private func sampleBlocks() throws -> [BasicBlockSummary] {
        let json = """
        [
          {
            "id": 0, "start_address": 4294968496, "end_address": 4294968528,
            "symbol_names": ["_main"], "function_start": true, "instruction_count": 8,
            "terminator_mnemonic": "b.lt", "terminator_kind": "conditional-branch",
            "entry": true, "exit": false, "primary_entry_reachable": true, "loop_header": false,
            "predecessors": [], "successors": [1]
          },
          {
            "id": 1, "start_address": 4294968528, "end_address": 4294968560,
            "symbol_names": [], "function_start": false, "instruction_count": 4,
            "terminator_mnemonic": "b", "terminator_kind": "branch",
            "entry": false, "exit": false, "primary_entry_reachable": true, "loop_header": true,
            "back_edge_predecessors": [1], "predecessors": [0, 1], "successors": [1]
          }
        ]
        """
        return try JSONDecoder().decode([BasicBlockSummary].self, from: Data(json.utf8))
    }
}

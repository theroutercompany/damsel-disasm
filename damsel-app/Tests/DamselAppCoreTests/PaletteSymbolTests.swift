import Foundation
import XCTest
@testable import DamselAppCore

/// The command palette lists the symbols of the binary from the symbols
/// route of the server (MAC-F02).
final class PaletteSymbolTests: XCTestCase {
    // MARK: - Ranking

    /// An exact name comes first, then the names that start with the
    /// text, then the names that contain it. A shorter name comes first
    /// within a rank. A name without the text is left out.
    func testSymbolsAreRankedExactThenPrefixThenContains() {
        let results = DamselCommandPalette.symbolResults(
            matching: "open",
            symbols: ["_fopen", "open_file", "unrelated", "_open", "opendir", "Open", "open_file"]
        )

        XCTAssertEqual(results.map(\.name), ["Open", "opendir", "open_file", "_open", "_fopen"])
        XCTAssertEqual(results.first?.id, "Open")
    }

    func testSymbolResultsKeepAtMostTheLimit() {
        let names = (0..<80).map { "_sym\($0)" }

        XCTAssertEqual(DamselCommandPalette.symbolResults(matching: "_sym", symbols: names).count, 50)
        XCTAssertEqual(DamselCommandPalette.symbolResults(matching: "_sym", symbols: names, limit: 3).count, 3)
        XCTAssertEqual(DamselCommandPalette.symbolLimit, 50)
    }

    /// The palette asks for symbols with two characters or more, and not
    /// for a typed address, a typed route or a palette prefix.
    func testSymbolSearchTextNeedsTwoCharacters() {
        XCTAssertNil(DamselCommandPalette.symbolSearchText(""))
        XCTAssertNil(DamselCommandPalette.symbolSearchText(" o "))
        XCTAssertEqual(DamselCommandPalette.symbolSearchText(" op "), "op")
        XCTAssertEqual(DamselCommandPalette.symbolSearchText("_main"), "_main")
        XCTAssertNil(DamselCommandPalette.symbolSearchText("0x1000"))
        XCTAssertNil(DamselCommandPalette.symbolSearchText("@0x1000"))
        XCTAssertNil(DamselCommandPalette.symbolSearchText("address:0x1000"))
        XCTAssertNil(DamselCommandPalette.symbolSearchText(":bm"))
        XCTAssertNil(DamselCommandPalette.symbolSearchText(":block 1"))
        XCTAssertTrue(DamselCommandPalette.symbolResults(matching: "o", symbols: ["open"]).isEmpty)
    }

    // MARK: - The symbol group

    /// The symbols have their own group, and a symbol query runs the
    /// best symbol on Return.
    func testSymbolGroupIsListedAndRunsOnReturn() throws {
        let entries = paletteEntries(matching: "_ope", symbols: ["_open_file", "_open"])
        let symbolIDs = entries.filter { $0.id.hasPrefix("symbol:") }.map(\.id)

        XCTAssertEqual(symbolIDs, ["symbol:_open", "symbol:_open_file"])
        let defaultEntry = try XCTUnwrap(DamselCommandPalette.defaultEntry(matching: "_ope", in: entries))
        XCTAssertEqual(defaultEntry.id, "symbol:_open")
        XCTAssertEqual(defaultEntry.symbolName, "_open")
        XCTAssertTrue(defaultEntry.canRun)
        XCTAssertNil(defaultEntry.commandID)

        // A click or a move of the highlight runs the other symbol.
        var selection = PaletteSelection()
        selection.move(by: 1, in: entries, default: defaultEntry)
        XCTAssertEqual(selection.entry(in: entries, default: defaultEntry)?.symbolName, "_open_file")
    }

    /// The symbol group comes after the bookmarks and the recent routes
    /// and before the rows of the listing and the commands.
    func testSymbolGroupComesBeforeTheCommands() throws {
        let entries = paletteEntries(matching: "copy", symbols: ["_copy_bytes"])
        let symbolIndex = try XCTUnwrap(entries.firstIndex { $0.id == "symbol:_copy_bytes" })
        let commandIndex = try XCTUnwrap(entries.firstIndex { $0.commandID != nil })

        XCTAssertLessThan(symbolIndex, commandIndex)
        XCTAssertNil(entries[commandIndex].symbolName)
    }

    /// A query that names a command still runs that command on Return
    /// when symbols match it too.
    func testCommandQueriesKeepTheirCommand() {
        for query in ["route", "back", "copy", "copy selected", "disas", "hex"] {
            let without = paletteEntries(matching: query, symbols: [])
            let with = paletteEntries(matching: query, symbols: ["_\(query)_x", query, "\(query)ing"])

            XCTAssertTrue(with.contains { $0.id == "symbol:\(query)" }, query)
            let expected = DamselCommandPalette.defaultEntry(matching: query, in: without)
            XCTAssertNotNil(expected?.commandID, query)
            XCTAssertEqual(DamselCommandPalette.defaultEntry(matching: query, in: with)?.id, expected?.id, query)
        }
    }

    // MARK: - Requests

    /// A burst of typing sends one request, for the newest text, after
    /// the pause. The answer is listed for that text only.
    @MainActor
    func testBurstOfTypingSendsOneRequest() async throws {
        let client = SymbolPaletteClient(answers: ["open": ["_fopen", "open"]])
        let gate = SymbolDelayGate()
        let store = symbolStore(client, gate: gate)

        store.searchPaletteSymbols("o")
        XCTAssertNil(store.paletteSymbolTask, "one character asks nothing")
        store.searchPaletteSymbols("op")
        store.searchPaletteSymbols("ope")
        store.searchPaletteSymbols("open")
        let task = try XCTUnwrap(store.paletteSymbolTask)
        try await waitUntil { gate.waitingCount == 1 }
        var queries = await client.queries
        XCTAssertEqual(queries, [], "nothing is sent while the text changes")

        gate.releaseAll()
        await task.value
        queries = await client.queries
        XCTAssertEqual(queries, ["open"])
        let limits = await client.limits
        XCTAssertEqual(limits, [50])
        let imageIDs = await client.imageIDs
        XCTAssertEqual(imageIDs, ["palette"])
        XCTAssertEqual(gate.waitingCount, 0, "the older waits ended without a request")
        XCTAssertEqual(store.paletteSymbols(for: "open"), ["_fopen", "open"])
        XCTAssertEqual(store.paletteSymbols(for: " open "), ["_fopen", "open"], "the same text")
        XCTAssertEqual(store.paletteSymbols(for: "ope"), [], "the answer belongs to its own text")

        let entries = paletteEntries(matching: "open", symbols: store.paletteSymbols(for: "open"))
        XCTAssertEqual(entries.filter { $0.id.hasPrefix("symbol:") }.map(\.id), ["symbol:open", "symbol:_fopen"])

        store.endPaletteSymbolSearch()
        XCTAssertNil(store.paletteSymbolTask)
        XCTAssertEqual(store.paletteSymbols(for: "open"), [], "a closed palette keeps no symbols")
    }

    /// A newer text cancels the request of the older text, and an answer
    /// for the older text that comes after it is dropped.
    @MainActor
    func testAnswerForOlderTextIsDropped() async throws {
        let client = SymbolPaletteClient(
            answers: ["ope": ["_ope_old"], "open": ["open_file"]],
            holding: ["ope"]
        )
        let gate = SymbolDelayGate()
        let store = symbolStore(client, gate: gate)

        store.searchPaletteSymbols("ope")
        let older = try XCTUnwrap(store.paletteSymbolTask)
        try await waitUntil { gate.waitingCount == 1 }
        gate.releaseAll()
        try await waitUntilAsync { await client.isHolding("ope") }

        store.searchPaletteSymbols("open")
        let newer = try XCTUnwrap(store.paletteSymbolTask)
        try await waitUntil { gate.waitingCount == 1 }
        gate.releaseAll()
        await newer.value
        XCTAssertEqual(store.paletteSymbols(for: "open"), ["open_file"])

        // The server answers the older text last.
        await client.release("ope")
        await older.value
        let queries = await client.queries
        XCTAssertEqual(queries, ["ope", "open"])
        XCTAssertEqual(store.paletteSymbols(for: "open"), ["open_file"], "the newer answer stays")
        XCTAssertEqual(store.paletteSymbols(for: "ope"), [], "the older answer is dropped")
        XCTAssertNil(store.bannerMessage)
    }

    /// An answer for the binary that was shown when the request started
    /// is dropped once another binary is loaded.
    @MainActor
    func testAnswerForAnotherBinaryIsDropped() async throws {
        let client = SymbolPaletteClient(answers: ["open": ["open_file"]], holding: ["open"])
        let gate = SymbolDelayGate()
        let store = symbolStore(client, gate: gate)

        store.searchPaletteSymbols("open")
        let task = try XCTUnwrap(store.paletteSymbolTask)
        try await waitUntil { gate.waitingCount == 1 }
        gate.releaseAll()
        try await waitUntilAsync { await client.isHolding("open") }

        await store.loadFile(URL(fileURLWithPath: "/nonexistent/other-binary"))
        XCTAssertEqual(store.loadedImage?.imageId, "other")
        await client.release("open")
        await task.value

        XCTAssertEqual(store.paletteSymbols(for: "open"), [])
        XCTAssertNil(store.paletteSymbolTask)
    }

    /// A refused request lists no symbols and shows no banner. Without a
    /// binary nothing is asked.
    @MainActor
    func testFailedRequestShowsNothing() async throws {
        let client = SymbolPaletteClient(answers: ["zz": ["zz_never"]], failing: ["zz"])
        let gate = SymbolDelayGate()
        let store = symbolStore(client, gate: gate)

        store.searchPaletteSymbols("zz")
        let task = try XCTUnwrap(store.paletteSymbolTask)
        try await waitUntil { gate.waitingCount == 1 }
        gate.releaseAll()
        await task.value

        let queries = await client.queries
        XCTAssertEqual(queries, ["zz"])
        XCTAssertEqual(store.paletteSymbols(for: "zz"), [])
        XCTAssertNil(store.bannerMessage)

        let empty = WorkbenchStore(client: client)
        empty.paletteSymbolDelay = { await gate.wait() }
        empty.searchPaletteSymbols("open")
        XCTAssertNil(empty.paletteSymbolTask, "no binary, no request")
        XCTAssertEqual(empty.paletteSymbols(for: "open"), [])
    }

    // MARK: - The jump

    /// A symbol of the palette is decoded on the jump path, and Back
    /// returns to the place the jump left.
    @MainActor
    func testSymbolJumpDecodesAndBackReturns() async throws {
        let client = SymbolPaletteClient(answers: [:])
        let store = symbolStore(client, gate: SymbolDelayGate())
        try await store.runDisassembly()
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000)

        let jumped = await store.jumpToSymbol("_target")

        XCTAssertTrue(jumped)
        let targets = await client.disassemblyTargets
        XCTAssertEqual(targets.last, DisasmTarget(kind: .symbol, value: "_target"))
        XCTAssertEqual(store.targetKind, .symbol)
        XCTAssertEqual(store.symbolText, "_target")
        XCTAssertEqual(store.disassembly?.instructions.first?.address, 0x2000)
        XCTAssertEqual(store.selectedInstructionAddress, 0x2000)
        XCTAssertEqual(store.backStackEntries.map(\.address), [0x1000])
        XCTAssertEqual(store.forwardStackEntries.map(\.address), [])

        await store.navigateBack()

        XCTAssertEqual(store.disassembly?.instructions.first?.address, 0x1000)
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000)
        XCTAssertEqual(store.backStackEntries.map(\.address), [])
        XCTAssertEqual(store.forwardStackEntries.map(\.address), [0x2000])
        XCTAssertNil(store.bannerMessage)
    }

    /// A symbol jump lands on the symbol, also when the listing of the
    /// symbol holds the row that was selected before.
    @MainActor
    func testSymbolJumpSelectsTheSymbol() async throws {
        let client = SymbolPaletteClient(answers: [:])
        let store = symbolStore(client, gate: SymbolDelayGate())
        try await store.runDisassembly()
        let row = try XCTUnwrap(store.disassembly?.instructions.last)
        store.selectInstruction(row)
        XCTAssertEqual(store.selectedInstructionAddress, 0x1008)

        // The stand-in lists 0x1000 to 0x1008 for this symbol too.
        let jumped = await store.jumpToSymbol("_start")

        XCTAssertTrue(jumped)
        XCTAssertEqual(store.disassembly?.instructions.first?.address, 0x1000)
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000)

        // The same jump again: the row is selected already, and the
        // table is still asked to show it.
        let reveals = store.selectionRevealRequest
        let again = await store.jumpToSymbol("_start")

        XCTAssertTrue(again)
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000)
        XCTAssertEqual(store.selectionRevealRequest, reveals + 1)
    }

    /// A filter that hides the first row of the symbol is cleared, so
    /// the jump shows the place it went to.
    @MainActor
    func testSymbolJumpClearsAFilterThatHidesTheSymbol() async throws {
        let client = SymbolPaletteClient(answers: [:])
        let store = symbolStore(client, gate: SymbolDelayGate())
        try await store.runDisassembly()
        store.instructionSearchMode = .filter
        store.instructionFilterText = "1004"
        XCTAssertEqual(store.visibleInstructions.map(\.address), [0x1004])

        let jumped = await store.jumpToSymbol("_target")

        XCTAssertTrue(jumped)
        XCTAssertEqual(store.instructionFilterText, "")
        XCTAssertEqual(store.visibleInstructions.first?.address, 0x2000)
        XCTAssertEqual(store.selectedInstructionAddress, 0x2000)
        XCTAssertEqual(store.backStackEntries.map(\.address), [0x1000])
        XCTAssertEqual(store.forwardStackEntries.map(\.address), [])

        await store.navigateBack()

        XCTAssertEqual(store.disassembly?.instructions.first?.address, 0x1000)
        XCTAssertEqual(store.forwardStackEntries.map(\.address), [0x2000])
    }

    /// A symbol that does not decode leaves the listing, the controls
    /// and the Back stack as they were.
    @MainActor
    func testFailedSymbolJumpKeepsThePlace() async throws {
        let client = SymbolPaletteClient(answers: [:])
        let store = symbolStore(client, gate: SymbolDelayGate())
        try await store.runDisassembly()

        let jumped = await store.jumpToSymbol("_missing")

        XCTAssertFalse(jumped)
        XCTAssertEqual(store.disassembly?.instructions.first?.address, 0x1000)
        XCTAssertEqual(store.targetKind, .section)
        XCTAssertEqual(store.backStackEntries.map(\.address), [])
    }

    // MARK: - Fixtures

    @MainActor
    private func symbolStore(_ client: SymbolPaletteClient, gate: SymbolDelayGate) -> WorkbenchStore {
        let store = WorkbenchStore(client: client, loadedImage: symbolImage(id: "palette"))
        store.paletteSymbolDelay = { await gate.wait() }
        return store
    }

    private func paletteEntries(matching query: String, symbols: [String]) -> [DamselPaletteEntry] {
        DamselCommandPalette.entries(
            matching: query,
            recentRoutes: [],
            sections: [],
            instructions: [],
            analysis: nil,
            basicBlocks: [],
            symbols: symbols
        ) { _ in .enabled }
    }

    @MainActor
    private func waitUntil(_ condition: () -> Bool) async throws {
        for _ in 0..<2_000 {
            if condition() {
                return
            }
            try await Task.sleep(nanoseconds: 1_000_000)
        }
        XCTFail("The condition did not come true")
    }

    @MainActor
    private func waitUntilAsync(_ condition: () async -> Bool) async throws {
        for _ in 0..<2_000 {
            if await condition() {
                return
            }
            try await Task.sleep(nanoseconds: 1_000_000)
        }
        XCTFail("The condition did not come true")
    }
}

private func symbolImage(id: String) -> ImageUploadResponse {
    ImageUploadResponse(
        imageId: id,
        fileName: "palette-sample",
        architecture: "arm64",
        entryPoint: 0x1000,
        sections: [
            SectionSummary(
                name: "__TEXT:__text",
                shortName: "__text",
                segmentName: "__TEXT",
                address: 0x1000,
                size: 0x2000,
                executable: true
            ),
        ],
        defaultSection: "__TEXT:__text"
    )
}

/// Three `nop` rows from `start`.
private func symbolRowsJSON(start: UInt64) -> String {
    let rows = (0..<3).map { index -> String in
        let address = start + UInt64(index * 4)
        return "{\"address\": \(address), \"mnemonic\": \"nop\", \"rendered\": \"nop\", \"references\": [], \"labels\": []}"
    }
    return "[" + rows.joined(separator: ", ") + "]"
}

/// Waits that end only when the test says so: the store's pause in the
/// typing, without real time.
@MainActor
private final class SymbolDelayGate {
    private var waiters: [CheckedContinuation<Void, Never>] = []

    var waitingCount: Int {
        waiters.count
    }

    func wait() async {
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            waiters.append(continuation)
        }
    }

    func releaseAll() {
        let released = waiters
        waiters = []
        for continuation in released {
            continuation.resume()
        }
    }
}

/// Answers each symbol request from `answers` and keeps the requests. A
/// held text waits until it is released, also when its task is
/// cancelled, as a server that answers late. A failing text is refused.
/// The symbol `_target` decodes to three rows at 0x2000, `_missing` is
/// refused, and every other target decodes to three rows at 0x1000 or,
/// for an address from 0x2000 on, at 0x2000. Each upload answers the
/// image `other`.
private actor SymbolPaletteClient: WorkbenchAPIClient {
    private(set) var queries: [String] = []
    private(set) var limits: [Int] = []
    private(set) var imageIDs: [String] = []
    private(set) var disassemblyTargets: [DisasmTarget] = []
    private let answers: [String: [String]]
    private let failing: Set<String>
    private var held: Set<String>
    private var waiting: [String: CheckedContinuation<Void, Never>] = [:]

    init(answers: [String: [String]], holding: Set<String> = [], failing: Set<String> = []) {
        self.answers = answers
        held = holding
        self.failing = failing
    }

    func isHolding(_ query: String) -> Bool {
        waiting[query] != nil
    }

    func release(_ query: String) {
        held.remove(query)
        waiting.removeValue(forKey: query)?.resume()
    }

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        symbolImage(id: "other")
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        queries.append(query)
        limits.append(limit)
        imageIDs.append(imageId)
        if held.contains(query) {
            await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
                waiting[query] = continuation
            }
        }
        if failing.contains(query) {
            throw DamselClientError.invalidResponse
        }
        return answers[query] ?? []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        let target = payload.target
        disassemblyTargets.append(target)
        if target.kind == .symbol && target.value == "_missing" {
            throw DamselClientError.invalidResponse
        }
        var start: UInt64 = 0x1000
        if target.kind == .symbol && target.value == "_target" {
            start = 0x2000
        }
        if target.kind == .address, let address = AddressValue(text: target.value)?.rawValue, address >= 0x2000 {
            start = 0x2000
        }
        let json = """
        {
          "target": "\(target.value)",
          "start_address": \(start),
          "end_address": \(start + 12),
          "instruction_count": 3,
          "stop_reason": "limit",
          "instructions": \(symbolRowsJSON(start: start))
        }
        """
        return try JSONDecoder().decode(DisassemblyResponse.self, from: Data(json.utf8))
    }
}

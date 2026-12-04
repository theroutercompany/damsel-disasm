import Foundation
import XCTest
@testable import DamselAppCore

/// The pseudocode and the graph follow the selection (MAC-F08), and the
/// blocks of the graph are selected with the mouse and the keys
/// (MAC-F09).
final class SurfaceSyncTests: XCTestCase {
    // MARK: - The function of the selection

    /// A row with a label starts a function. The address belongs to the
    /// function with the greatest start at or before it.
    func testFunctionOfTheSelectionFromTheLabelsOfTheListing() throws {
        let rows = try syncRows()
        func function(_ address: UInt64) -> SelectionFunction? {
            FollowSelection.function(
                holding: address,
                instructions: rows,
                analysis: nil,
                listingSymbol: nil,
                projectFunctions: [],
                projectFunctionsHaveMore: false
            )
        }

        XCTAssertEqual(function(0x1000), SelectionFunction(start: 0x1000, symbol: "_a"))
        XCTAssertEqual(function(0x1004), SelectionFunction(start: 0x1000, symbol: "_a"))
        XCTAssertEqual(function(0x1008), SelectionFunction(start: 0x1008, symbol: "_b"))
        XCTAssertEqual(function(0x100c), SelectionFunction(start: 0x1008, symbol: "_b"))
        XCTAssertEqual(function(0x1014), SelectionFunction(start: 0x1010, symbol: "_c"), "an empty label is no name")
        XCTAssertNil(function(0xff0), "before the first start the listing knows")
    }

    /// The first row of a symbol listing is the start of that symbol.
    func testListingSymbolNamesTheFirstRow() throws {
        let rows = try syncRows(labelled: false)
        func function(_ address: UInt64, listingSymbol: String?) -> SelectionFunction? {
            FollowSelection.function(
                holding: address,
                instructions: rows,
                analysis: nil,
                listingSymbol: listingSymbol,
                projectFunctions: [],
                projectFunctionsHaveMore: false
            )
        }

        XCTAssertEqual(function(0x100c, listingSymbol: "_main"), SelectionFunction(start: 0x1000, symbol: "_main"))
        XCTAssertNil(function(0x100c, listingSymbol: nil), "without labels and a symbol nothing tells")
        XCTAssertNil(function(0x100c, listingSymbol: " "), "a blank symbol tells nothing")
    }

    /// Only a symbol listing without a From address is known to start
    /// at its symbol. With a From address the listing starts there, in
    /// any function, so the symbol names no row.
    func testListingSymbolOfARequest() {
        func request(_ kind: TargetKind, _ value: String, from: String? = nil, limit: String? = nil) -> DisasmAPIRequest {
            DisasmAPIRequest(
                target: DisasmTarget(kind: kind, value: value),
                window: DisasmWindow(from: from, limit: limit),
                options: DisasmOptions(includeAnnotations: false, includeValueFlow: false, includeAnalysis: false)
            )
        }

        XCTAssertEqual(FollowSelection.listingSymbol(of: request(.symbol, "_a")), "_a")
        XCTAssertEqual(
            FollowSelection.listingSymbol(of: request(.symbol, "_a", limit: "0x40")),
            "_a",
            "a limit moves no start"
        )
        XCTAssertNil(FollowSelection.listingSymbol(of: request(.symbol, "_a", from: "0x1008")))
        XCTAssertNil(FollowSelection.listingSymbol(of: request(.section, "__TEXT:__text")))
        XCTAssertNil(FollowSelection.listingSymbol(of: request(.address, "0x1000")))
        XCTAssertNil(FollowSelection.listingSymbol(of: nil))
    }

    /// A symbol listing with a From address starts where From says. Its
    /// first row is not taken for the start of the symbol, so a follow
    /// reload does not load the symbol for a row of another function.
    @MainActor
    func testSymbolListingWithFromNamesNoFirstRow() async throws {
        let client = SyncClient(labelled: false)
        let store = WorkbenchStore(client: client, loadedImage: syncImage())
        store.followSelectionDelay = {}
        store.targetKind = .symbol
        store.symbolText = "_a"
        try await store.runDisassembly()
        store.selectInstruction(try XCTUnwrap(store.disassembly?.instructions[1]))
        XCTAssertEqual(store.selectionFunction, SelectionFunction(start: 0x1000, symbol: "_a"))

        store.fromText = "0x1008"
        try await store.runDisassembly()
        let decodes = await client.disassemblyRequests
        XCTAssertEqual(decodes.last?.window.from, "0x1008")
        store.selectInstruction(try XCTUnwrap(store.disassembly?.instructions[1]))
        XCTAssertNil(store.selectionFunction, "the first row need not be a row of the symbol")

        store.showSurface(.pseudocode)
        await store.followSelectionNow()
        let decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.count, 0)
        XCTAssertNil(store.bannerMessage)
    }

    /// The blocks of the analysis that start a function tell a start,
    /// and their symbol names name it.
    func testFunctionOfTheSelectionFromTheAnalysis() throws {
        let rows = try syncRows(labelled: false)
        let analysis = try syncAnalysis()
        func function(_ address: UInt64) -> SelectionFunction? {
            FollowSelection.function(
                holding: address,
                instructions: rows,
                analysis: analysis,
                listingSymbol: nil,
                projectFunctions: [],
                projectFunctionsHaveMore: false
            )
        }

        XCTAssertEqual(function(0x1004), SelectionFunction(start: 0x1000, symbol: "_a"), "a block that starts no function")
        XCTAssertEqual(function(0x100c), SelectionFunction(start: 0x1008, symbol: nil), "a start without a name")
        XCTAssertEqual(function(0x1014), SelectionFunction(start: 0x1010, symbol: "_c"))
    }

    /// The Functions list of a project tells starts the listing does not
    /// show. The name comes from the listing only: a name of the list
    /// can be a rename, which the decompiler does not know.
    func testFunctionOfTheSelectionFromTheProjectFunctions() throws {
        let rows = try syncRows()
        let functions = [
            ProjectFunction(address: 0x1000, name: "renamed"),
            ProjectFunction(address: 0x100c, name: "_d"),
        ]
        func function(_ address: UInt64, hasMore: Bool) -> SelectionFunction? {
            FollowSelection.function(
                holding: address,
                instructions: rows,
                analysis: nil,
                listingSymbol: nil,
                projectFunctions: functions,
                projectFunctionsHaveMore: hasMore
            )
        }

        XCTAssertEqual(function(0x1004, hasMore: false), SelectionFunction(start: 0x1000, symbol: "_a"))
        XCTAssertEqual(
            function(0x100c, hasMore: false),
            SelectionFunction(start: 0x100c, symbol: nil),
            "the list knows a start that the listing does not name"
        )
        XCTAssertEqual(
            function(0x1014, hasMore: false),
            SelectionFunction(start: 0x1010, symbol: "_c"),
            "the greatest start at or before the address wins"
        )
        XCTAssertEqual(
            function(0x100c, hasMore: true),
            SelectionFunction(start: 0x1008, symbol: "_b"),
            "after the last row of a list with more, the list does not tell"
        )
    }

    // MARK: - Follow the selection

    /// The setting is on by default, is kept, and Restore Defaults puts
    /// it back on.
    @MainActor
    func testFollowTheSelectionSettingIsOnByDefaultAndPersists() {
        let suiteName = "damsel.tests.surface-sync.\(UUID().uuidString)"
        guard let defaults = UserDefaults(suiteName: suiteName) else {
            return XCTFail("A test defaults database must open")
        }
        defer { defaults.removePersistentDomain(forName: suiteName) }

        XCTAssertTrue(PreferenceDefaults.followsSelection)
        XCTAssertTrue(PreferenceStore().followsSelection)
        let first = PreferenceStore(defaults: defaults)
        XCTAssertTrue(first.followsSelection)

        first.setFollowsSelection(false)
        XCTAssertFalse(first.followsSelection)
        XCTAssertEqual(defaults.object(forKey: PreferenceKey.followsSelection) as? Bool, false)

        let second = PreferenceStore(defaults: defaults)
        XCTAssertFalse(second.followsSelection)
        second.restoreDefaults()
        XCTAssertTrue(second.followsSelection)
        XCTAssertNil(defaults.object(forKey: PreferenceKey.followsSelection))
        XCTAssertTrue(PreferenceStore(defaults: defaults).followsSelection)
    }

    /// A burst of selection changes sends one request, for the function
    /// the selection rests in, once the wait has passed. A change inside
    /// that function sends none.
    @MainActor
    func testFollowDebounced() async throws {
        let client = SyncClient()
        let gate = DelayGate()
        let store = try await followStore(client, gate: gate)
        let rows = try XCTUnwrap(store.disassembly).instructions

        store.selectInstruction(rows[1])
        store.selectInstruction(rows[3])
        store.selectInstruction(rows[4])
        let task = try XCTUnwrap(store.followSelectionTask)
        try await waitUntil { gate.waitingCount == 1 }
        var decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.count, 0, "nothing is sent while the selection moves")

        gate.releaseAll()
        await task.value
        decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.map(\.target.value), ["_c"])
        XCTAssertEqual(decompiles.last?.target.kind, .symbol)
        XCTAssertEqual(gate.waitingCount, 0, "the older waits ended without a request")
        XCTAssertEqual(store.pseudocode?.function, "_c")
        XCTAssertEqual(store.pseudocodeForSplit?.function, "_c", "the split shows the function of the selection")
        XCTAssertNil(store.bannerMessage)

        store.selectInstruction(rows[5])
        let again = try XCTUnwrap(store.followSelectionTask)
        try await waitUntil { gate.waitingCount == 1 }
        gate.releaseAll()
        await again.value
        decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.count, 1, "the selection stayed in the function")

        // Back in another function, the split does not show pseudocode
        // of the function the selection left.
        store.selectInstruction(rows[0])
        XCTAssertNil(store.pseudocodeForSplit)
        XCTAssertEqual(store.pseudocode?.function, "_c", "the Pseudocode surface keeps it")
        let last = try XCTUnwrap(store.followSelectionTask)
        try await waitUntil { gate.waitingCount == 1 }
        gate.releaseAll()
        await last.value
        XCTAssertEqual(store.pseudocodeForSplit?.function, "_a")
    }

    /// With the setting off nothing is loaded on a selection change.
    @MainActor
    func testFollowOffLoadsNothing() async throws {
        let client = SyncClient()
        let gate = DelayGate()
        let store = try await followStore(client, gate: gate)
        let rows = try XCTUnwrap(store.disassembly).instructions

        store.preferences.setFollowsSelection(false)
        store.selectInstruction(rows[3])
        XCTAssertNil(store.followSelectionTask, "no wait starts")
        await store.followSelectionNow()
        var decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.count, 0)

        store.preferences.setFollowsSelection(true)
        // Turned on, the setting starts a wait of its own.
        let wait = try XCTUnwrap(store.followSelectionTask)
        await store.followSelectionNow()
        decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.map(\.target.value), ["_b"])

        // That wait finds the pseudocode loaded.
        try await waitUntil { gate.waitingCount == 1 }
        gate.releaseAll()
        await wait.value
        decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.count, 1)
    }

    /// The Settings window changes the preference only. Turned on there,
    /// the setting starts the wait, and the pseudocode on screen loads
    /// the function of the selection without another change of the
    /// selection. Turned off, it ends a wait that runs.
    @MainActor
    func testTurningFollowOnInSettingsLoadsWithoutASelectionChange() async throws {
        let client = SyncClient()
        let gate = DelayGate()
        let store = try await followStore(client, gate: gate)
        let rows = try XCTUnwrap(store.disassembly).instructions

        store.preferences.setFollowsSelection(false)
        store.selectInstruction(rows[3])
        XCTAssertNil(store.followSelectionTask, "no wait starts while the setting is off")

        store.preferences.setFollowsSelection(true)
        let task = try XCTUnwrap(store.followSelectionTask, "the setting starts the wait")
        try await waitUntil { gate.waitingCount == 1 }
        gate.releaseAll()
        await task.value
        let decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.map(\.target.value), ["_b"])
        XCTAssertEqual(store.pseudocode?.function, "_b")

        store.selectInstruction(rows[5])
        XCTAssertNotNil(store.followSelectionTask)
        store.preferences.setFollowsSelection(false)
        XCTAssertNil(store.followSelectionTask, "turned off, the setting ends the wait")
    }

    /// Two functions can have one name, at two addresses. Moving from
    /// one into the other loads the pseudocode and the graph again, and
    /// each request carries the start of its function in `window.from`,
    /// which tells the server which of the two is meant.
    @MainActor
    func testFollowTellsFunctionsOfOneNameApart() async throws {
        let client = SyncClient(repeatsName: true)
        let store = WorkbenchStore(client: client, loadedImage: syncImage())
        store.followSelectionDelay = {}
        try await store.runDisassembly()
        let rows = try XCTUnwrap(store.disassembly).instructions
        XCTAssertEqual(store.selectionFunction, SelectionFunction(start: 0x1000, symbol: "_a"))

        store.showSurface(.pseudocode)
        await store.followSelectionNow()
        store.selectInstruction(rows[4])
        XCTAssertEqual(store.selectionFunction, SelectionFunction(start: 0x1010, symbol: "_a"))
        await store.followSelectionNow()
        var decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.map(\.target.value), ["_a", "_a"])
        XCTAssertEqual(decompiles.map(\.window.from), ["0x1000", "0x1010"])
        XCTAssertEqual(store.pseudocode?.function, "_a")

        // Inside the second function nothing is loaded again.
        store.selectInstruction(rows[5])
        await store.followSelectionNow()
        decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.count, 2)

        // Back in the first function, its pseudocode is loaded again.
        store.selectInstruction(rows[1])
        await store.followSelectionNow()
        decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.map(\.window.from), ["0x1000", "0x1010", "0x1000"])

        store.showSurface(.graph)
        await store.followSelectionNow()
        XCTAssertEqual(store.cfg?.blocks.first?.address, "0x1000")
        XCTAssertEqual(store.markedGraphBlockAddress, "0x1004")
        store.selectInstruction(rows[5])
        XCTAssertNil(store.markedGraphBlockAddress, "the graph shows the other function of the name")
        await store.followSelectionNow()
        let graphs = await client.cfgRequests
        XCTAssertEqual(graphs.map(\.target.value), ["_a", "_a"])
        XCTAssertEqual(graphs.map(\.window.from), ["0x1000", "0x1010"])
        XCTAssertEqual(store.cfg?.blocks.first?.address, "0x1010")
        XCTAssertEqual(store.markedGraphBlockAddress, "0x1014")
        XCTAssertNil(store.bannerMessage)
    }

    /// Only a surface that is on screen is loaded.
    @MainActor
    func testSurfaceNotOnScreenIsNotLoaded() async throws {
        let client = SyncClient()
        let store = WorkbenchStore(client: client, loadedImage: syncImage())
        store.followSelectionDelay = {}
        try await store.runDisassembly()
        let rows = try XCTUnwrap(store.disassembly).instructions
        XCTAssertFalse(store.isPseudocodeSplitVisible)

        store.selectInstruction(rows[3])
        XCTAssertNil(store.followSelectionTask, "the listing alone shows")
        await store.followSelectionNow()
        var decompiles = await client.decompileRequests
        var graphs = await client.cfgRequests
        XCTAssertEqual(decompiles.count, 0)
        XCTAssertEqual(graphs.count, 0)

        store.showSurface(.graph)
        await store.followSelectionNow()
        decompiles = await client.decompileRequests
        graphs = await client.cfgRequests
        XCTAssertEqual(decompiles.count, 0, "the pseudocode is not on screen")
        XCTAssertEqual(graphs.map(\.target.value), ["_b"])
        XCTAssertEqual(graphs.last?.target.kind, .symbol)
        XCTAssertEqual(store.cfg?.function, "_b")

        store.showSurface(.pseudocode)
        await store.followSelectionNow()
        decompiles = await client.decompileRequests
        graphs = await client.cfgRequests
        XCTAssertEqual(decompiles.map(\.target.value), ["_b"])
        XCTAssertEqual(graphs.count, 1, "the graph is not on screen")
    }

    /// A selection in a place whose function cannot be told loads
    /// nothing.
    @MainActor
    func testUnknownFunctionLoadsNothing() async throws {
        let client = SyncClient(labelled: false)
        let store = WorkbenchStore(client: client, loadedImage: syncImage())
        try await store.runDisassembly()
        store.showSurface(.pseudocode)
        XCTAssertNil(store.selectionFunction)

        await store.followSelectionNow()

        let decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.count, 0)
        XCTAssertNil(store.bannerMessage)
    }

    /// An answer that arrives after the selection moved into another
    /// function is dropped.
    @MainActor
    func testAnswerForAnOlderSelectionIsDropped() async throws {
        let client = SyncClient(holding: ["_a"])
        let gate = DelayGate()
        let store = try await followStore(client, gate: gate)
        let rows = try XCTUnwrap(store.disassembly).instructions

        store.selectInstruction(rows[1])
        let first = try XCTUnwrap(store.followSelectionTask)
        try await waitUntil { gate.waitingCount == 1 }
        gate.releaseAll()
        while await !client.isHolding("_a") {
            await Task.yield()
        }

        store.selectInstruction(rows[3])
        await client.release("_a")
        await first.value
        XCTAssertNil(store.pseudocode, "the answer for _a came after the selection left _a")
        XCTAssertNil(store.bannerMessage)

        let second = try XCTUnwrap(store.followSelectionTask)
        try await waitUntil { gate.waitingCount == 1 }
        gate.releaseAll()
        await second.value
        XCTAssertEqual(store.pseudocode?.function, "_b")
        let decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.map(\.target.value), ["_a", "_b"])
    }

    /// An answer that is dropped changes nothing. The selection leaves
    /// the function on screen and comes back before the other function
    /// answers: the session keeps the function the surface shows, and
    /// the status does not name the other one.
    @MainActor
    func testDroppedAnswerLeavesWhatTheSurfaceShows() async throws {
        for surface in [WorkbenchStore.SurfaceMode.pseudocode, .graph] {
            let client = SyncClient(holding: ["_a"])
            let gate = DelayGate()
            let store = WorkbenchStore(client: client, loadedImage: syncImage())
            store.followSelectionDelay = { await gate.wait() }
            // The session needs the file of the binary.
            await store.loadFile(URL(fileURLWithPath: "/fixtures/session-binary"))
            let rows = try XCTUnwrap(store.disassembly).instructions
            store.showSurface(surface)

            store.selectInstruction(rows[3])
            let shown = try XCTUnwrap(store.followSelectionTask)
            try await waitUntil { gate.waitingCount == 1 }
            gate.releaseAll()
            await shown.value
            // The session keeps the start the follow reload asked for.
            let shownTarget = StoredSession.Target(kind: .symbol, value: "_b", functionStart: 0x1008)
            XCTAssertEqual(store.currentSession?.surfaceTarget, shownTarget, surface.rawValue)
            XCTAssertEqual(store.statusText, "Loaded _b", surface.rawValue)

            // Into `_a`, whose answer waits, and back into `_b`.
            store.selectInstruction(rows[1])
            let left = try XCTUnwrap(store.followSelectionTask)
            try await waitUntil { gate.waitingCount == 1 }
            gate.releaseAll()
            try await waitUntilHeld("_a", by: client)
            store.selectInstruction(rows[3])
            let back = try XCTUnwrap(store.followSelectionTask)
            await client.release("_a")
            await left.value

            let function = surface == .pseudocode ? store.pseudocode?.function : store.cfg?.function
            XCTAssertEqual(function, "_b", surface.rawValue)
            XCTAssertEqual(store.currentSession?.surfaceTarget, shownTarget, surface.rawValue)
            XCTAssertEqual(store.statusText, "Loaded _b", surface.rawValue)
            XCTAssertNil(store.bannerMessage, surface.rawValue)

            // The wait after the way back finds the function on screen.
            try await waitUntil { gate.waitingCount == 1 }
            gate.releaseAll()
            await back.value
            let decompiles = await client.decompileRequests
            let graphs = await client.cfgRequests
            XCTAssertEqual((decompiles + graphs).map(\.target.value), ["_b", "_a"], surface.rawValue)
        }
    }

    /// A newer reload cancels the one that still runs, and the cancelled
    /// one raises no message.
    @MainActor
    func testNewerReloadCancelsTheOlderOne() async throws {
        let client = SyncClient(holding: ["_a"])
        let gate = DelayGate()
        let store = try await followStore(client, gate: gate)
        let rows = try XCTUnwrap(store.disassembly).instructions

        store.selectInstruction(rows[1])
        let first = try XCTUnwrap(store.followSelectionTask)
        try await waitUntil { gate.waitingCount == 1 }
        gate.releaseAll()
        while await !client.isHolding("_a") {
            await Task.yield()
        }

        store.selectInstruction(rows[3])
        let second = try XCTUnwrap(store.followSelectionTask)
        try await waitUntil { gate.waitingCount == 1 }
        gate.releaseAll()
        await second.value
        XCTAssertEqual(store.pseudocode?.function, "_b")

        var cancelled: [String] = []
        for _ in 0..<2_000 {
            cancelled = await client.cancelled
            if !cancelled.isEmpty {
                break
            }
            try await Task.sleep(nanoseconds: 1_000_000)
        }
        XCTAssertEqual(cancelled, ["_a"])
        await first.value
        XCTAssertEqual(store.pseudocode?.function, "_b")
        XCTAssertNil(store.bannerMessage, "a replaced request raises no message")
        XCTAssertFalse(store.isBusy)
    }

    /// An answer that arrives after another binary was opened is dropped.
    @MainActor
    func testAnswerAfterAnotherBinaryIsDropped() async throws {
        let client = SyncClient(holding: ["_a"])
        let gate = DelayGate()
        let store = try await followStore(client, gate: gate)
        let rows = try XCTUnwrap(store.disassembly).instructions

        store.selectInstruction(rows[1])
        let first = try XCTUnwrap(store.followSelectionTask)
        try await waitUntil { gate.waitingCount == 1 }
        gate.releaseAll()
        while await !client.isHolding("_a") {
            await Task.yield()
        }

        // Without the split the new listing starts no reload of its own.
        store.togglePseudocodeSplit()
        await store.loadFile(URL(fileURLWithPath: "/fixtures/second-binary"))
        XCTAssertEqual(store.loadedImage?.imageId, "upload-1")
        XCTAssertNil(store.followSelectionTask)
        await client.release("_a")
        await first.value

        XCTAssertNil(store.pseudocode, "the answer belongs to the earlier binary")
        XCTAssertNil(store.bannerMessage)
        let decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.map(\.target.value), ["_a"])
    }

    /// A follow reload does not mark the store busy: while it waits,
    /// Back works, and a newer reload cancels it.
    @MainActor
    func testFollowReloadKeepsBackOpen() async throws {
        let client = SyncClient(holding: ["_b"])
        let store = WorkbenchStore(client: client, loadedImage: syncImage())
        store.followSelectionDelay = {}
        try await store.runDisassembly()
        store.togglePseudocodeSplit()
        await store.jump(to: 0x1008)
        XCTAssertEqual(store.selectedInstructionAddress, 0x1008)
        XCTAssertEqual(store.backAddressRoutes, [0x1000])
        let first = try XCTUnwrap(store.followSelectionTask)
        while await !client.isHolding("_b") {
            await Task.yield()
        }
        guard !store.isBusy else {
            XCTFail("a follow reload marks nothing busy")
            await client.release("_b")
            return
        }

        await store.navigateBack()
        let decodes = await client.disassemblyRequests
        XCTAssertEqual(decodes.last?.target.value, "0x1000")
        XCTAssertEqual(store.forwardAddressRoutes, [0x1008])
        // The stand-in answers the same rows for every target, so the
        // selection stays on its row. Moving it into `_a` starts the
        // reload that cancels the waiting one.
        XCTAssertEqual(store.selectedInstructionAddress, 0x1008)
        store.selectInstruction(try XCTUnwrap(store.disassembly?.instructions.first))

        let last = try XCTUnwrap(store.followSelectionTask)
        await last.value
        // The wait that Back started can have begun its reload before
        // the selection moved. That reload then asks for `_a`, and the
        // wait above ends before the answer is stored.
        try await waitUntil { store.pseudocode?.function == "_a" }
        XCTAssertEqual(store.pseudocode?.function, "_a")
        var cancelled: [String] = []
        for _ in 0..<2_000 {
            cancelled = await client.cancelled
            if !cancelled.isEmpty {
                break
            }
            try await Task.sleep(nanoseconds: 1_000_000)
        }
        XCTAssertEqual(cancelled, ["_b"])
        await client.release("_b")
        await first.value
        XCTAssertEqual(store.pseudocode?.function, "_a")
        let decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.map(\.target.value), ["_b", "_a"])
        XCTAssertNil(store.bannerMessage)
        XCTAssertFalse(store.isBusy)
    }

    /// A reload for a function of the binary that left does not hold back
    /// the reload of the same function in the next binary.
    @MainActor
    func testSameFunctionInAnotherBinaryLoadsAgain() async throws {
        let client = SyncClient(holding: ["_a"])
        let store = WorkbenchStore(client: client, loadedImage: syncImage())
        store.followSelectionDelay = {}
        try await store.runDisassembly()
        store.togglePseudocodeSplit()
        store.scheduleFollowSelection()
        let first = try XCTUnwrap(store.followSelectionTask)
        while await !client.isHolding("_a") {
            await Task.yield()
        }

        // The next binary also opens with the selection in _a.
        await store.loadFile(URL(fileURLWithPath: "/fixtures/second-binary"))
        XCTAssertEqual(store.loadedImage?.imageId, "upload-1")
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000)
        let second = try XCTUnwrap(store.followSelectionTask)
        var decompiles: [DisasmAPIRequest] = []
        for _ in 0..<2_000 {
            decompiles = await client.decompileRequests
            if decompiles.count >= 2 {
                break
            }
            try await Task.sleep(nanoseconds: 1_000_000)
        }
        XCTAssertEqual(decompiles.map(\.target.value), ["_a", "_a"], "the next binary sends its own request")

        await client.release("_a")
        await first.value
        await second.value
        XCTAssertEqual(store.pseudocode?.function, "_a")
        XCTAssertNil(store.bannerMessage)
        XCTAssertFalse(store.isBusy)
    }

    // MARK: - The neighbours of a block

    /// Right and Left go to a successor and a predecessor along the
    /// edges: over an edge that closes no loop first, then to the nearest
    /// layer, then to the upper block. An edge from a block to itself
    /// goes nowhere. Down and Up go between the blocks of one layer, its
    /// column.
    func testNeighbourNavigation() {
        let graph = diamondGraph()
        func neighbour(_ address: String, _ move: CfgMove) -> String? {
            CfgNavigation.neighbour(of: address, move, in: graph)
        }

        XCTAssertEqual(neighbour("0xa", .successor), "0xb", "the upper of two successors")
        XCTAssertEqual(neighbour("0xb", .successor), "0xd", "the edge to itself is skipped")
        XCTAssertEqual(neighbour("0xc", .successor), "0xd")
        XCTAssertNil(neighbour("0xd", .successor), "a return block")
        XCTAssertEqual(neighbour("0xe", .successor), "0xa", "a loop edge when it is the only one")

        XCTAssertEqual(neighbour("0xa", .predecessor), "0xe", "over the loop edge")
        XCTAssertEqual(neighbour("0xb", .predecessor), "0xa", "the edge to itself is skipped")
        XCTAssertEqual(neighbour("0xc", .predecessor), "0xa")
        XCTAssertEqual(neighbour("0xd", .predecessor), "0xb", "the upper of two predecessors")
        XCTAssertEqual(neighbour("0xe", .predecessor), "0xc")

        XCTAssertNil(neighbour("0xa", .nextInLayer), "the entry is alone in its layer")
        XCTAssertNil(neighbour("0xa", .previousInLayer))
        XCTAssertEqual(neighbour("0xb", .nextInLayer), "0xc")
        XCTAssertNil(neighbour("0xc", .nextInLayer), "no step past the last block of the layer")
        XCTAssertEqual(neighbour("0xc", .previousInLayer), "0xb")
        XCTAssertNil(neighbour("0xb", .previousInLayer))
        XCTAssertEqual(neighbour("0xd", .nextInLayer), "0xe")
        XCTAssertEqual(neighbour("0xe", .previousInLayer), "0xd")

        for move in CfgMove.allCases {
            XCTAssertNil(neighbour("0xff", move), "a block the graph does not have")
        }
    }

    /// Of two edges, the one that closes no loop goes first, also when
    /// the loop edge comes first in the answer.
    func testEdgeThatClosesNoLoopGoesFirst() {
        let graph = CfgResponse(
            function: "_loop",
            blocks: [
                syncBlock(0, "0x10", terminator: "branch", targets: ["0x20"]),
                syncBlock(1, "0x20", terminator: "cond_branch", targets: ["0x10", "0x30"]),
                syncBlock(2, "0x30", terminator: "return", targets: []),
            ],
            edges: [
                CfgEdge(from: "0x10", to: "0x20", kind: "branch"),
                CfgEdge(from: "0x20", to: "0x10", kind: "taken"),
                CfgEdge(from: "0x20", to: "0x30", kind: "fallthrough"),
            ]
        )

        XCTAssertEqual(CfgNavigation.neighbour(of: "0x20", .successor, in: graph), "0x30")
        XCTAssertEqual(CfgNavigation.neighbour(of: "0x10", .predecessor, in: graph), "0x20")
        XCTAssertEqual(CfgNavigation.neighbour(of: "0x30", .predecessor, in: graph), "0x20")
    }

    /// The block of the selected instruction: the block that starts at
    /// it, or, in the graph of its own function, the block with the
    /// greatest start before it.
    func testBlockOfTheSelectedInstruction() {
        let graph = CfgResponse(
            function: "_f",
            blocks: [
                syncBlock(0, "0x1000", terminator: "cond_branch", targets: ["0x1020", "0x1010"]),
                syncBlock(1, "0x1020", terminator: "return", targets: []),
                syncBlock(2, "0x1010", terminator: "branch", targets: ["0x1020"]),
            ],
            edges: []
        )

        XCTAssertEqual(CfgNavigation.blockAddress(holding: 0x1010, in: graph, inFunction: false), "0x1010")
        XCTAssertEqual(CfgNavigation.blockAddress(holding: 0x1014, in: graph, inFunction: true), "0x1010")
        XCTAssertNil(
            CfgNavigation.blockAddress(holding: 0x1014, in: graph, inFunction: false),
            "the graph of another function marks only a block that starts at the address"
        )
        XCTAssertEqual(CfgNavigation.blockAddress(holding: 0x1028, in: graph, inFunction: true), "0x1020")
        XCTAssertNil(CfgNavigation.blockAddress(holding: 0xff0, in: graph, inFunction: true))
    }

    // MARK: - The blocks in the store

    /// A click and the arrow keys select a block and its first
    /// instruction, which is no Back entry. Return goes to the block on
    /// the jump path, so Back returns.
    @MainActor
    func testGraphBlockSelectionAndReturn() async throws {
        let client = SyncClient()
        let store = WorkbenchStore(client: client, loadedImage: syncImage())
        store.followSelectionDelay = {}
        try await store.runDisassembly()
        store.showSurface(.graph)
        await store.followSelectionNow()
        XCTAssertEqual(store.cfg?.function, "_a")
        XCTAssertEqual(store.markedGraphBlockAddress, "0x1000")
        XCTAssertNil(store.selectedGraphBlockAddress)

        // The first move starts at the marked block.
        XCTAssertTrue(store.moveGraphSelection(.successor))
        XCTAssertEqual(store.selectedGraphBlockAddress, "0x1004")
        XCTAssertEqual(store.selectedInstructionAddress, 0x1004)
        XCTAssertEqual(store.markedGraphBlockAddress, "0x1004")
        XCTAssertFalse(store.moveGraphSelection(.successor), "a return block has no successor")
        XCTAssertEqual(store.selectedGraphBlockAddress, "0x1004")
        XCTAssertTrue(store.moveGraphSelection(.predecessor))
        XCTAssertEqual(store.selectedGraphBlockAddress, "0x1000")
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000)

        let last = try XCTUnwrap(store.cfg?.blocks.last)
        store.selectGraphBlock(last)
        XCTAssertEqual(store.selectedGraphBlockAddress, "0x1004")
        XCTAssertEqual(store.selectedInstructionAddress, 0x1004)
        XCTAssertEqual(store.backAddressRoutes, [], "a click is no Back entry")

        let opened = await store.openSelectedGraphBlock()
        XCTAssertTrue(opened)
        XCTAssertEqual(store.surfaceMode, .disassembly)
        XCTAssertEqual(store.selectedInstructionAddress, 0x1004)
        XCTAssertEqual(store.backAddressRoutes, [0x1000])

        await store.navigateBack()
        let requests = await client.disassemblyRequests
        XCTAssertEqual(requests.last?.target.value, "0x1000")
        XCTAssertEqual(store.forwardAddressRoutes, [0x1004])
    }

    /// The graph of another function marks no block, and a follow
    /// reload brings the graph of the function of the selection.
    @MainActor
    func testGraphFollowsIntoAnotherFunction() async throws {
        let client = SyncClient()
        let store = WorkbenchStore(client: client, loadedImage: syncImage())
        store.followSelectionDelay = {}
        try await store.runDisassembly()
        let rows = try XCTUnwrap(store.disassembly).instructions
        store.showSurface(.graph)
        await store.followSelectionNow()
        XCTAssertEqual(store.cfg?.function, "_a")
        store.selectGraphBlock(try XCTUnwrap(store.cfg?.blocks.first))
        XCTAssertEqual(store.selectedGraphBlockAddress, "0x1000")

        store.selectInstruction(rows[3])
        XCTAssertNil(store.markedGraphBlockAddress, "the graph shows another function")

        await store.followSelectionNow()
        XCTAssertEqual(store.cfg?.function, "_b")
        XCTAssertEqual(store.markedGraphBlockAddress, "0x100c")
        XCTAssertNil(store.selectedGraphBlock, "a block of the earlier graph is not selected")
    }

    /// A click on a block that the filter hides selects the block only.
    @MainActor
    func testClickOnABlockTheListingHidesSelectsTheBlockOnly() async throws {
        let store = WorkbenchStore(client: SyncClient(), loadedImage: syncImage())
        store.followSelectionDelay = {}
        try await store.runDisassembly()
        store.showSurface(.graph)
        await store.followSelectionNow()
        store.instructionFilterText = "ret"
        XCTAssertEqual(store.visibleInstructions.map(\.address), [0x1004, 0x100c, 0x1014])
        store.selectInstruction(try XCTUnwrap(store.disassembly?.instructions[1]))
        XCTAssertEqual(store.selectedInstructionAddress, 0x1004)

        store.selectGraphBlock(try XCTUnwrap(store.cfg?.blocks.first))

        XCTAssertEqual(store.selectedGraphBlockAddress, "0x1000")
        XCTAssertEqual(store.selectedInstructionAddress, 0x1004)
    }

    // MARK: - The commands

    func testGraphAndFollowCommands() {
        let expected: [(DamselCommandID, String, [String], CfgMove?)] = [
            (.graphSuccessorBlock, "Successor Block", ["Navigate"], .successor),
            (.graphPredecessorBlock, "Predecessor Block", ["Navigate"], .predecessor),
            (.graphNextBlockInLayer, "Next Block in Layer", ["Navigate"], .nextInLayer),
            (.graphPreviousBlockInLayer, "Previous Block in Layer", ["Navigate"], .previousInLayer),
            (.goToGraphBlock, "Go to Block", ["Navigate"], nil),
            (.followSelection, "Follow the Selection", ["View"], nil),
        ]
        for (commandID, title, menuPath, move) in expected {
            let descriptor = DamselCommandRegistry.descriptor(for: commandID)
            XCTAssertEqual(descriptor.title, title)
            XCTAssertEqual(descriptor.menuPath, menuPath)
            // The arrow keys and Return belong to the graph and to the
            // text fields: no menu item takes them.
            XCTAssertNil(descriptor.shortcut, title)
            XCTAssertEqual(WorkbenchStore.graphMove(for: commandID), move, title)
            XCTAssertNil(WorkbenchStore.surfaceMode(for: commandID), title)
        }
        XCTAssertNil(WorkbenchStore.graphMove(for: .navigateBack))
    }

    @MainActor
    func testGraphCommandAvailability() async throws {
        let store = WorkbenchStore(client: SyncClient(), loadedImage: syncImage())
        store.followSelectionDelay = {}
        let graphCommands: [DamselCommandID] = [
            .graphSuccessorBlock, .graphPredecessorBlock, .graphNextBlockInLayer, .graphPreviousBlockInLayer,
            .goToGraphBlock,
        ]
        XCTAssertEqual(store.commandAvailability(for: .followSelection), .enabled)
        for commandID in graphCommands {
            XCTAssertEqual(store.commandAvailability(for: commandID), .disabled(CfgNavigation.noGraphReason))
        }

        try await store.runDisassembly()
        store.showSurface(.graph)
        await store.followSelectionNow()
        XCTAssertEqual(store.cfg?.function, "_a")
        XCTAssertEqual(store.commandAvailability(for: .graphSuccessorBlock), .enabled)
        XCTAssertEqual(
            store.commandAvailability(for: .graphPredecessorBlock),
            .disabled(CfgNavigation.unavailableReason(.predecessor))
        )
        XCTAssertEqual(
            store.commandAvailability(for: .graphNextBlockInLayer),
            .disabled(CfgNavigation.unavailableReason(.nextInLayer))
        )
        XCTAssertEqual(store.commandAvailability(for: .goToGraphBlock), .enabled, "the marked block")

        store.showSurface(.disassembly)
        XCTAssertEqual(store.commandAvailability(for: .graphSuccessorBlock), .disabled(CfgNavigation.noGraphReason))

        store.toggleFollowSelection()
        XCTAssertFalse(store.preferences.followsSelection)
        store.toggleFollowSelection()
        XCTAssertTrue(store.preferences.followsSelection)
    }

    /// The palette finds the commands by their words, and the words that
    /// other tests look for find none of them.
    func testGraphAndFollowCommandsInThePalette() {
        let alwaysEnabled: (DamselCommandID) -> DamselCommandAvailability = { _ in .enabled }
        func found(_ query: String) -> [DamselCommandID] {
            DamselCommandPalette.results(matching: query, availability: alwaysEnabled).map(\.id)
        }

        XCTAssertEqual(found("successor"), [.graphSuccessorBlock])
        XCTAssertEqual(found("predecessor"), [.graphPredecessorBlock])
        XCTAssertEqual(found("layer"), [.graphNextBlockInLayer, .graphPreviousBlockInLayer])
        XCTAssertEqual(found("go to block"), [.goToGraphBlock])
        XCTAssertEqual(found("selection"), [.followSelection])
        XCTAssertEqual(found("follow the selection"), [.followSelection])

        let added: Set<DamselCommandID> = [
            .graphSuccessorBlock, .graphPredecessorBlock, .graphNextBlockInLayer, .graphPreviousBlockInLayer,
            .goToGraphBlock, .followSelection,
        ]
        let others = [
            "diag", "app show", "copy", "back", "route", "loop", "disassembly", "split", "listing", "pseudo",
            "label", "symbol", "function", "comment", "rename", "undo", "redo", "reference", "project", "open",
            "bookmark", "boo", "mark", "toggle",
        ]
        for query in others {
            XCTAssertTrue(Set(found(query)).isDisjoint(with: added), query)
        }
    }

    // MARK: - Fixtures

    /// A store with the listing of the sample rows, the selection on the
    /// first row, the split on and the waits of `gate`.
    @MainActor
    private func followStore(_ client: SyncClient, gate: DelayGate) async throws -> WorkbenchStore {
        let store = WorkbenchStore(client: client, loadedImage: syncImage())
        store.followSelectionDelay = { await gate.wait() }
        try await store.runDisassembly()
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000)
        store.togglePseudocodeSplit()
        XCTAssertTrue(store.isPseudocodeSplitVisible)
        XCTAssertNil(store.followSelectionTask)
        return store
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

    /// Waits until the stand-in holds the answer for `target`.
    @MainActor
    private func waitUntilHeld(_ target: String, by client: SyncClient) async throws {
        for _ in 0..<2_000 {
            if await client.isHolding(target) {
                return
            }
            try await Task.sleep(nanoseconds: 1_000_000)
        }
        XCTFail("The request for \(target) did not come")
    }

    private func syncRows(labelled: Bool = true) throws -> [InstructionRow] {
        try JSONDecoder().decode([InstructionRow].self, from: Data(syncRowsJSON(labelled: labelled).utf8))
    }

    /// Blocks at the six rows: 0x1000 starts `_a`, 0x1008 starts a
    /// function without a name, 0x1010 starts `_c`.
    private func syncAnalysis() throws -> AnalysisPayload {
        let json = """
        {
          "summary": {},
          "basic_blocks": [
            {"id": 0, "start_address": 4096, "symbol_names": ["_a"], "function_start": true},
            {"id": 1, "start_address": 4100, "symbol_names": [], "function_start": false},
            {"id": 2, "start_address": 4104, "symbol_names": [], "function_start": true},
            {"id": 3, "start_address": 4112, "symbol_names": ["", "_c"], "function_start": true}
          ]
        }
        """
        return try JSONDecoder().decode(AnalysisPayload.self, from: Data(json.utf8))
    }

    /// Entry 0xa branches to 0xb and 0xc. 0xb loops to itself and goes on
    /// to 0xd. 0xc goes to 0xd and 0xe. 0xd returns. 0xe goes back to
    /// 0xa. The layers are [0xa], [0xb, 0xc] and [0xd, 0xe].
    private func diamondGraph() -> CfgResponse {
        CfgResponse(
            function: "_diamond",
            blocks: [
                syncBlock(0, "0xa", terminator: "cond_branch", targets: ["0xb", "0xc"]),
                syncBlock(1, "0xb", terminator: "cond_branch", targets: ["0xb", "0xd"]),
                syncBlock(2, "0xc", terminator: "cond_branch", targets: ["0xd", "0xe"]),
                syncBlock(3, "0xd", terminator: "return", targets: []),
                syncBlock(4, "0xe", terminator: "branch", targets: ["0xa"]),
            ],
            edges: [
                CfgEdge(from: "0xa", to: "0xb", kind: "taken"),
                CfgEdge(from: "0xa", to: "0xc", kind: "fallthrough"),
                CfgEdge(from: "0xb", to: "0xb", kind: "taken"),
                CfgEdge(from: "0xb", to: "0xd", kind: "fallthrough"),
                CfgEdge(from: "0xc", to: "0xd", kind: "taken"),
                CfgEdge(from: "0xc", to: "0xe", kind: "fallthrough"),
                CfgEdge(from: "0xe", to: "0xa", kind: "branch"),
            ]
        )
    }
}

private func syncBlock(_ id: Int, _ address: String, terminator: String, targets: [String]) -> CfgBlock {
    CfgBlock(id: id, address: address, statements: 1, terminator: terminator, targets: targets)
}

/// Six rows from 0x1000 to 0x1014. Labelled, 0x1000 starts `_a`,
/// 0x1008 starts `_b` and 0x1010 starts `_c`. With `repeatsName` the
/// function at 0x1010 is a second `_a`.
private func syncRowsJSON(labelled: Bool, repeatsName: Bool = false) -> String {
    var labels: [UInt64: String] = labelled
        ? [0x1000: "[\"_a\"]", 0x1008: "[\"_b\"]", 0x1010: "[\"\", \"_c\"]"]
        : [:]
    if repeatsName {
        labels[0x1010] = "[\"_a\"]"
    }
    let mnemonics: [UInt64: String] = [0x1004: "ret", 0x100c: "ret", 0x1014: "ret"]
    var rows: [String] = []
    var address: UInt64 = 0x1000
    while address <= 0x1014 {
        let mnemonic = mnemonics[address] ?? "nop"
        rows.append(
            "{\"address\": \(address), \"mnemonic\": \"\(mnemonic)\", \"rendered\": \"\(mnemonic)\", "
                + "\"references\": [], \"labels\": \(labels[address] ?? "[]")}"
        )
        address += 4
    }
    return "[" + rows.joined(separator: ", ") + "]"
}

private func syncImage(id: String = "sync") -> ImageUploadResponse {
    ImageUploadResponse(
        imageId: id,
        fileName: "sync-sample",
        architecture: "arm64",
        entryPoint: 0x1000,
        sections: [
            SectionSummary(
                name: "__TEXT:__text",
                shortName: "__text",
                segmentName: "__TEXT",
                address: 0x1000,
                size: 64,
                executable: true
            ),
        ],
        defaultSection: "__TEXT:__text"
    )
}

/// The graph of `_a`, `_b` or `_c`: two blocks at the two rows of the
/// function, the first going to the second. As for the server, `from`
/// is the start of the function that is meant.
private func syncGraph(function: String, from: String? = nil) -> CfgResponse {
    let starts: [String: UInt64] = ["_a": 0x1000, "_b": 0x1008, "_c": 0x1010]
    let asked = from.flatMap { AddressValue(text: $0)?.rawValue }
    let start = asked ?? starts[function] ?? 0x1000
    let first = "0x" + String(start, radix: 16)
    let second = "0x" + String(start + 4, radix: 16)
    return CfgResponse(
        function: function,
        blocks: [
            syncBlock(0, first, terminator: "branch", targets: [second]),
            syncBlock(1, second, terminator: "return", targets: []),
        ],
        edges: [CfgEdge(from: first, to: second, kind: "branch")]
    )
}

/// Waits that end only when the test says so: the store's wait for the
/// selection to rest, without real time.
@MainActor
private final class DelayGate {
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

/// Answers each decode with the six sample rows, each decompile with a
/// line that names the target and each graph with `syncGraph`, and keeps
/// the requests. A decompile or a graph can wait until it is released
/// or cancelled. Each upload answers another image. With `repeatsName`
/// the rows name two functions `_a`.
private actor SyncClient: WorkbenchAPIClient {
    private(set) var disassemblyRequests: [DisasmAPIRequest] = []
    private(set) var decompileRequests: [DisasmAPIRequest] = []
    private(set) var cfgRequests: [DisasmAPIRequest] = []
    /// The targets of the requests that were cancelled while they waited.
    private(set) var cancelled: [String] = []
    private let labelled: Bool
    private let repeatsName: Bool
    private var held: Set<String>
    private var waiting: Set<String> = []
    private var uploads = 0

    init(holding targets: Set<String> = [], labelled: Bool = true, repeatsName: Bool = false) {
        held = targets
        self.labelled = labelled
        self.repeatsName = repeatsName
    }

    func isHolding(_ target: String) -> Bool {
        waiting.contains(target)
    }

    func release(_ target: String) {
        held.remove(target)
    }

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        uploads += 1
        return syncImage(id: "upload-\(uploads)")
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        disassemblyRequests.append(payload)
        let json = """
        {
          "target": "\(payload.target.value)",
          "start_address": 4096,
          "end_address": 4120,
          "instruction_count": 6,
          "stop_reason": "limit",
          "instructions": \(syncRowsJSON(labelled: labelled, repeatsName: repeatsName))
        }
        """
        return try JSONDecoder().decode(DisassemblyResponse.self, from: Data(json.utf8))
    }

    func decompile(imageId: String, request payload: DisasmAPIRequest) async throws -> PseudocodeResponse {
        decompileRequests.append(payload)
        let target = payload.target.value
        try await waitWhileHeld(target)
        return PseudocodeResponse(
            function: target,
            unknownCount: 0,
            lines: [PseudocodeLine(text: "fn \(target)() {", addresses: [])]
        )
    }

    func cfg(imageId: String, request payload: DisasmAPIRequest) async throws -> CfgResponse {
        cfgRequests.append(payload)
        let target = payload.target.value
        try await waitWhileHeld(target)
        return syncGraph(function: target, from: payload.window.from)
    }

    private func waitWhileHeld(_ target: String) async throws {
        guard held.contains(target) else {
            return
        }
        waiting.insert(target)
        while held.contains(target) {
            do {
                try await Task.sleep(nanoseconds: 1_000_000)
            } catch {
                waiting.remove(target)
                cancelled.append(target)
                throw error
            }
        }
        waiting.remove(target)
    }
}

import Foundation
import XCTest
@testable import DamselAppCore

/// Next Function and Previous Function, and the current function in the
/// window subtitle (MAC-F30): the choice of the target in the answer of
/// the functions route, the requests, the store flow against a stand-in
/// server, the commands and their words in the palette.
final class FunctionStepTests: XCTestCase {
    private static let header: UInt64 = 0x100000000
    private static let helper: UInt64 = 0x100000460
    private static let unnamed: UInt64 = 0x1000004a0
    private static let main: UInt64 = 0x1000004b8

    // MARK: - The target in an answer

    func testNextIsTheFirstFunctionThatStartsAfterTheAddress() {
        let answer = [
            ProjectFunction(address: Self.helper, name: "_helper"),
            ProjectFunction(address: Self.unnamed, name: nil),
            ProjectFunction(address: Self.main, name: "_main"),
        ]

        XCTAssertEqual(FunctionStep.next(after: Self.helper, in: answer), answer[1])
        XCTAssertEqual(FunctionStep.next(after: Self.helper + 4, in: answer), answer[1])
        XCTAssertEqual(FunctionStep.next(after: Self.unnamed, in: answer), answer[2])
        XCTAssertNil(FunctionStep.next(after: Self.main, in: answer))
        XCTAssertNil(FunctionStep.next(after: Self.main + 4, in: answer))
        XCTAssertNil(FunctionStep.next(after: Self.helper, in: []))
        // The nearest one wins whatever the order of the answer.
        XCTAssertEqual(FunctionStep.next(after: Self.header, in: [answer[2], answer[0]]), answer[0])
        // A function that two sources list starts at its address once: the
        // address, not the first row, is the place.
        let twice = [
            ProjectFunction(address: Self.helper, name: "_a"),
            ProjectFunction(address: Self.helper, name: "_b"),
            ProjectFunction(address: Self.unnamed, name: nil),
        ]
        XCTAssertEqual(FunctionStep.next(after: Self.helper, in: twice), twice[2])
    }

    func testPreviousIsTheLastFunctionThatStartsBeforeTheAddress() {
        let answer = [
            ProjectFunction(address: Self.helper, name: "_helper"),
            ProjectFunction(address: Self.unnamed, name: nil),
        ]

        XCTAssertEqual(FunctionStep.previous(before: Self.main, in: answer), answer[1])
        XCTAssertEqual(FunctionStep.previous(before: Self.unnamed, in: answer), answer[0])
        // Inside a function the function itself starts before the address.
        XCTAssertEqual(FunctionStep.previous(before: Self.unnamed + 4, in: answer), answer[1])
        XCTAssertNil(FunctionStep.previous(before: Self.helper, in: answer))
        XCTAssertNil(FunctionStep.previous(before: Self.main, in: []))
    }

    // MARK: - The requests

    func testNextAsksTheWindowThatStartsAtTheAddress() async throws {
        var asked: [ProjectFunctionsQuery] = []
        let rows = [
            ProjectFunction(address: Self.helper, name: "_helper"),
            ProjectFunction(address: Self.unnamed, name: nil),
            ProjectFunction(address: Self.main, name: "_main"),
        ]

        let found = try await FunctionStep.find(.next, from: Self.helper + 4) { query in
            asked.append(query)
            return Array(rows.prefix(query.limit))
        }

        XCTAssertEqual(found, rows[1])
        XCTAssertEqual(asked, [ProjectFunctionsQuery(from: Self.helper + 4, limit: 4)])
    }

    func testNextAsksForMoreWhenTheFunctionsBeforeFillTheAnswer() async throws {
        // The window starts at the function that holds the address, and a
        // function that several sources list comes once for each of them.
        var asked: [ProjectFunctionsQuery] = []
        let rows = Array(repeating: ProjectFunction(address: Self.helper, name: "_helper"), count: 5)
            + [ProjectFunction(address: Self.unnamed, name: nil)]

        let found = try await FunctionStep.find(.next, from: Self.helper + 4) { query in
            asked.append(query)
            return Array(rows.prefix(query.limit))
        }

        XCTAssertEqual(found, rows[5])
        XCTAssertEqual(
            asked,
            [
                ProjectFunctionsQuery(from: Self.helper + 4, limit: 4),
                ProjectFunctionsQuery(from: Self.helper + 4, limit: 32),
            ]
        )
    }

    func testNextStopsWhenTheAnswerHasNoMoreFunctions() async throws {
        var asked: [ProjectFunctionsQuery] = []

        let last = try await FunctionStep.find(.next, from: Self.main) { query in
            asked.append(query)
            return [ProjectFunction(address: Self.main, name: "_main")]
        }

        XCTAssertNil(last)
        XCTAssertEqual(asked, [ProjectFunctionsQuery(from: Self.main, limit: 4)], "a short answer is the end")

        asked = []
        let beyond = try await FunctionStep.find(.next, from: UInt64.max) { query in
            asked.append(query)
            return []
        }
        XCTAssertNil(beyond)
        XCTAssertEqual(asked, [], "no address is after the last one")
    }

    func testPreviousAsksTheWindowThatStartsJustBeforeTheAddress() async throws {
        var asked: [ProjectFunctionsQuery] = []

        let found = try await FunctionStep.find(.previous, from: Self.unnamed) { query in
            asked.append(query)
            return [ProjectFunction(address: Self.helper, name: "_helper")]
        }

        XCTAssertEqual(found, ProjectFunction(address: Self.helper, name: "_helper"))
        XCTAssertEqual(asked, [ProjectFunctionsQuery(from: Self.unnamed - 1, limit: 1)])

        // Without a function before the address the window starts after it.
        asked = []
        let none = try await FunctionStep.find(.previous, from: Self.helper) { query in
            asked.append(query)
            return [ProjectFunction(address: Self.helper, name: "_helper")]
        }
        XCTAssertNil(none)
        XCTAssertEqual(asked, [ProjectFunctionsQuery(from: Self.helper - 1, limit: 1)])

        asked = []
        let atZero = try await FunctionStep.find(.previous, from: 0) { query in
            asked.append(query)
            return []
        }
        XCTAssertNil(atZero)
        XCTAssertEqual(asked, [], "no address is before zero")
    }

    func testAFailedRequestIsThrown() async {
        struct Down: Error {}

        do {
            _ = try await FunctionStep.find(.next, from: Self.helper) { _ in throw Down() }
            XCTFail("the failure of the request is not thrown")
        } catch {
            XCTAssertTrue(error is Down)
        }
    }

    // MARK: - The name

    func testNameIsTheListedNameThenTheSymbolThenTheAddress() {
        XCTAssertEqual(
            FunctionStep.displayName(start: Self.helper, listedName: "parse_args", symbol: "_helper"),
            "parse_args"
        )
        XCTAssertEqual(FunctionStep.displayName(start: Self.helper, listedName: nil, symbol: "_helper"), "_helper")
        XCTAssertEqual(FunctionStep.displayName(start: Self.helper, listedName: "  ", symbol: " _helper "), "_helper")
        XCTAssertEqual(FunctionStep.displayName(start: Self.unnamed, listedName: nil, symbol: nil), "sub_1000004a0")
        XCTAssertEqual(FunctionStep.displayName(start: Self.unnamed, listedName: "", symbol: "\n"), "sub_1000004a0")
    }

    func testSubtitleIsEmptyWithoutAFunctionAndShortWithOne() {
        XCTAssertEqual(DamselFormat.workbenchWindowSubtitle(function: nil), "")
        XCTAssertEqual(DamselFormat.workbenchWindowSubtitle(function: "  \n"), "")
        XCTAssertEqual(DamselFormat.workbenchWindowSubtitle(function: " _main "), "_main")

        let long = String(repeating: "a", count: 100)
        let shown = DamselFormat.workbenchWindowSubtitle(function: long)
        XCTAssertEqual(shown.count, 48)
        XCTAssertTrue(shown.contains("..."))
        XCTAssertTrue(shown.hasPrefix("aaaa"))
        XCTAssertEqual(DamselFormat.workbenchWindowSubtitle(function: long, maxLength: 100), long)
    }

    // MARK: - The store

    @MainActor
    func testNextAndPreviousStepThroughTheFunctionsOfTheProject() async throws {
        let (store, client) = try await openedStore()
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        let loaded = await client.functionRequests.count

        // From the first row of the listing, which is the start of
        // `_helper`.
        let toUnnamed = await store.selectFunction(.next)
        XCTAssertTrue(toUnnamed)
        XCTAssertEqual(store.selectedInstruction?.address, Self.unnamed)
        let asked = await client.functionRequests
        XCTAssertEqual(asked.count, loaded + 1)
        XCTAssertEqual(asked.last, ProjectFunctionsQuery(from: Self.helper, limit: 4))

        let toMain = await store.selectFunction(.next)
        XCTAssertTrue(toMain)
        XCTAssertEqual(store.selectedInstruction?.address, Self.main)

        // After the last function there is none. The banner says so and
        // the selection stays.
        let past = await store.selectFunction(.next)
        XCTAssertFalse(past)
        XCTAssertEqual(store.selectedInstruction?.address, Self.main)
        XCTAssertEqual(store.bannerMessage, FunctionStep.noNextMessage)

        let backToUnnamed = await store.selectFunction(.previous)
        XCTAssertTrue(backToUnnamed)
        XCTAssertEqual(store.selectedInstruction?.address, Self.unnamed)
        let previousAsked = await client.functionRequests
        XCTAssertEqual(previousAsked.last, ProjectFunctionsQuery(from: Self.main - 1, limit: 1))

        let backToHelper = await store.selectFunction(.previous)
        XCTAssertTrue(backToHelper)
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        let toHeader = await store.selectFunction(.previous)
        XCTAssertTrue(toHeader)
        XCTAssertEqual(store.selectedInstruction?.address, Self.header)

        let before = await store.selectFunction(.previous)
        XCTAssertFalse(before)
        XCTAssertEqual(store.selectedInstruction?.address, Self.header)
        XCTAssertEqual(store.bannerMessage, FunctionStep.noPreviousMessage)
    }

    @MainActor
    func testInsideAFunctionPreviousGoesToItsStartAndNextToTheFunctionAfterIt() async throws {
        let (store, client) = try await openedStore()
        let rows = store.visibleInstructions
        XCTAssertEqual(rows.map(\.address), [Self.helper, Self.helper + 4, Self.helper + 8])

        // A row of the listing is selected in place: no new decode.
        XCTAssertTrue(store.selectInstruction(rows[1]))
        let toStart = await store.selectFunction(.previous)
        XCTAssertTrue(toStart)
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        let previousAsked = await client.functionRequests
        XCTAssertEqual(previousAsked.last, ProjectFunctionsQuery(from: Self.helper + 3, limit: 1))
        XCTAssertEqual(store.visibleInstructions.map(\.address), rows.map(\.address))

        XCTAssertTrue(store.selectInstruction(rows[2]))
        let toNext = await store.selectFunction(.next)
        XCTAssertTrue(toNext)
        XCTAssertEqual(store.selectedInstruction?.address, Self.unnamed)
        let nextAsked = await client.functionRequests
        XCTAssertEqual(nextAsked.last, ProjectFunctionsQuery(from: Self.helper + 8, limit: 4))
        XCTAssertNil(store.bannerMessage)
    }

    @MainActor
    func testAStepWhileAnotherWaitsIsDropped() async throws {
        let (store, client) = try await openedStore()
        let loaded = await client.functionRequests.count
        await client.holdNextFunctions()

        let first = Task { await store.selectFunction(.next) }
        let waiting = await stepWaitUntil { await client.isFunctionsWaiting }
        XCTAssertTrue(waiting)

        // A held key repeats the command faster than the server answers.
        let second = await store.selectFunction(.next)
        XCTAssertFalse(second)
        let secondPrevious = await store.selectFunction(.previous)
        XCTAssertFalse(secondPrevious)
        let duringWait = await client.functionRequests.count
        XCTAssertEqual(duringWait, loaded + 1)

        await client.releaseFunctions()
        let moved = await first.value
        XCTAssertTrue(moved)
        XCTAssertEqual(store.selectedInstruction?.address, Self.unnamed)

        // The next step is not dropped.
        let again = await store.selectFunction(.next)
        XCTAssertTrue(again)
        XCTAssertEqual(store.selectedInstruction?.address, Self.main)
    }

    @MainActor
    func testAFailedRequestShowsItsMessageAndTheNextStepWorks() async throws {
        let (store, client) = try await openedStore()
        await client.failFunctions(with: .httpStatus(
            500,
            DamselAPIErrorResponse(code: "store_error", message: "failed to list functions", details: nil)
        ))

        let failed = await store.selectFunction(.next)

        XCTAssertFalse(failed)
        XCTAssertNotNil(store.bannerMessage)
        XCTAssertNotEqual(store.bannerMessage, FunctionStep.noNextMessage)
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)

        await client.failFunctions(with: nil)
        let worked = await store.selectFunction(.next)
        XCTAssertTrue(worked)
        XCTAssertEqual(store.selectedInstruction?.address, Self.unnamed)
    }

    @MainActor
    func testWithoutAProjectNothingIsAskedAndTheCommandsAreDisabled() async {
        let client = StepClient(projectId: nil, functions: stepFunctions())
        let store = WorkbenchStore(client: client, loadedImage: stepImage())

        let moved = await store.selectFunction(.next)
        let movedBack = await store.selectFunction(.previous)

        XCTAssertFalse(moved)
        XCTAssertFalse(movedBack)
        let asked = await client.functionRequests
        XCTAssertEqual(asked, [])
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(store.commandAvailability(for: .nextFunction), .disabled(FunctionStep.needsProjectReason))
        XCTAssertEqual(store.commandAvailability(for: .previousFunction), .disabled(FunctionStep.needsProjectReason))
        XCTAssertNil(store.currentFunctionName)
    }

    @MainActor
    func testCommandsAreEnabledWithAProjectAndAListing() async throws {
        let (store, _) = try await openedStore()

        XCTAssertEqual(store.commandAvailability(for: .nextFunction), .enabled)
        XCTAssertEqual(store.commandAvailability(for: .previousFunction), .enabled)
    }

    // MARK: - The current function

    @MainActor
    func testTheCurrentFunctionFollowsTheSelection() async throws {
        let (store, _) = try await openedStore()
        // The first row starts `_helper`, and the Functions list names it.
        XCTAssertEqual(store.currentFunctionName, "_helper")

        // A row inside it is in it too.
        XCTAssertTrue(store.selectInstruction(store.visibleInstructions[1]))
        XCTAssertEqual(store.currentFunctionName, "_helper")

        // A function without a name is `sub_` and its start.
        _ = await store.selectFunction(.next)
        XCTAssertEqual(store.currentFunctionName, "sub_1000004a0")

        _ = await store.selectFunction(.next)
        XCTAssertEqual(store.currentFunctionName, "_main")
        XCTAssertEqual(DamselFormat.workbenchWindowSubtitle(function: store.currentFunctionName), "_main")
    }

    // MARK: - Commands

    func testCommandsAreInTheNavigateMenuWithShortcutsMacOSLeavesToTheApp() {
        let next = DamselCommandRegistry.descriptor(for: .nextFunction)
        XCTAssertEqual(DamselCommandID.nextFunction.rawValue, "navigation.next_function")
        XCTAssertEqual(next.title, "Next Function")
        XCTAssertEqual(next.menuPath, ["Navigate"])
        XCTAssertEqual(next.shortcut, DamselCommandShortcut("\u{F701}", modifiers: [.control, .command]))
        XCTAssertEqual(next.shortcut?.displayText, "Ctrl-Cmd-Down Arrow")

        let previous = DamselCommandRegistry.descriptor(for: .previousFunction)
        XCTAssertEqual(DamselCommandID.previousFunction.rawValue, "navigation.previous_function")
        XCTAssertEqual(previous.title, "Previous Function")
        XCTAssertEqual(previous.menuPath, ["Navigate"])
        XCTAssertEqual(previous.shortcut, DamselCommandShortcut("\u{F700}", modifiers: [.control, .command]))
        XCTAssertEqual(previous.shortcut?.displayText, "Ctrl-Cmd-Up Arrow")
    }

    /// Control with the arrow keys alone belongs to Mission Control and to
    /// the windows of the app, so the shortcut has Command too. The
    /// keymap finds no conflict with the system or with another command.
    func testShortcutsHaveNoConflict() {
        let keymap = Keymap()
        for id in [DamselCommandID.nextFunction, .previousFunction] {
            guard let key = DamselCommandRegistry.descriptor(for: id).shortcut else {
                return XCTFail("\(id.rawValue) has no shortcut")
            }
            XCTAssertNil(KeymapRules.conflict(for: key), id.rawValue)
            XCTAssertNil(keymap.conflict(for: key, assigningTo: id), id.rawValue)
            XCTAssertEqual(
                DamselCommandRegistry.all.filter { $0.shortcut == key }.map(\.id),
                [id],
                "no other command has the shortcut"
            )
            XCTAssertNotEqual(key.keyEquivalent, "\r", "a plain Return is never a menu key")
        }
        XCTAssertEqual(
            KeymapRules.conflict(for: DamselCommandShortcut("\u{F701}", modifiers: [.control])),
            .systemReserved("shows the windows of the app")
        )
        XCTAssertEqual(
            KeymapRules.conflict(for: DamselCommandShortcut("\u{F700}", modifiers: [.control])),
            .systemReserved("opens Mission Control")
        )
    }

    // MARK: - The palette

    func testPaletteFindsTheCommandsAndTheOthersAreFoundAsBefore() {
        let alwaysEnabled: (DamselCommandID) -> DamselCommandAvailability = { _ in .enabled }
        func found(_ query: String) -> [DamselCommandID] {
            DamselCommandPalette.results(matching: query, availability: alwaysEnabled).map(\.id)
        }

        XCTAssertEqual(found("next function"), [.nextFunction])
        XCTAssertEqual(found("previous function"), [.previousFunction])
        // The titles tie, so they come in the order of their titles.
        XCTAssertEqual(found("function"), [.exportFunctionListing, .nextFunction, .previousFunction, .renameFunction])
        XCTAssertTrue(found("next").contains(.nextFunction))
        XCTAssertTrue(found("previous").contains(.previousFunction))

        // The words of the other commands do not find the new ones.
        XCTAssertEqual(found("next reference"), [.nextReference])
        XCTAssertEqual(found("previous reference"), [.previousReference])
        XCTAssertEqual(found("reference"), [.showReferences, .nextReference, .previousReference])
        XCTAssertEqual(found("rename function"), [.renameFunction])
        XCTAssertEqual(found("rename"), [.renameBookmark, .renameFunction])
        let added: Set<DamselCommandID> = [.nextFunction, .previousFunction]
        let others = [
            "diag", "app show", "copy", "copy selected", "back", "route", "loop", "disassembly", "split",
            "listing", "pseudo", "label", "symbol", "comment", "undo", "redo", "references", "references to",
            "project", "open", "bookmark", "boo", "mark", "toggle", "selection", "layer", "go to block",
            "hex", "navigator", "list", "strings", "xrefs", "callers", "callees", "call", "find",
            "successor", "predecessor", "follow the selection", "toggle bookmark", "hex bytes", "c array",
        ]
        for query in others {
            XCTAssertTrue(Set(found(query)).isDisjoint(with: added), query)
        }
    }

    func testReturnOnTheWordsOfACommandRunsIt() {
        let alwaysEnabled: (DamselCommandID) -> DamselCommandAvailability = { _ in .enabled }

        for (query, command) in [
            ("next function", DamselCommandID.nextFunction),
            ("previous function", .previousFunction),
        ] {
            let entries = DamselCommandPalette.entries(
                matching: query,
                recentRoutes: [],
                sections: [],
                instructions: [],
                analysis: nil,
                availability: alwaysEnabled
            )
            XCTAssertEqual(entries.map(\.id), ["command:\(command.rawValue)"], query)
            XCTAssertEqual(DamselCommandPalette.defaultEntry(matching: query, in: entries)?.commandID, command, query)
        }
    }

    // MARK: - Fixtures

    /// A store with the sample project open, and the stand-in client of
    /// that project. Its listing starts at the start of `_helper`.
    @MainActor
    private func openedStore() async throws -> (WorkbenchStore, StepClient) {
        let client = StepClient(projectId: stepProjectPath, functions: stepFunctions())
        let store = WorkbenchStore(
            serverProcess: StepServer(),
            client: nil,
            makeServerProcess: { StepServer() },
            makeClient: { _ in client }
        )
        await store.openProject(URL(fileURLWithPath: stepProjectPath))
        XCTAssertEqual(store.project?.id, stepProjectPath)
        XCTAssertNil(store.bannerMessage)
        return (store, client)
    }
}

// MARK: - Stand-ins

private let stepProjectPath = "/damsel-tests/projects/steps.damsel"

/// The functions of the sample project, in address order.
private func stepFunctions() -> [ProjectFunction] {
    [
        ProjectFunction(address: 0x100000000, name: "__mh_execute_header"),
        ProjectFunction(address: 0x100000460, name: "_helper"),
        ProjectFunction(address: 0x1000004a0, name: nil),
        ProjectFunction(address: 0x1000004b8, name: "_main"),
    ]
}

private func stepImage() -> ImageUploadResponse {
    ImageUploadResponse(
        imageId: "1",
        fileName: "sample",
        architecture: "arm64",
        entryPoint: 0x1000004b8,
        sections: [
            SectionSummary(
                name: "__TEXT:__text",
                shortName: "__text",
                segmentName: "__TEXT",
                address: 0x100000460,
                size: 0x70,
                executable: true
            ),
        ],
        defaultSection: "__TEXT:__text"
    )
}

/// Waits until `condition` holds, for about two seconds at most.
private func stepWaitUntil(_ condition: @MainActor () async -> Bool) async -> Bool {
    for _ in 0..<2000 {
        if await condition() {
            return true
        }
        try? await Task.sleep(nanoseconds: 1_000_000)
    }
    return await condition()
}

/// A server that starts at once.
private final class StepServer: DamselServerStarting, @unchecked Sendable {
    private let url = URL(string: "http://127.0.0.1:33500/")!

    func start() async throws -> URL {
        url
    }

    func start(project: URL?) async throws -> URL {
        url
    }

    func stop() {}
}

/// Answers as the server of one project does, for the routes the steps
/// use. A listing decodes the three rows of `_helper`, or the one row of
/// an address. Every functions request is kept.
private actor StepClient: WorkbenchAPIClient {
    private let projectId: String?
    private let functions: [ProjectFunction]
    private var failure: DamselClientError?
    private var holdsNextFunctions = false
    private var heldFunctions = false
    private var waitingFunctions = 0
    private(set) var functionRequests: [ProjectFunctionsQuery] = []

    init(projectId: String?, functions: [ProjectFunction]) {
        self.projectId = projectId
        self.functions = functions
    }

    /// The next functions request reads the functions and then waits
    /// with its answer until `releaseFunctions`.
    func holdNextFunctions() {
        holdsNextFunctions = true
    }

    func releaseFunctions() {
        heldFunctions = false
    }

    var isFunctionsWaiting: Bool {
        waitingFunctions > 0
    }

    /// The functions requests from now on fail with `error`, until this
    /// is called with nil.
    func failFunctions(with error: DamselClientError?) {
        failure = error
    }

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        stepImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        let rows: [UInt64]
        if payload.target.kind == .address,
           let address = AddressValue(text: payload.target.value)?.rawValue {
            rows = [address]
        } else {
            rows = [0x100000460, 0x100000464, 0x100000468]
        }
        let instructions = rows
            .map { address in
                "{\"address\": \(address), \"opcode\": 3573751839, \"mnemonic\": \"nop\", "
                    + "\"rendered\": \"nop\", \"references\": []}"
            }
            .joined(separator: ",")
        let json = """
        {
          "target": "\(payload.target.value)",
          "start_address": \(rows[0]),
          "end_address": \(rows[rows.count - 1] + 4),
          "instruction_count": \(rows.count),
          "stop_reason": "limit",
          "instructions": [\(instructions)]
        }
        """
        return try JSONDecoder().decode(DisassemblyResponse.self, from: Data(json.utf8))
    }

    func serverSession() async throws -> SessionResponse {
        guard let projectId else {
            return SessionResponse(project: nil)
        }
        return SessionResponse(
            project: ProjectSession(id: projectId, name: "sample", sources: [], image: stepImage())
        )
    }

    func projectFunctions(projectId: String, query: ProjectFunctionsQuery) async throws -> [ProjectFunction] {
        functionRequests.append(query)
        if let failure {
            throw failure
        }
        guard projectId == self.projectId else {
            throw DamselClientError.httpStatus(
                404,
                DamselAPIErrorResponse(code: "project_not_found", message: "no analysed project with this id", details: nil)
            )
        }
        var answer = functions
        if let from = query.from {
            // The window starts at the function that holds `from`.
            let first = functions.map(\.address).filter { $0 <= from }.max() ?? from
            answer = answer.filter { $0.address >= first }
        }
        if holdsNextFunctions {
            holdsNextFunctions = false
            heldFunctions = true
            waitingFunctions += 1
            defer { waitingFunctions -= 1 }
            var polls = 0
            while heldFunctions, polls < 5000 {
                polls += 1
                try await Task.sleep(nanoseconds: 1_000_000)
            }
        }
        return Array(answer.prefix(query.limit))
    }
}

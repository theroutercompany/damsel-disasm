import Foundation
import XCTest
@testable import DamselAppCore

/// The command palette goes to a name, or to a name or an address and an
/// offset, through the resolve route of the open project (issue 432).
final class PaletteGoToTests: XCTestCase {
    private static let helper: UInt64 = 0x100000460
    private static let main: UInt64 = 0x1000004b8
    private static let mainPlus8: UInt64 = 0x1000004c0

    override func tearDown() {
        GoToURLProtocol.handler = nil
        super.tearDown()
    }

    // MARK: - The answer of the server

    func testResolutionAnswerDecodes() throws {
        let full = try JSONDecoder().decode(ProjectResolution.self, from: Data(goToMainAnswerJSON.utf8))
        XCTAssertEqual(
            full,
            ProjectResolution(
                address: Self.mainPlus8,
                function: ProjectResolveFunction(address: Self.main, name: "_main", rename: nil, offset: 8),
                segment: "__TEXT",
                section: "__TEXT:__text"
            )
        )

        let renamed = try JSONDecoder().decode(
            ProjectResolution.self,
            from: Data(
                (#"{"address":"0x1000004c0","function":{"address":"0x1000004b8","name":"_main","#
                    + #""rename":"_entry","offset":"0x8"},"segment":"__TEXT","section":"__TEXT:__text"}"#).utf8
            )
        )
        XCTAssertEqual(renamed.function?.rename, "_entry")
        XCTAssertEqual(renamed.function?.name, "_main")

        // An address in a segment but in no function and no section.
        let empty = try JSONDecoder().decode(
            ProjectResolution.self,
            from: Data(#"{"address":"0x10","function":null,"segment":"load","section":null}"#.utf8)
        )
        XCTAssertEqual(empty, ProjectResolution(address: 0x10, function: nil, segment: "load", section: nil))

        // A function that no symbol names, and a high address that
        // arrives as an exact hex string.
        let unnamed = try JSONDecoder().decode(
            ProjectResolution.self,
            from: Data(
                (#"{"address":"0xfffffff007004004","function":{"address":"0xfffffff007004000","#
                    + #""name":null,"rename":null,"offset":"0x4"},"segment":null,"section":null}"#).utf8
            )
        )
        XCTAssertEqual(unnamed.address, 0xffff_fff0_0700_4004)
        XCTAssertEqual(
            unnamed.function,
            ProjectResolveFunction(address: 0xffff_fff0_0700_4000, name: nil, rename: nil, offset: 4)
        )
        XCTAssertNil(unnamed.segment)
        XCTAssertNil(unnamed.section)
    }

    // MARK: - Request of the client

    func testResolvePathEncodesTheExpressionInFull() throws {
        XCTAssertEqual(
            try DamselAPIClient.projectResolvePath(projectId: goToProjectPath, expr: "a+0x10"),
            "api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel/resolve?expr=a%2B0x10"
        )
        XCTAssertEqual(
            try DamselAPIClient.projectResolvePath(projectId: goToProjectPath, expr: "_main"),
            "api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel/resolve?expr=_main"
        )
        // A name can hold spaces, brackets, `&` and `#`.
        XCTAssertEqual(
            try DamselAPIClient.projectResolvePath(projectId: goToProjectPath, expr: "-[Foo bar]+4"),
            "api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel/resolve?expr=-%5BFoo%20bar%5D%2B4"
        )
        XCTAssertEqual(
            try DamselAPIClient.projectResolvePath(projectId: "/work/my project/a+b.damsel", expr: "x&y#1-2"),
            "api/projects/%2Fwork%2Fmy%20project%2Fa%2Bb.damsel/resolve?expr=x%26y%231-2"
        )
        XCTAssertThrowsError(try DamselAPIClient.projectResolvePath(projectId: "", expr: "_main")) { error in
            XCTAssertEqual(error as? DamselClientError, .invalidURL("project id"))
        }
    }

    func testClientAsksTheResolveRoute() async throws {
        var captured: [CapturedGoToRequest] = []
        GoToURLProtocol.handler = { request in
            let url = try XCTUnwrap(request.url)
            captured.append(
                CapturedGoToRequest(
                    method: request.httpMethod ?? "missing method",
                    url: url.absoluteString,
                    token: request.value(forHTTPHeaderField: "X-Damsel-Token")
                )
            )
            let response = HTTPURLResponse(
                url: url,
                statusCode: 200,
                httpVersion: nil,
                headerFields: ["Content-Type": "application/json"]
            )
            return (try XCTUnwrap(response), Data(goToMainAnswerJSON.utf8))
        }
        let printedLine = "UI available at http://127.0.0.1:31337/#token=0a1b2c3d\n"
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(DamselServerProcess.parseReadyURL(from: printedLine)),
            session: Self.stubbedSession()
        )

        let resolved = try await client.projectResolve(projectId: goToProjectPath, expr: "_main+0x8")

        XCTAssertEqual(resolved.address, Self.mainPlus8)
        XCTAssertEqual(resolved.function?.name, "_main")
        XCTAssertEqual(captured.map(\.method), ["GET"])
        XCTAssertEqual(
            captured.map(\.url),
            [
                "http://127.0.0.1:31337/api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel"
                    + "/resolve?expr=_main%2B0x8",
            ]
        )
        XCTAssertEqual(captured.map(\.token), ["0a1b2c3d"])
    }

    func testClientReportsEachRefusalOfTheRoute() async throws {
        var status = 400
        var body = ""
        GoToURLProtocol.handler = { request in
            let response = HTTPURLResponse(
                url: try XCTUnwrap(request.url),
                statusCode: status,
                httpVersion: nil,
                headerFields: ["Content-Type": "application/json"]
            )
            return (try XCTUnwrap(response), Data(body.utf8))
        }
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(URL(string: "http://127.0.0.1:31337/")),
            session: Self.stubbedSession()
        )

        let refusals: [(Int, String, String)] = [
            (400, "invalid_args", "`expr` takes one offset"),
            (400, "invalid_args", "`expr` leaves the 64-bit address space"),
            (400, "ambiguous_function", "the name is at 2 addresses; pass one of them"),
            (404, "symbol_not_found", "the project has no such name"),
            (404, "address_unmapped", "0x10 is not inside any segment"),
            (404, "project_not_found", "no analysed project with this id"),
        ]
        for (code, name, message) in refusals {
            status = code
            let details = name == "ambiguous_function" ? #""0x1000, 0x2000""# : "null"
            body = #"{"code":"\#(name)","message":"\#(message)","details":\#(details)}"#
            do {
                _ = try await client.projectResolve(projectId: goToProjectPath, expr: "_main+4")
                XCTFail("A refused request must throw: \(name)")
            } catch let error as DamselClientError {
                guard case let .httpStatus(got, answer) = error else {
                    return XCTFail("unexpected error \(error)")
                }
                XCTAssertEqual(got, code, name)
                XCTAssertEqual(answer?.code, name)
                XCTAssertEqual(answer?.message, message)
            }
        }
    }

    // MARK: - Which queries are asked

    func testPlainNamesAndOffsetsAreAsked() throws {
        func asked(_ query: String) -> DamselGoToQuery? {
            DamselCommandPalette.goToQuery(query)
        }

        XCTAssertEqual(asked("_main"), DamselGoToQuery(expression: "_main", hasOffset: false))
        XCTAssertEqual(asked("  _main  "), DamselGoToQuery(expression: "_main", hasOffset: false))
        XCTAssertEqual(asked("_main+0x10"), DamselGoToQuery(expression: "_main+0x10", hasOffset: true))
        XCTAssertEqual(asked("_main - 8"), DamselGoToQuery(expression: "_main - 8", hasOffset: true))
        XCTAssertEqual(asked("a-4"), DamselGoToQuery(expression: "a-4", hasOffset: true))
        XCTAssertEqual(asked("0x1000+0x10"), DamselGoToQuery(expression: "0x1000+0x10", hasOffset: true))
        XCTAssertEqual(asked("4096-1"), DamselGoToQuery(expression: "4096-1", hasOffset: true))
        // A palette address with an offset: the `@` is not part of the
        // expression.
        XCTAssertEqual(asked("@0x1000+4"), DamselGoToQuery(expression: "0x1000+4", hasOffset: true))

        // A `+` or `-` that is not followed by a number is part of a name.
        XCTAssertEqual(asked("_main+"), DamselGoToQuery(expression: "_main+", hasOffset: false))
        XCTAssertEqual(asked("operator+"), DamselGoToQuery(expression: "operator+", hasOffset: false))
        XCTAssertEqual(asked("-[Foo bar]"), DamselGoToQuery(expression: "-[Foo bar]", hasOffset: false))
        XCTAssertEqual(asked("foo-bar"), DamselGoToQuery(expression: "foo-bar", hasOffset: false))
        XCTAssertEqual(asked("+4"), DamselGoToQuery(expression: "+4", hasOffset: false))

        // The same eligibility as the symbol search, and no address.
        XCTAssertNil(asked(""))
        XCTAssertNil(asked(" m "))
        XCTAssertNil(asked(":bm"))
        XCTAssertNil(asked(":block 1+2"))
        XCTAssertNil(asked("address:0x1000"))
        XCTAssertNil(asked("0x1000"))
        XCTAssertNil(asked("@0x1000"))
        XCTAssertNil(asked("@4096"))

        // A bare number is a search for a block or an instruction, and
        // never an address in the zero page.
        XCTAssertNil(asked("12"))
        XCTAssertNil(asked("4096"))
        XCTAssertNil(asked("100 200"))

        // `0x` alone is an offset that is still being typed.
        XCTAssertEqual(asked("_main+0x"), DamselGoToQuery(expression: "_main+0x", hasOffset: false))
        XCTAssertEqual(asked("_main+0x8"), DamselGoToQuery(expression: "_main+0x8", hasOffset: true))

        // The route reads at most 1024 bytes.
        XCTAssertNotNil(asked(String(repeating: "a", count: 1024)))
        XCTAssertNil(asked(String(repeating: "a", count: 1025)))
    }

    /// The route reads white space before a number as `+`, so the palette
    /// does too (issue 484).
    func testSpaceBeforeANumberIsAnOffset() {
        func asked(_ query: String) -> DamselGoToQuery? {
            DamselCommandPalette.goToQuery(query)
        }

        XCTAssertEqual(asked("main 4"), DamselGoToQuery(expression: "main 4", hasOffset: true))
        XCTAssertEqual(asked("  main 4  "), DamselGoToQuery(expression: "main 4", hasOffset: true))
        XCTAssertEqual(asked("_main   0x10"), DamselGoToQuery(expression: "_main   0x10", hasOffset: true))
        XCTAssertEqual(asked("_main 4096"), DamselGoToQuery(expression: "_main 4096", hasOffset: true))
        XCTAssertEqual(asked("-[Foo bar] 4"), DamselGoToQuery(expression: "-[Foo bar] 4", hasOffset: true))
        XCTAssertEqual(asked("a-b 4"), DamselGoToQuery(expression: "a-b 4", hasOffset: true))

        // A word after the base is no offset, and `0x` alone is a number
        // that is still being typed.
        XCTAssertEqual(asked("main four"), DamselGoToQuery(expression: "main four", hasOffset: false))
        XCTAssertEqual(asked("-[Foo bar]"), DamselGoToQuery(expression: "-[Foo bar]", hasOffset: false))
        XCTAssertEqual(asked("operator+"), DamselGoToQuery(expression: "operator+", hasOffset: false))
        XCTAssertEqual(asked("main 0x"), DamselGoToQuery(expression: "main 0x", hasOffset: false))

        // Digits and spaces alone are still no query.
        XCTAssertNil(asked("12"))
        XCTAssertNil(asked("12 4"))
        XCTAssertNil(asked("4096"))
        XCTAssertNil(asked("100 200"))
    }

    // MARK: - The row

    func testFoundRowShowsTheAddressTheFunctionAndTheSection() {
        let full = DamselGoToPaletteResult(expression: "_main+0x8", outcome: .found(goToResolution()))
        XCTAssertEqual(full.id, "_main+0x8")
        XCTAssertEqual(full.title, "Go to 0x1000004c0")
        XCTAssertEqual(full.subtitle, "_main+0x8 · __TEXT:__text")
        XCTAssertEqual(full.address, Self.mainPlus8)

        // The rename is the name the project shows.
        let renamed = DamselGoToPaletteResult(
            expression: "_entry+8",
            outcome: .found(goToResolution(function: ProjectResolveFunction(address: Self.main, name: "_main", rename: "_entry", offset: 8)))
        )
        XCTAssertEqual(renamed.subtitle, "_entry+0x8 · __TEXT:__text")

        // No name and no rename: the address of the function.
        let unnamed = DamselGoToPaletteResult(
            expression: "0x1000004b8+8",
            outcome: .found(goToResolution(function: ProjectResolveFunction(address: Self.main, name: nil, rename: nil, offset: 8)))
        )
        XCTAssertEqual(unnamed.subtitle, "0x1000004b8+0x8 · __TEXT:__text")

        // No function: the section only. No section: the function only.
        let noFunction = DamselGoToPaletteResult(expression: "0x1000004c0+0", outcome: .found(goToResolution(function: nil)))
        XCTAssertEqual(noFunction.subtitle, "__TEXT:__text")
        let noSection = DamselGoToPaletteResult(expression: "_main+8", outcome: .found(goToResolution(section: nil)))
        XCTAssertEqual(noSection.subtitle, "_main+0x8")
        let neither = DamselGoToPaletteResult(
            expression: "0x10+0",
            outcome: .found(goToResolution(function: nil, section: nil))
        )
        XCTAssertEqual(neither.subtitle, "No function or section")
    }

    func testRefusedRowShowsTheMessageAndCannotRun() {
        let refused = DamselGoToPaletteResult(expression: "_nope+4", outcome: .refused("the project has no such name"))
        XCTAssertEqual(refused.title, "Go to _nope+4")
        XCTAssertEqual(refused.subtitle, "the project has no such name")
        XCTAssertNil(refused.address)

        let entries = goToEntries(matching: "_nope+4", goTo: refused)
        XCTAssertEqual(entries.map(\.id), ["goto:_nope+4"])
        XCTAssertFalse(entries[0].canRun)
        XCTAssertNil(DamselCommandPalette.defaultEntry(matching: "_nope+4", in: entries))
        var selection = PaletteSelection()
        selection.move(by: 1, in: entries, default: nil)
        XCTAssertNil(selection.selectedID)
        XCTAssertNil(selection.entry(in: entries, default: nil))
    }

    func testFoundRowComesBeforeTheSymbolsAndRunsOnReturn() throws {
        let found = DamselGoToPaletteResult(expression: "_main", outcome: .found(goToResolution()))
        let entries = goToEntries(matching: "_main", symbols: ["_main_helper", "_main"], goTo: found)

        let goToIndex = try XCTUnwrap(entries.firstIndex { $0.id == "goto:_main" })
        let symbolIndex = try XCTUnwrap(entries.firstIndex { $0.id.hasPrefix("symbol:") })
        XCTAssertLessThan(goToIndex, symbolIndex)
        XCTAssertTrue(entries[goToIndex].canRun)
        let defaultEntry = try XCTUnwrap(DamselCommandPalette.defaultEntry(matching: "_main", in: entries))
        XCTAssertEqual(defaultEntry.id, "goto:_main")
        XCTAssertNil(defaultEntry.symbolName)
        XCTAssertNil(defaultEntry.commandID)

        // The symbols stay as they are.
        XCTAssertEqual(
            entries.filter { $0.id.hasPrefix("symbol:") }.map(\.id),
            ["symbol:_main", "symbol:_main_helper"]
        )
    }

    /// A query that names a command still runs that command on Return.
    func testFoundRowDoesNotTakeACommandWord() {
        let found = DamselGoToPaletteResult(expression: "copy", outcome: .found(goToResolution()))
        let without = goToEntries(matching: "copy", goTo: nil)
        let with = goToEntries(matching: "copy", goTo: found)

        XCTAssertTrue(with.contains { $0.id == "goto:copy" })
        XCTAssertFalse(without.contains { $0.id == "goto:copy" })
        let expected = DamselCommandPalette.defaultEntry(matching: "copy", in: without)
        XCTAssertNotNil(expected?.commandID)
        XCTAssertEqual(DamselCommandPalette.defaultEntry(matching: "copy", in: with)?.id, expected?.id)
    }

    /// Without a go-to answer the rows are the rows of before.
    func testNoAnswerLeavesTheRowsAsTheyWere() {
        for query in ["_main", "_main+0x8", "copy", "0x1000", "@0x1000", ":bm"] {
            let plain = DamselCommandPalette.entries(
                matching: query,
                recentRoutes: [],
                sections: [],
                instructions: [],
                analysis: nil
            ) { _ in .enabled }
            XCTAssertEqual(goToEntries(matching: query, goTo: nil).map(\.id), plain.map(\.id), query)
            XCTAssertFalse(plain.contains { $0.id.hasPrefix("goto:") }, query)
        }
    }

    // MARK: - Asking the server

    @MainActor
    func testNameAndOffsetShowsARowAndTheJumpGoesBack() async throws {
        let servers = GoToServers(replies: ["_main+0x8": .answer(goToMainAnswerJSON)])
        let (store, client) = try await openedGoToStore(servers)
        let gate = GoToDelayGate()
        store.paletteGoToDelay = { await gate.wait() }
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)

        store.searchPaletteGoTo("_main+0x8")
        let task = try XCTUnwrap(store.paletteGoToTask)
        try await waitUntil { gate.waitingCount == 1 }
        var expressions = await client.expressions
        XCTAssertEqual(expressions, [], "nothing is sent during the pause")
        XCTAssertNil(store.paletteGoTo(for: "_main+0x8"))

        gate.releaseAll()
        await task.value

        expressions = await client.expressions
        XCTAssertEqual(expressions, ["_main+0x8"])
        let projectIDs = await client.projectIDs
        XCTAssertEqual(projectIDs, [goToProjectPath])
        let result = try XCTUnwrap(store.paletteGoTo(for: "_main+0x8"))
        XCTAssertEqual(result.title, "Go to 0x1000004c0")
        XCTAssertEqual(result.subtitle, "_main+0x8 · __TEXT:__text")
        XCTAssertEqual(store.paletteGoTo(for: " _main+0x8 "), result, "the same text")
        XCTAssertNil(store.paletteGoTo(for: "_main+0x"), "the answer belongs to its own text")
        XCTAssertNil(store.bannerMessage)

        let entries = goToEntries(matching: "_main+0x8", goTo: result)
        let chosen = try XCTUnwrap(DamselCommandPalette.defaultEntry(matching: "_main+0x8", in: entries))
        XCTAssertEqual(chosen.id, "goto:_main+0x8")
        guard case .goTo(let chosenResult) = chosen else {
            return XCTFail("the default row is not the go-to row")
        }

        // The jump of the palette: the address is outside the listing, so
        // it is decoded, and the place it left is a Back entry.
        await store.jump(to: try XCTUnwrap(chosenResult.address))

        XCTAssertEqual(store.selectedInstruction?.address, Self.mainPlus8)
        XCTAssertEqual(store.backAddressRoutes, [Self.helper])
        await store.navigateBack()
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertEqual(store.forwardAddressRoutes, [Self.mainPlus8])
    }

    @MainActor
    func testRenameIsShown() async throws {
        let answer =
            #"{"address":"0x1000004bc","function":{"address":"0x1000004b8","name":"_main","#
            + #""rename":"_entry","offset":"0x4"},"segment":"__TEXT","section":"__TEXT:__text"}"#
        let servers = GoToServers(replies: ["_entry+4": .answer(answer)])
        let (store, _) = try await openedGoToStore(servers)
        let gate = GoToDelayGate()
        store.paletteGoToDelay = { await gate.wait() }

        try await ask("_entry+4", in: store, gate: gate)

        XCTAssertEqual(store.paletteGoTo(for: "_entry+4")?.subtitle, "_entry+0x4 · __TEXT:__text")
        XCTAssertEqual(store.paletteGoTo(for: "_entry+4")?.title, "Go to 0x1000004bc")
    }

    @MainActor
    func testPlainNameResolvesToItsAddress() async throws {
        let answer =
            #"{"address":"0x1000004b8","function":{"address":"0x1000004b8","name":"_main","#
            + #""rename":null,"offset":"0x0"},"segment":"__TEXT","section":"__TEXT:__text"}"#
        let servers = GoToServers(replies: ["_main": .answer(answer)])
        let (store, client) = try await openedGoToStore(servers)
        let gate = GoToDelayGate()
        store.paletteGoToDelay = { await gate.wait() }

        try await ask("_main", in: store, gate: gate)

        let expressions = await client.expressions
        XCTAssertEqual(expressions, ["_main"])
        XCTAssertEqual(store.paletteGoTo(for: "_main")?.address, Self.main)
        XCTAssertEqual(store.paletteGoTo(for: "_main")?.subtitle, "_main+0x0 · __TEXT:__text")
    }

    @MainActor
    func testRefusalOfAnOffsetQueryShowsTheMessageAndMovesNothing() async throws {
        let servers = GoToServers(replies: [
            "nosuchname+4": .refused(404, "symbol_not_found", "the project has no such name"),
        ])
        let (store, _) = try await openedGoToStore(servers)
        let gate = GoToDelayGate()
        store.paletteGoToDelay = { await gate.wait() }

        try await ask("nosuchname+4", in: store, gate: gate)

        let result = try XCTUnwrap(store.paletteGoTo(for: "nosuchname+4"))
        XCTAssertEqual(result.outcome, .refused("the project has no such name"))
        XCTAssertEqual(result.title, "Go to nosuchname+4")
        XCTAssertEqual(result.subtitle, "the project has no such name")
        let entries = goToEntries(matching: "nosuchname+4", goTo: result)
        XCTAssertEqual(entries.map(\.id), ["goto:nosuchname+4"])
        XCTAssertFalse(entries[0].canRun)
        XCTAssertNil(DamselCommandPalette.defaultEntry(matching: "nosuchname+4", in: entries))
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertNil(store.bannerMessage)
    }

    @MainActor
    func testRefusalOfAPlainWordAddsNoRow() async throws {
        let servers = GoToServers(replies: [
            "nosuchword": .refused(404, "symbol_not_found", "the project has no such name"),
            "twice": .refused(400, "ambiguous_function", "the name is at 2 addresses; pass one of them"),
        ])
        let (store, client) = try await openedGoToStore(servers)
        let gate = GoToDelayGate()
        store.paletteGoToDelay = { await gate.wait() }

        try await ask("nosuchword", in: store, gate: gate)
        try await ask("twice", in: store, gate: gate)

        let expressions = await client.expressions
        XCTAssertEqual(expressions, ["nosuchword", "twice"], "both were asked")
        XCTAssertNil(store.paletteGoTo(for: "nosuchword"))
        XCTAssertNil(store.paletteGoTo(for: "twice"))
        XCTAssertNil(store.bannerMessage)
    }

    @MainActor
    func testFailedTransportAddsNoRow() async throws {
        let servers = GoToServers(replies: ["flaky+4": .transport, "flaky": .transport])
        let (store, client) = try await openedGoToStore(servers)
        let gate = GoToDelayGate()
        store.paletteGoToDelay = { await gate.wait() }

        try await ask("flaky+4", in: store, gate: gate)
        try await ask("flaky", in: store, gate: gate)

        let expressions = await client.expressions
        XCTAssertEqual(expressions, ["flaky+4", "flaky"])
        XCTAssertNil(store.paletteGoTo(for: "flaky+4"))
        XCTAssertNil(store.paletteGoTo(for: "flaky"))
        XCTAssertNil(store.bannerMessage)
    }

    @MainActor
    func testBurstOfTypingSendsOneRequest() async throws {
        let servers = GoToServers(replies: ["_main+0x8": .answer(goToMainAnswerJSON)])
        let (store, client) = try await openedGoToStore(servers)
        let gate = GoToDelayGate()
        store.paletteGoToDelay = { await gate.wait() }

        store.searchPaletteGoTo("_m")
        store.searchPaletteGoTo("_main")
        store.searchPaletteGoTo("_main+0x8")
        let task = try XCTUnwrap(store.paletteGoToTask)
        try await waitUntil { gate.waitingCount == 1 }
        gate.releaseAll()
        await task.value

        let expressions = await client.expressions
        XCTAssertEqual(expressions, ["_main+0x8"])
        XCTAssertEqual(gate.waitingCount, 0)
        XCTAssertNotNil(store.paletteGoTo(for: "_main+0x8"))
    }

    @MainActor
    func testAddressesAndShortTextAreNotAsked() async throws {
        let servers = GoToServers(replies: [:])
        let (store, client) = try await openedGoToStore(servers)
        let gate = GoToDelayGate()
        store.paletteGoToDelay = { await gate.wait() }

        for query in ["", "m", "0x100000460", "@0x100000460", "@4096", ":bm", "address:0x100000460"] {
            store.searchPaletteGoTo(query)
            XCTAssertNil(store.paletteGoToTask, query)
        }
        XCTAssertEqual(gate.waitingCount, 0)
        let expressions = await client.expressions
        XCTAssertEqual(expressions, [])
    }

    @MainActor
    func testWithoutAProjectNothingIsAsked() async throws {
        let client = GoToClient(projectId: nil, replies: ["_main+0x8": .answer(goToMainAnswerJSON)], holding: [])
        let store = WorkbenchStore(client: client, loadedImage: goToImage())
        let gate = GoToDelayGate()
        store.paletteGoToDelay = { await gate.wait() }
        XCTAssertNil(store.project)

        store.searchPaletteGoTo("_main+0x8")
        store.searchPaletteGoTo("_main")

        XCTAssertNil(store.paletteGoToTask)
        XCTAssertEqual(gate.waitingCount, 0)
        let expressions = await client.expressions
        XCTAssertEqual(expressions, [])
        XCTAssertNil(store.paletteGoTo(for: "_main+0x8"))

        // No binary at all.
        let empty = WorkbenchStore(client: client)
        empty.paletteGoToDelay = { await gate.wait() }
        empty.searchPaletteGoTo("_main+0x8")
        XCTAssertNil(empty.paletteGoToTask)
    }

    // MARK: - Stale answers

    @MainActor
    func testAnswerForOlderTextIsDropped() async throws {
        let servers = GoToServers(
            replies: ["_main+0x4": .answer(goToMainAnswerJSON), "_main+0x8": .answer(goToMainAnswerJSON)],
            holding: ["_main+0x4"]
        )
        let (store, client) = try await openedGoToStore(servers)
        let gate = GoToDelayGate()
        store.paletteGoToDelay = { await gate.wait() }

        store.searchPaletteGoTo("_main+0x4")
        let older = try XCTUnwrap(store.paletteGoToTask)
        try await waitUntil { gate.waitingCount == 1 }
        gate.releaseAll()
        try await waitUntilAsync { await client.isHolding("_main+0x4") }

        store.searchPaletteGoTo("_main+0x8")
        let newer = try XCTUnwrap(store.paletteGoToTask)
        try await waitUntil { gate.waitingCount == 1 }
        gate.releaseAll()
        await newer.value
        XCTAssertNotNil(store.paletteGoTo(for: "_main+0x8"))

        // The server answers the older text last.
        await client.release("_main+0x4")
        await older.value

        let expressions = await client.expressions
        XCTAssertEqual(expressions, ["_main+0x4", "_main+0x8"])
        XCTAssertNil(store.paletteGoTo(for: "_main+0x4"), "the older answer is dropped")
        XCTAssertNotNil(store.paletteGoTo(for: "_main+0x8"), "the newer answer stays")
    }

    @MainActor
    func testAnswerAfterThePaletteClosedIsDropped() async throws {
        let servers = GoToServers(replies: ["_main+0x8": .answer(goToMainAnswerJSON)], holding: ["_main+0x8"])
        let (store, client) = try await openedGoToStore(servers)
        let gate = GoToDelayGate()
        store.paletteGoToDelay = { await gate.wait() }

        store.searchPaletteGoTo("_main+0x8")
        let task = try XCTUnwrap(store.paletteGoToTask)
        try await waitUntil { gate.waitingCount == 1 }
        gate.releaseAll()
        try await waitUntilAsync { await client.isHolding("_main+0x8") }

        store.endPaletteSymbolSearch()
        XCTAssertNil(store.paletteGoToTask)
        await client.release("_main+0x8")
        await task.value

        XCTAssertNil(store.paletteGoTo(for: "_main+0x8"))
    }

    @MainActor
    func testClosingThePaletteForgetsTheAnswer() async throws {
        let servers = GoToServers(replies: ["_main+0x8": .answer(goToMainAnswerJSON)])
        let (store, _) = try await openedGoToStore(servers)
        let gate = GoToDelayGate()
        store.paletteGoToDelay = { await gate.wait() }

        try await ask("_main+0x8", in: store, gate: gate)
        XCTAssertNotNil(store.paletteGoTo(for: "_main+0x8"))

        store.endPaletteSymbolSearch()

        XCTAssertNil(store.paletteGoTo(for: "_main+0x8"))
    }

    @MainActor
    func testAnswerForAnotherProjectIsDropped() async throws {
        let servers = GoToServers(replies: ["_main+0x8": .answer(goToMainAnswerJSON)], holding: ["_main+0x8"])
        let (store, client) = try await openedGoToStore(servers)
        let gate = GoToDelayGate()
        store.paletteGoToDelay = { await gate.wait() }

        store.searchPaletteGoTo("_main+0x8")
        let task = try XCTUnwrap(store.paletteGoToTask)
        try await waitUntil { gate.waitingCount == 1 }
        gate.releaseAll()
        try await waitUntilAsync { await client.isHolding("_main+0x8") }

        await store.openProject(URL(fileURLWithPath: otherGoToProjectPath))
        XCTAssertEqual(store.project?.id, otherGoToProjectPath)
        await client.release("_main+0x8")
        await task.value

        XCTAssertNil(store.paletteGoTo(for: "_main+0x8"))
        XCTAssertNil(store.paletteGoToTask)
    }

    // MARK: - Fixtures

    private static func stubbedSession() -> URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [GoToURLProtocol.self]
        return URLSession(configuration: configuration)
    }

    /// A store with the project at `path` open, and the stand-in client
    /// of that project.
    @MainActor
    private func openedGoToStore(
        _ servers: GoToServers,
        project path: String = goToProjectPath
    ) async throws -> (WorkbenchStore, GoToClient) {
        let store = WorkbenchStore(
            serverProcess: servers.makeServer(),
            client: nil,
            makeServerProcess: { servers.makeServer() },
            makeClient: { servers.makeClient(for: $0) }
        )
        await store.openProject(URL(fileURLWithPath: path))
        XCTAssertEqual(store.project?.id, path)
        XCTAssertNil(store.bannerMessage)
        return (store, try XCTUnwrap(servers.client(ofProject: path)))
    }

    /// Types `query`, ends the pause and waits for the answer.
    @MainActor
    private func ask(_ query: String, in store: WorkbenchStore, gate: GoToDelayGate) async throws {
        store.searchPaletteGoTo(query)
        let task = try XCTUnwrap(store.paletteGoToTask)
        try await waitUntil { gate.waitingCount == 1 }
        gate.releaseAll()
        await task.value
    }

    private func goToEntries(
        matching query: String,
        symbols: [String] = [],
        goTo: DamselGoToPaletteResult?
    ) -> [DamselPaletteEntry] {
        DamselCommandPalette.entries(
            matching: query,
            recentRoutes: [],
            sections: [],
            instructions: [],
            analysis: nil,
            basicBlocks: [],
            symbols: symbols,
            goTo: goTo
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

// MARK: - Sample answers

private let goToProjectPath = "/damsel-tests/projects/sample.damsel"
private let otherGoToProjectPath = "/damsel-tests/projects/other.damsel"

/// `GET /api/projects/{id}/resolve?expr=_main%2B0x8`.
private let goToMainAnswerJSON =
    #"{"address":"0x1000004c0","function":{"address":"0x1000004b8","name":"_main","rename":null,"#
    + #""offset":"0x8"},"segment":"__TEXT","section":"__TEXT:__text"}"#

private func goToResolution(
    function: ProjectResolveFunction? = ProjectResolveFunction(
        address: 0x1000004b8,
        name: "_main",
        rename: nil,
        offset: 8
    ),
    section: String? = "__TEXT:__text"
) -> ProjectResolution {
    ProjectResolution(address: 0x1000004c0, function: function, segment: "__TEXT", section: section)
}

private func goToImage() -> ImageUploadResponse {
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

// MARK: - Stand-ins

/// Waits that end only when the test says so: the pause in the typing,
/// without real time.
@MainActor
private final class GoToDelayGate {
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

/// What the stand-in server answers for one expression.
private enum GoToReply: Sendable {
    /// The JSON of a 200 answer.
    case answer(String)
    /// A refusal: status, code and message.
    case refused(Int, String, String)
    /// A failure before any answer.
    case transport
}

private final class GoToServer: DamselServerStarting, @unchecked Sendable {
    let url: URL
    private let lock = NSLock()
    private var projects: [String?] = []

    init(url: URL) {
        self.url = url
    }

    var startedProjects: [String?] {
        lock.withLock { projects }
    }

    func start() async throws -> URL {
        try await start(project: nil)
    }

    func start(project: URL?) async throws -> URL {
        let path = project?.path
        lock.withLock { projects.append(path) }
        return url
    }

    func stop() {}
}

private final class GoToServers {
    private let replies: [String: GoToReply]
    private let holding: Set<String>
    private(set) var servers: [GoToServer] = []
    private var clients: [String: GoToClient] = [:]

    init(replies: [String: GoToReply], holding: Set<String> = []) {
        self.replies = replies
        self.holding = holding
    }

    func makeServer() -> GoToServer {
        let url = URL(string: "http://127.0.0.1:\(34_000 + servers.count)/")!
        let server = GoToServer(url: url)
        servers.append(server)
        return server
    }

    func makeClient(for url: URL) -> GoToClient {
        var bound: String?
        if let server = servers.first(where: { $0.url == url }), let last = server.startedProjects.last {
            bound = last
        }
        let client = GoToClient(projectId: bound, replies: replies, holding: holding)
        clients[bound ?? ""] = client
        return client
    }

    func client(ofProject path: String) -> GoToClient? {
        clients[path]
    }
}

/// Answers the resolve route from `replies` and keeps the requests. A
/// held expression waits until it is released, also when its task is
/// cancelled, as a server that answers late. A listing decodes to three
/// rows from 0x100000460, an address to the one row at it.
private actor GoToClient: WorkbenchAPIClient {
    private(set) var expressions: [String] = []
    private(set) var projectIDs: [String] = []
    private let projectId: String?
    private let replies: [String: GoToReply]
    private var held: Set<String>
    private var waiting: [String: CheckedContinuation<Void, Never>] = [:]

    init(projectId: String?, replies: [String: GoToReply], holding: Set<String>) {
        self.projectId = projectId
        self.replies = replies
        held = holding
    }

    func isHolding(_ expression: String) -> Bool {
        waiting[expression] != nil
    }

    func release(_ expression: String) {
        held.remove(expression)
        waiting.removeValue(forKey: expression)?.resume()
    }

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        goToImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        var rows: [UInt64] = [0x100000460, 0x100000464, 0x100000468]
        if payload.target.kind == .address, let address = AddressValue(text: payload.target.value)?.rawValue {
            rows = [address]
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
            project: ProjectSession(id: projectId, name: "sample", sources: [], image: goToImage())
        )
    }

    func projectFunctions(projectId: String, query: ProjectFunctionsQuery) async throws -> [ProjectFunction] {
        []
    }

    func projectResolve(projectId: String, expr: String) async throws -> ProjectResolution {
        expressions.append(expr)
        projectIDs.append(projectId)
        if held.contains(expr) {
            await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
                waiting[expr] = continuation
            }
        }
        guard projectId == self.projectId else {
            throw goToRefusal(404, "project_not_found", "no analysed project with this id")
        }
        switch replies[expr] {
        case .answer(let json)?:
            return try JSONDecoder().decode(ProjectResolution.self, from: Data(json.utf8))
        case .refused(let status, let code, let message)?:
            throw goToRefusal(status, code, message)
        case .transport?, nil:
            throw DamselClientError.invalidResponse
        }
    }
}

/// What the server answers when it refuses a request.
private func goToRefusal(_ status: Int, _ code: String, _ message: String) -> DamselClientError {
    .httpStatus(status, DamselAPIErrorResponse(code: code, message: message, details: nil))
}

/// One request as the stand-in URL protocol saw it.
private struct CapturedGoToRequest {
    let method: String
    let url: String
    let token: String?
}

private final class GoToURLProtocol: URLProtocol {
    static var handler: ((URLRequest) throws -> (HTTPURLResponse, Data))?

    override class func canInit(with request: URLRequest) -> Bool {
        true
    }

    override class func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        guard let handler = Self.handler else {
            client?.urlProtocol(self, didFailWithError: URLError(.badServerResponse))
            return
        }

        do {
            let (response, data) = try handler(request)
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: data)
            client?.urlProtocolDidFinishLoading(self)
        } catch {
            client?.urlProtocol(self, didFailWithError: error)
        }
    }

    override func stopLoading() {}
}

import Foundation
import XCTest
@testable import DamselAppCore

/// The Calls panel of an open project (issue 402): the answer of the
/// callgraph route, the request of the client, the rules of the lists,
/// the store flow against a stand-in server, and the commands.
final class CallsPanelTests: XCTestCase {
    private static let helper: UInt64 = 0x100000460
    private static let middle: UInt64 = 0x100000464
    private static let other: UInt64 = 0x100000468
    /// A caller of the helper.
    private static let mainCaller: UInt64 = 0x100000900

    private static let needsProject =
        "Open an analysed project first. Calls are read from a project."
    private static let refusedFunction = "function_not_found: no function starts at 0x100000460"

    override func tearDown() {
        CallsURLProtocol.handler = nil
        super.tearDown()
    }

    // MARK: - Answer of the server

    func testCallgraphAnswer() throws {
        let answer = try JSONDecoder().decode(ProjectCallsResponse.self, from: Data(callgraphPageJSON.utf8))

        XCTAssertEqual(
            answer,
            ProjectCallsResponse(
                function: ProjectCallFunction(address: 0x10000, name: "walk"),
                direction: .callees,
                edges: [
                    ProjectCallEdge(address: 0x10012, name: "leaf", calls: 2, sites: [0x10005, 0x1000a]),
                    // A function without a name, at an address above 2^53
                    // that arrives as an exact hex string.
                    ProjectCallEdge(
                        address: 0xffff_fff0_0700_4000,
                        name: nil,
                        calls: 1,
                        sites: [0xffff_fff0_0700_4010]
                    ),
                ],
                count: 2,
                total: 3,
                next: 0xffff_fff0_0700_4000,
                unresolved: 1
            )
        )

        let last = try JSONDecoder().decode(
            ProjectCallsResponse.self,
            from: Data(
                #"{"function":{"address":"0x10000","name":null},"dir":"callers","edges":[],"count":0,"total":0,"next":null,"unresolved":0}"#
                    .utf8
            )
        )
        XCTAssertEqual(
            last,
            ProjectCallsResponse(
                function: ProjectCallFunction(address: 0x10000, name: nil),
                direction: .callers,
                edges: [],
                count: 0,
                total: 0,
                next: nil,
                unresolved: 0
            )
        )
    }

    // MARK: - Request of the client

    func testCallgraphPathKeepsTheProjectIdInOneSegment() throws {
        XCTAssertEqual(
            try DamselAPIClient.projectCallgraphPath(
                projectId: callsProjectPath,
                query: ProjectCallsQuery(function: 0x10000, direction: .callees, limit: 200)
            ),
            "api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel/callgraph?fn=0x10000&dir=callees&limit=200"
        )
        XCTAssertEqual(
            try DamselAPIClient.projectCallgraphPath(
                projectId: callsProjectPath,
                query: ProjectCallsQuery(function: 0x10000, direction: .callers, after: 0x10012, limit: 50)
            ),
            "api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel/callgraph?fn=0x10000&dir=callers&limit=50"
                + "&after=0x10012"
        )
        XCTAssertEqual(
            try DamselAPIClient.projectCallgraphPath(
                projectId: "/work/my project/a+b.damsel",
                query: ProjectCallsQuery(
                    function: 0xffff_fff0_0700_4000,
                    direction: .callees,
                    after: 0xffff_fff0_0700_4010,
                    limit: 5
                )
            ),
            "api/projects/%2Fwork%2Fmy%20project%2Fa%2Bb.damsel/callgraph?fn=0xfffffff007004000&dir=callees"
                + "&limit=5&after=0xfffffff007004010"
        )
        XCTAssertThrowsError(
            try DamselAPIClient.projectCallgraphPath(
                projectId: "",
                query: ProjectCallsQuery(function: 0x10000, direction: .callers, limit: 200)
            )
        ) { error in
            XCTAssertEqual(error as? DamselClientError, .invalidURL("project id"))
        }
    }

    func testClientAsksTheCallgraphRoute() async throws {
        var captured: [CapturedCallsRequest] = []
        CallsURLProtocol.handler = { request in
            let url = try XCTUnwrap(request.url)
            captured.append(
                CapturedCallsRequest(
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
            return (try XCTUnwrap(response), Data(callgraphPageJSON.utf8))
        }
        let printedLine = "UI available at http://127.0.0.1:31337/#token=0a1b2c3d\n"
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(DamselServerProcess.parseReadyURL(from: printedLine)),
            session: Self.stubbedSession()
        )

        let answer = try await client.projectCallgraph(
            projectId: callsProjectPath,
            query: ProjectCallsQuery(function: 0x10000, direction: .callees, after: 0x10012, limit: 200)
        )

        XCTAssertEqual(answer.edges.map(\.address), [0x10012, 0xffff_fff0_0700_4000])
        XCTAssertEqual(answer.direction, .callees)
        XCTAssertEqual(captured.map(\.method), ["GET"])
        XCTAssertEqual(
            captured.map(\.url),
            [
                "http://127.0.0.1:31337/api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel"
                    + "/callgraph?fn=0x10000&dir=callees&limit=200&after=0x10012",
            ]
        )
        XCTAssertEqual(captured.map(\.token), ["0a1b2c3d"])
    }

    func testClientReportsAnUnknownFunction() async throws {
        CallsURLProtocol.handler = { request in
            let response = HTTPURLResponse(
                url: try XCTUnwrap(request.url),
                statusCode: 404,
                httpVersion: nil,
                headerFields: ["Content-Type": "application/json"]
            )
            return (
                try XCTUnwrap(response),
                Data(
                    #"{"code":"function_not_found","message":"no function starts at 0x100000460","details":null}"#
                        .utf8
                )
            )
        }
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(URL(string: "http://127.0.0.1:31337/")),
            session: Self.stubbedSession()
        )

        do {
            _ = try await client.projectCallgraph(
                projectId: callsProjectPath,
                query: ProjectCallsQuery(function: Self.helper, direction: .callers, limit: 200)
            )
            XCTFail("A refused request must throw.")
        } catch {
            XCTAssertEqual(error.localizedDescription, Self.refusedFunction)
        }
    }

    /// A client that has no callgraph route refuses, so the fakes of the
    /// other tests need no change.
    func testClientWithoutTheRouteRefuses() async {
        let client = MinimalCallsClient()
        do {
            _ = try await client.projectCallgraph(
                projectId: callsProjectPath,
                query: ProjectCallsQuery(function: 0x10, direction: .callers, limit: 1)
            )
            XCTFail("A client without the route must throw.")
        } catch {
            XCTAssertEqual(error as? DamselClientError, .invalidResponse)
        }
    }

    // MARK: - Rules of the lists

    func testQueryAndPage() {
        XCTAssertEqual(ProjectCallList.pageSize, 200)
        XCTAssertEqual(
            ProjectCallList.query(function: 0x10000, direction: .callees),
            ProjectCallsQuery(function: 0x10000, direction: .callees, limit: 200)
        )
        XCTAssertEqual(
            ProjectCallList.query(function: 0x10000, direction: .callers, after: 0x10012),
            ProjectCallsQuery(function: 0x10000, direction: .callers, after: 0x10012, limit: 200)
        )
        XCTAssertEqual(CallDirection.allCases, [.callers, .callees])
        XCTAssertEqual(CallDirection.callers.title, "Callers")
        XCTAssertEqual(CallDirection.callees.title, "Callees")
        XCTAssertEqual(CallDirection.callers.rawValue, "callers")

        let addresses: [UInt64] = [0x10, 0x20, 0x20, 0x30]
        let answer = addresses.map { ProjectCallEdge(address: $0, name: nil, calls: 1, sites: []) }
        // Each address once, and only those after the last listed row.
        XCTAssertEqual(ProjectCallList.page(answer, after: nil).map(\.address), [0x10, 0x20, 0x30])
        XCTAssertEqual(ProjectCallList.page(answer, after: 0x20).map(\.address), [0x30])
    }

    func testRowTexts() {
        let named = ProjectCallEdge(address: 0x10012, name: "leaf", calls: 2, sites: [0x10005, 0x1000a])
        XCTAssertEqual(ProjectCallList.rowTitle(for: named, address: "0x10012"), "leaf")
        XCTAssertEqual(ProjectCallList.rowDetail(for: named, address: "0x10012"), "0x10012 · 2 calls")

        // Without a name the title is the address, and the detail does
        // not say it twice.
        let nameless = ProjectCallEdge(address: 0x10020, name: nil, calls: 1, sites: [])
        XCTAssertEqual(ProjectCallList.rowTitle(for: nameless, address: "0x10020"), "0x10020")
        XCTAssertEqual(ProjectCallList.rowDetail(for: nameless, address: "0x10020"), "1 call")
        let blank = ProjectCallEdge(address: 0x10020, name: "  ", calls: 3, sites: [])
        XCTAssertEqual(ProjectCallList.rowTitle(for: blank, address: "0x10020"), "0x10020")

        XCTAssertEqual(ProjectCallList.callsText(0), "0 calls")
        XCTAssertEqual(ProjectCallList.callsText(1), "1 call")
        XCTAssertEqual(ProjectCallList.callsText(2), "2 calls")
    }

    func testCountAndStatusTexts() {
        XCTAssertEqual(ProjectCallList.countText(loaded: 0, total: nil, direction: .callers), "")
        XCTAssertEqual(ProjectCallList.countText(loaded: 3, total: 3, direction: .callers), "3 callers")
        XCTAssertEqual(ProjectCallList.countText(loaded: 1, total: 1, direction: .callees), "1 callee")
        XCTAssertEqual(ProjectCallList.countText(loaded: 0, total: 0, direction: .callees), "0 callees")
        XCTAssertEqual(ProjectCallList.countText(loaded: 200, total: 250, direction: .callees), "200 of 250 callees")

        XCTAssertNil(ProjectCallList.unresolvedText(0, direction: .callees))
        XCTAssertEqual(
            ProjectCallList.unresolvedText(1, direction: .callees),
            "1 call through a register or to no known function"
        )
        XCTAssertEqual(
            ProjectCallList.unresolvedText(4, direction: .callers),
            "4 calls from code in no known function"
        )

        func status(
            project: Bool = true,
            function: Bool = true,
            _ load: ProjectCallsLoad,
            rows: Int,
            _ direction: CallDirection = .callers
        ) -> String? {
            ProjectCallList.statusText(
                hasProject: project,
                hasFunction: function,
                load: load,
                rowsShown: rows,
                direction: direction
            )
        }
        XCTAssertEqual(status(project: false, .idle, rows: 0), Self.needsProject)
        XCTAssertEqual(
            status(function: false, .idle, rows: 0),
            "Select an instruction inside a function to list its calls."
        )
        XCTAssertEqual(status(.idle, rows: 0), "Loading calls...")
        XCTAssertEqual(status(.loading, rows: 0), "Loading calls...")
        XCTAssertNil(status(.loading, rows: 2))
        XCTAssertEqual(status(.loaded, rows: 0, .callers), "No callers.")
        XCTAssertEqual(status(.loaded, rows: 0, .callees), "No callees.")
        XCTAssertNil(status(.loaded, rows: 3))
        // A refusal is said also below rows.
        XCTAssertEqual(status(.failed("refused"), rows: 3), "refused")
    }

    // MARK: - Lists of the selection function

    @MainActor
    func testShowCallersListsTheCallersOfTheSelectionFunction() async throws {
        let servers = CallsServers()
        let (store, client) = try await openedStore(servers)
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        XCTAssertEqual(store.selectionFunction?.start, Self.helper)
        XCTAssertFalse(store.showsCallsPanel)
        XCTAssertEqual(store.callers, ProjectCalls())
        XCTAssertEqual(store.callees, ProjectCalls())
        var requests = await client.callRequests
        XCTAssertEqual(requests, [], "nothing is asked before the panel shows")
        XCTAssertEqual(store.commandAvailability(for: .showCallers), .enabled)
        XCTAssertEqual(store.commandAvailability(for: .showCallees), .enabled)

        await store.showCalls(.callers)

        XCTAssertTrue(store.showsCallsPanel)
        XCTAssertEqual(store.callsDirection, .callers)
        XCTAssertEqual(store.callsFunctionStart, Self.helper)
        XCTAssertEqual(store.callers.load, .loaded)
        XCTAssertEqual(store.callers.edges, callsSample(project: callsProjectPath, of: Self.helper, .callers))
        XCTAssertEqual(store.callers.total, 3)
        XCTAssertNil(store.callers.next)
        XCTAssertEqual(store.callers.unresolved, 0)
        XCTAssertEqual(store.callers.function, ProjectCallFunction(address: Self.helper, name: "helper"))
        XCTAssertEqual(store.callees, ProjectCalls(), "the other direction is not asked yet")
        requests = await client.callRequests
        XCTAssertEqual(requests, [ProjectCallsQuery(function: Self.helper, direction: .callers, limit: 200)])

        await store.showCalls(.callees)

        XCTAssertEqual(store.callsDirection, .callees)
        XCTAssertEqual(store.callees.load, .loaded)
        XCTAssertEqual(store.callees.edges.count, 200)
        XCTAssertEqual(store.callees.total, 250)
        XCTAssertEqual(store.callees.next, callsAddress(199))
        XCTAssertEqual(store.callees.unresolved, 2)
        XCTAssertEqual(store.callers.edges.count, 3, "the callers stay")

        // Shown again, a direction that is listed is not asked again.
        await store.showCalls(.callers)
        XCTAssertEqual(store.callsDirection, .callers)
        requests = await client.callRequests
        XCTAssertEqual(requests.count, 2)
    }

    @MainActor
    func testCalleesPageUntilNextIsNull() async throws {
        let servers = CallsServers()
        let (store, client) = try await openedStore(servers)

        await store.showCalls(.callees)

        XCTAssertEqual(store.callees.edges.map(\.address), (0..<200).map(callsAddress))
        XCTAssertEqual(store.callees.next, callsAddress(199))
        XCTAssertEqual(
            ProjectCallList.countText(loaded: store.callees.edges.count, total: store.callees.total, direction: .callees),
            "200 of 250 callees"
        )

        await store.loadMoreCalls(.callees)

        XCTAssertEqual(store.callees.edges.map(\.address), (0..<250).map(callsAddress))
        XCTAssertNil(store.callees.next)
        XCTAssertNil(store.callees.loadingMoreAfter)
        XCTAssertEqual(store.callees.total, 250)
        XCTAssertEqual(store.callees.load, .loaded)
        XCTAssertEqual(
            ProjectCallList.countText(loaded: store.callees.edges.count, total: store.callees.total, direction: .callees),
            "250 callees"
        )

        // The last page was listed: nothing more is asked.
        await store.loadMoreCalls(.callees)
        let requests = await client.callRequests
        XCTAssertEqual(
            requests,
            [
                ProjectCallsQuery(function: Self.helper, direction: .callees, limit: 200),
                ProjectCallsQuery(function: Self.helper, direction: .callees, after: callsAddress(199), limit: 200),
            ]
        )
    }

    /// The lists follow the function of the selection and not each row:
    /// a row of the same function asks nothing, a row of another
    /// function asks again, and a panel that is closed asks nothing.
    @MainActor
    func testListsReloadWhenTheFunctionOfTheSelectionChanges() async throws {
        let servers = CallsServers()
        let (store, client) = try await openedStore(servers)
        await store.showCalls(.callers)
        await store.showCalls(.callees)
        var requests = await client.callRequests
        XCTAssertEqual(requests.count, 2)

        // Another row of the same function.
        let inside = try XCTUnwrap(store.disassembly?.instructions.first { $0.address == Self.middle })
        XCTAssertTrue(store.selectInstruction(inside))
        await store.callsSyncTask?.value
        XCTAssertEqual(store.selectedInstruction?.address, Self.middle)
        XCTAssertEqual(store.callsFunctionStart, Self.helper)
        requests = await client.callRequests
        XCTAssertEqual(requests.count, 2, "the same function is not asked again")
        XCTAssertEqual(store.callees.edges.count, 200)

        // A row of another function: the shown direction loads, and the
        // other one starts again.
        let outside = try XCTUnwrap(store.disassembly?.instructions.first { $0.address == Self.other })
        XCTAssertTrue(store.selectInstruction(outside))
        XCTAssertEqual(store.selectionFunction?.start, Self.other)
        await store.callsSyncTask?.value
        let settled = await callsWaitUntil { store.callees.load == .loaded }
        XCTAssertTrue(settled)
        XCTAssertEqual(store.callsFunctionStart, Self.other)
        XCTAssertEqual(store.callees.function, ProjectCallFunction(address: Self.other, name: "other"))
        XCTAssertEqual(store.callees.edges.map(\.name), ["callee_0", nil])
        XCTAssertEqual(store.callees.total, 2)
        XCTAssertEqual(store.callers, ProjectCalls(), "the callers of the other function are not asked yet")
        requests = await client.callRequests
        XCTAssertEqual(requests.last, ProjectCallsQuery(function: Self.other, direction: .callees, limit: 200))
        XCTAssertEqual(requests.count, 3)

        await store.showCalls(.callers)
        XCTAssertEqual(store.callers.edges.map(\.name), ["helper"])

        // Closed, the panel asks nothing and holds nothing.
        store.closeCalls()
        XCTAssertFalse(store.showsCallsPanel)
        XCTAssertEqual(store.callers, ProjectCalls())
        XCTAssertEqual(store.callees, ProjectCalls())
        XCTAssertNil(store.callsFunctionStart)
        let home = try XCTUnwrap(store.disassembly?.instructions.first { $0.address == Self.helper })
        XCTAssertTrue(store.selectInstruction(home))
        await store.callsSyncTask?.value
        requests = await client.callRequests
        XCTAssertEqual(requests.count, 4)
        XCTAssertEqual(store.callers, ProjectCalls())
    }

    // MARK: - Rename, name filter and quick selections

    /// A rename of a function, its undo and its redo ask the shown list
    /// again, and the rows show the names after each. The other list
    /// starts again and is asked for when it is shown.
    @MainActor
    func testRenameUndoAndRedoAskTheListsAgain() async throws {
        let servers = CallsServers()
        let (store, client) = try await openedStore(servers)
        await store.showCalls(.callees)
        await store.showCalls(.callers)
        XCTAssertEqual(store.callers.edges.map(\.name), ["main", nil, "run"])
        XCTAssertEqual(store.callees.load, .loaded)
        var requests = await client.callRequests
        XCTAssertEqual(requests.count, 2)

        let renamed = await store.renameFunction(Self.mainCaller, to: "start")
        XCTAssertTrue(renamed)
        XCTAssertEqual(store.callers.load, .loaded)
        XCTAssertEqual(store.callers.edges.map(\.name), ["start", nil, "run"])
        XCTAssertEqual(store.callees, ProjectCalls(), "the other list starts again")
        requests = await client.callRequests
        XCTAssertEqual(requests.count, 3)
        XCTAssertEqual(requests.last, ProjectCallsQuery(function: Self.helper, direction: .callers, limit: 200))

        let undone = await store.undoAnnotation()
        XCTAssertTrue(undone)
        XCTAssertEqual(store.callers.edges.map(\.name), ["main", nil, "run"])
        requests = await client.callRequests
        XCTAssertEqual(requests.count, 4)

        let redone = await store.redoAnnotation()
        XCTAssertTrue(redone)
        XCTAssertEqual(store.callers.load, .loaded)
        XCTAssertEqual(store.callers.edges.map(\.name), ["start", nil, "run"])
        requests = await client.callRequests
        XCTAssertEqual(requests.count, 5)

        // The list that was not shown is asked for when it is shown.
        await store.showCalls(.callees)
        XCTAssertEqual(store.callees.load, .loaded)
        XCTAssertEqual(store.callees.edges.count, 200)
        requests = await client.callRequests
        XCTAssertEqual(requests.count, 6)

        // The name of the function of the panel is renamed too.
        await store.showCalls(.callers)
        let renamedFunction = await store.renameFunction(Self.helper, to: "assist")
        XCTAssertTrue(renamedFunction)
        XCTAssertEqual(store.callers.function, ProjectCallFunction(address: Self.helper, name: "assist"))
        XCTAssertEqual(store.callsFunctionStart, Self.helper)
    }

    /// A name filter hides the Functions list from the selection. The
    /// lists stay while the same instruction is selected, and a direction
    /// that was not listed is still asked for.
    @MainActor
    func testNameFilterKeepsTheListsForTheSameInstruction() async throws {
        let servers = CallsServers()
        let (store, client) = try await openedStore(servers)
        await store.showCalls(.callers)
        XCTAssertEqual(store.callers.edges.count, 3)

        store.functionFilterText = "hel"
        await store.loadProjectFunctions()
        await store.callsSyncTask?.value

        XCTAssertNil(store.selectionFunction, "the filter hides the function of the selection")
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        XCTAssertEqual(store.callsFunctionStart, Self.helper)
        XCTAssertEqual(store.callers.load, .loaded)
        XCTAssertEqual(store.callers.edges.count, 3)
        var requests = await client.callRequests
        XCTAssertEqual(requests.count, 1)

        await store.showCalls(.callees)
        XCTAssertEqual(store.callees.load, .loaded)
        XCTAssertEqual(store.callers.edges.count, 3)
        requests = await client.callRequests
        XCTAssertEqual(requests.count, 2)
        XCTAssertEqual(requests.last, ProjectCallsQuery(function: Self.helper, direction: .callees, limit: 200))
    }

    /// Under a name filter another selected instruction empties the lists.
    @MainActor
    func testNameFilterEmptiesTheListsForAnotherInstruction() async throws {
        let servers = CallsServers()
        let (store, _) = try await openedStore(servers)
        await store.showCalls(.callers)
        store.functionFilterText = "hel"
        await store.loadProjectFunctions()
        await store.callsSyncTask?.value
        XCTAssertNil(store.selectionFunction)
        XCTAssertEqual(store.callers.edges.count, 3)

        let inside = try XCTUnwrap(store.disassembly?.instructions.first { $0.address == Self.middle })
        XCTAssertTrue(store.selectInstruction(inside))
        await store.callsSyncTask?.value

        XCTAssertNil(store.callsFunctionStart)
        XCTAssertEqual(store.callers, ProjectCalls())
        XCTAssertEqual(store.callees, ProjectCalls())
    }

    /// Under a name filter the lists are emptied when the selection
    /// disappears: a filter of the rows that shows none.
    @MainActor
    func testNameFilterEmptiesTheListsWhenTheSelectionDisappears() async throws {
        let servers = CallsServers()
        let (store, _) = try await openedStore(servers)
        await store.showCalls(.callers)
        store.functionFilterText = "hel"
        await store.loadProjectFunctions()
        await store.callsSyncTask?.value
        XCTAssertEqual(store.callers.edges.count, 3)

        store.instructionFilterText = "no such row"
        await store.callsSyncTask?.value

        XCTAssertNil(store.selectedInstruction)
        XCTAssertNil(store.callsFunctionStart)
        XCTAssertEqual(store.callers, ProjectCalls())
        XCTAssertEqual(store.callees, ProjectCalls())
    }

    /// Selections in a row, across functions, send one request: for the
    /// function of the last selection. The lists keep the older function
    /// while the check waits.
    @MainActor
    func testQuickSelectionsAskOnceForTheLastFunction() async throws {
        let servers = CallsServers()
        let (store, client) = try await openedStore(servers)
        await store.showCalls(.callers)
        let gate = CallsDelayGate()
        store.callsSyncDelay = { await gate.wait() }

        let outside = try XCTUnwrap(store.disassembly?.instructions.first { $0.address == Self.other })
        let home = try XCTUnwrap(store.disassembly?.instructions.first { $0.address == Self.helper })
        XCTAssertTrue(store.selectInstruction(outside))
        XCTAssertTrue(store.selectInstruction(home))
        XCTAssertTrue(store.selectInstruction(outside))
        let last = try XCTUnwrap(store.callsSyncTask)

        let waiting = await callsWaitUntil { gate.waitingCount == 1 }
        XCTAssertTrue(waiting, "only the newest check waits, the others were ended")
        XCTAssertEqual(store.callsFunctionStart, Self.helper)
        var requests = await client.callRequests
        XCTAssertEqual(requests.count, 1, "nothing is asked while the check waits")

        gate.releaseAll()
        await last.value

        XCTAssertEqual(store.callsFunctionStart, Self.other)
        XCTAssertEqual(store.callers.load, .loaded)
        XCTAssertEqual(store.callers.edges.map(\.name), ["helper"])
        requests = await client.callRequests
        XCTAssertEqual(requests.count, 2)
        XCTAssertEqual(requests.last, ProjectCallsQuery(function: Self.other, direction: .callers, limit: 200))
    }

    // MARK: - Stale answers

    @MainActor
    func testAnswerForAnOlderRequestIsDropped() async throws {
        let servers = CallsServers()
        let (store, client) = try await openedStore(servers)

        await client.holdNextRequest()
        let shown = Task { await store.showCalls(.callers) }
        let waiting = await callsWaitUntil { await client.isWaiting }
        XCTAssertTrue(waiting)
        XCTAssertEqual(store.callers.load, .loading)

        // The same function is asked again, and the newer answer holds
        // other names. The older answer must not replace it.
        await client.useNameSuffix("_new")
        await store.retryCalls(.callers)
        XCTAssertEqual(store.callers.edges.map(\.name), ["main_new", nil, "run_new"])

        await client.release()
        await shown.value

        XCTAssertEqual(store.callers.edges.map(\.name), ["main_new", nil, "run_new"], "the older answer is dropped")
        XCTAssertEqual(store.callers.load, .loaded)
        XCTAssertEqual(store.callers.total, 3)

        // A page of the older list is not added to the newer one.
        await store.showCalls(.callees)
        await client.holdNextRequest()
        let more = Task { await store.loadMoreCalls(.callees) }
        let pageWaiting = await callsWaitUntil { await client.isWaiting }
        XCTAssertTrue(pageWaiting)
        XCTAssertEqual(store.callees.loadingMoreAfter, callsAddress(199))
        // The same page is not asked twice.
        await store.loadMoreCalls(.callees)
        var requests = await client.callRequests
        XCTAssertEqual(requests.filter { $0.after == callsAddress(199) }.count, 1)

        // The selection moves to another function while the page is on
        // its way.
        let outside = try XCTUnwrap(store.disassembly?.instructions.first { $0.address == Self.other })
        XCTAssertTrue(store.selectInstruction(outside))
        await store.callsSyncTask?.value
        await client.release()
        await more.value

        XCTAssertEqual(store.callsFunctionStart, Self.other)
        XCTAssertEqual(store.callees.edges.count, 2, "the page of the first function is dropped")
        XCTAssertNil(store.callees.loadingMoreAfter)
        requests = await client.callRequests
        XCTAssertEqual(requests.last, ProjectCallsQuery(function: Self.other, direction: .callees, limit: 200))
    }

    @MainActor
    func testAnswerForAnotherProjectIsDropped() async throws {
        let servers = CallsServers()
        let (store, client) = try await openedStore(servers)

        await client.holdNextRequest()
        let shown = Task { await store.showCalls(.callers) }
        let waiting = await callsWaitUntil { await client.isWaiting }
        XCTAssertTrue(waiting)

        // The panel stays and asks the other project for its function.
        await store.openProject(URL(fileURLWithPath: otherCallsProjectPath))
        XCTAssertEqual(store.project?.id, otherCallsProjectPath)
        let settled = await callsWaitUntil { store.callers.load == .loaded }
        XCTAssertTrue(settled)
        await client.release()
        await shown.value

        XCTAssertEqual(
            store.callers.edges.map(\.name),
            ["from_other_project"],
            "the answer for the first project is dropped"
        )
        XCTAssertEqual(store.callers.total, 1)
        let first = await client.callRequests
        XCTAssertEqual(first.count, 1)
        let other = try XCTUnwrap(servers.client(ofProject: otherCallsProjectPath))
        let otherRequests = await other.callRequests
        XCTAssertEqual(otherRequests, [ProjectCallsQuery(function: Self.helper, direction: .callers, limit: 200)])
    }

    // MARK: - Refusals

    @MainActor
    func testRefusalShowsTheServerMessageInThePanel() async throws {
        let servers = CallsServers()
        let (store, client) = try await openedStore(servers)

        await client.refuse(callsRefusal(404, "function_not_found", "no function starts at 0x100000460"))
        await store.showCalls(.callers)

        XCTAssertEqual(store.callers.load, .failed(Self.refusedFunction))
        XCTAssertEqual(store.callers.edges, [])
        XCTAssertEqual(
            ProjectCallList.statusText(
                hasProject: true,
                hasFunction: true,
                load: store.callers.load,
                rowsShown: 0,
                direction: .callers
            ),
            Self.refusedFunction
        )
        XCTAssertNil(store.bannerMessage, "the panel says it")

        // A move inside the function does not ask again after a refusal,
        // Try Again does.
        let inside = try XCTUnwrap(store.disassembly?.instructions.first { $0.address == Self.middle })
        XCTAssertTrue(store.selectInstruction(inside))
        await store.callsSyncTask?.value
        var requests = await client.callRequests
        XCTAssertEqual(requests.count, 1)

        await client.refuse(nil)
        await store.retryCalls(.callers)
        XCTAssertEqual(store.callers.load, .loaded)
        XCTAssertEqual(store.callers.edges.count, 3)

        // A refused next page keeps the rows, and Try Again asks for it.
        await store.showCalls(.callees)
        XCTAssertEqual(store.callees.edges.count, 200)
        await client.refuse(callsRefusal(400, "invalid_args", "invalid `after` address"))
        await store.loadMoreCalls(.callees)
        XCTAssertEqual(store.callees.load, .failed("invalid_args: invalid `after` address"))
        XCTAssertEqual(store.callees.edges.count, 200)
        XCTAssertEqual(store.callees.next, callsAddress(199))
        XCTAssertNil(store.callees.loadingMoreAfter)

        await client.refuse(nil)
        await store.retryCalls(.callees)
        XCTAssertEqual(store.callees.load, .loaded)
        XCTAssertEqual(store.callees.edges.count, 250)
        requests = await client.callRequests
        XCTAssertEqual(requests.filter { $0.direction == .callees && $0.after == nil }.count, 1)
        XCTAssertEqual(requests.filter { $0.after == callsAddress(199) }.count, 2)
    }

    @MainActor
    func testWithoutAProjectNothingIsAsked() async {
        let client = CallsClient(projectId: nil)
        let store = WorkbenchStore(client: client, loadedImage: sampleCallsImage())

        await store.showCalls(.callers)
        await store.showCalls(.callees)
        await store.loadMoreCalls(.callees)
        await store.retryCalls(.callers)

        XCTAssertEqual(store.callers, ProjectCalls())
        XCTAssertEqual(store.callees, ProjectCalls())
        let requests = await client.callRequests
        XCTAssertEqual(requests, [])
        XCTAssertEqual(store.commandAvailability(for: .showCallers), .disabled(Self.needsProject))
        XCTAssertEqual(store.commandAvailability(for: .showCallees), .disabled(Self.needsProject))
    }

    // MARK: - Jump

    /// A row goes to its function on the jump path, and Back returns.
    @MainActor
    func testOpeningARowJumpsAndBackReturns() async throws {
        let servers = CallsServers()
        let (store, _) = try await openedStore(servers)
        await store.showCalls(.callees)
        let edge = try XCTUnwrap(store.callees.edges.first)
        XCTAssertEqual(edge.address, callsAddress(0))
        XCTAssertEqual(store.backAddressRoutes, [])

        let opened = await store.openCallEdge(edge)

        XCTAssertTrue(opened)
        XCTAssertEqual(store.selectedInstruction?.address, callsAddress(0))
        XCTAssertEqual(store.backAddressRoutes, [Self.helper])

        // The panel follows the selection to the function it went to.
        let followed = await callsWaitUntil { store.callsFunctionStart == callsAddress(0) }
        XCTAssertTrue(followed)

        await store.navigateBack()
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        XCTAssertEqual(store.forwardAddressRoutes, [callsAddress(0)])
        let back = await callsWaitUntil { store.callsFunctionStart == Self.helper && store.callees.load == .loaded }
        XCTAssertTrue(back)
        XCTAssertEqual(store.callees.edges.count, 200)
    }

    /// Go to Call Site goes to the first call of a caller, on the jump
    /// path.
    @MainActor
    func testGoToCallSiteJumpsToTheFirstSiteAndBackReturns() async throws {
        let servers = CallsServers()
        let (store, _) = try await openedStore(servers)
        await store.showCalls(.callers)
        let caller = try XCTUnwrap(store.callers.edges.first)
        XCTAssertEqual(caller.sites, [0x100000904, 0x10000090c])

        let opened = await store.openCallSite(caller)

        XCTAssertTrue(opened)
        XCTAssertEqual(store.selectedInstruction?.address, 0x100000904)
        XCTAssertEqual(store.backAddressRoutes, [Self.helper])

        await store.navigateBack()
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)

        // An edge without a site goes nowhere.
        let none = ProjectCallEdge(address: 0x100000980, name: nil, calls: 1, sites: [])
        let stayed = await store.openCallSite(none)
        XCTAssertFalse(stayed)
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
    }

    // MARK: - Commands

    func testCallsCommands() {
        let callers = DamselCommandRegistry.descriptor(for: .showCallers)
        XCTAssertEqual(callers.id.rawValue, "navigation.show_callers")
        XCTAssertEqual(callers.title, "Show Callers")
        XCTAssertEqual(callers.menuPath, ["Navigate"])
        XCTAssertNil(callers.shortcut)
        XCTAssertNil(WorkbenchStore.surfaceMode(for: .showCallers))

        let callees = DamselCommandRegistry.descriptor(for: .showCallees)
        XCTAssertEqual(callees.id.rawValue, "navigation.show_callees")
        XCTAssertEqual(callees.title, "Show Callees")
        XCTAssertEqual(callees.menuPath, ["Navigate"])
        XCTAssertNil(callees.shortcut)

        XCTAssertEqual(ProjectCallList.direction(for: .showCallers), .callers)
        XCTAssertEqual(ProjectCallList.direction(for: .showCallees), .callees)
        XCTAssertNil(ProjectCallList.direction(for: .showStrings))
    }

    /// The palette finds the commands by their words, and the words that
    /// other tests look for find none of them.
    func testCallsCommandsInThePalette() {
        let alwaysEnabled: (DamselCommandID) -> DamselCommandAvailability = { _ in .enabled }
        func found(_ query: String) -> [DamselCommandID] {
            DamselCommandPalette.results(matching: query, availability: alwaysEnabled).map(\.id)
        }

        XCTAssertEqual(found("callers"), [.showCallers])
        XCTAssertEqual(found("show callers"), [.showCallers])
        XCTAssertEqual(found("callees"), [.showCallees])
        XCTAssertEqual(Set(found("call")), [.showCallers, .showCallees])

        for (query, command) in [("callers", DamselCommandID.showCallers), ("callees", .showCallees)] {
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

        let added: Set<DamselCommandID> = [.showCallers, .showCallees]
        let others = [
            "diag", "app show", "copy", "copy selected", "back", "route", "loop", "disassembly", "split",
            "listing", "pseudo", "label", "symbol", "function", "comment", "rename", "undo", "redo",
            "reference", "references", "references to", "project", "open", "bookmark", "boo", "mark",
            "toggle", "selection", "layer", "go to block", "hex", "navigator", "list", "string", "strings",
            "xrefs",
        ]
        for query in others {
            XCTAssertTrue(Set(found(query)).isDisjoint(with: added), query)
        }
    }

    // MARK: - Fixtures

    /// A store with the project at `path` open, and the stand-in client
    /// of that project. Its first server is not started, as at the launch
    /// of the app.
    @MainActor
    private func openedStore(
        _ servers: CallsServers,
        project path: String = callsProjectPath
    ) async throws -> (WorkbenchStore, CallsClient) {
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

    private static func stubbedSession() -> URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [CallsURLProtocol.self]
        return URLSession(configuration: configuration)
    }
}

// MARK: - Sample answers

/// The ids of the sample projects: the full paths of their folders.
private let callsProjectPath = "/damsel-tests/projects/sample.damsel"
private let otherCallsProjectPath = "/damsel-tests/projects/other.damsel"

/// The start addresses of the two functions of the sample listing.
private let callsHelper: UInt64 = 0x100000460
private let callsOther: UInt64 = 0x100000468

/// A page of `GET /api/projects/{id}/callgraph`: a callee with two call
/// sites, then one without a name at an address above 2^53.
private let callgraphPageJSON = #"""
{
  "function": {"address": "0x10000", "name": "walk"},
  "dir": "callees",
  "edges": [
    {"address": "0x10012", "name": "leaf", "calls": 2, "sites": ["0x10005", "0x1000a"]},
    {"address": "0xfffffff007004000", "name": null, "calls": 1, "sites": ["0xfffffff007004010"]}
  ],
  "count": 2,
  "total": 3,
  "next": "0xfffffff007004000",
  "unresolved": 1
}
"""#

/// The address of the sample callee `index`.
private func callsAddress(_ index: Int) -> UInt64 {
    0x100010000 + UInt64(index) * 0x10
}

/// The edges of one function in one direction, in address order. The
/// first sample project has 250 callees of `callsHelper`, so that a
/// second page is needed; the other project has one caller of it.
/// `suffix` ends each name, so a test can tell two answers apart.
private func callsSample(
    project: String?,
    of function: UInt64,
    _ direction: CallDirection,
    suffix: String = ""
) -> [ProjectCallEdge] {
    if project == otherCallsProjectPath {
        guard direction == .callers, function == callsHelper else {
            return []
        }
        return [ProjectCallEdge(address: 0x100000900, name: "from_other_project", calls: 1, sites: [0x100000904])]
    }
    switch (direction, function) {
    case (.callees, callsHelper):
        return (0..<250).map { index in
            ProjectCallEdge(
                address: callsAddress(index),
                name: index == 3 ? nil : "callee_\(index)\(suffix)",
                calls: index % 4 + 1,
                sites: [callsHelper + 4]
            )
        }
    case (.callers, callsHelper):
        return [
            ProjectCallEdge(address: 0x100000900, name: "main\(suffix)", calls: 2, sites: [0x100000904, 0x10000090c]),
            ProjectCallEdge(address: 0x100000980, name: nil, calls: 1, sites: [0x100000984]),
            ProjectCallEdge(address: 0x100000a00, name: "run\(suffix)", calls: 1, sites: [0x100000a08]),
        ]
    case (.callees, callsOther):
        return [
            ProjectCallEdge(address: callsAddress(0), name: "callee_0", calls: 1, sites: [callsOther + 0]),
            ProjectCallEdge(address: 0x100020000, name: nil, calls: 3, sites: [callsOther + 4]),
        ]
    case (.callers, callsOther):
        return [ProjectCallEdge(address: callsHelper, name: "helper", calls: 1, sites: [callsHelper + 4])]
    default:
        return []
    }
}

/// The functions the Functions list of the sample projects holds.
private func sampleCallsFunctions() -> [ProjectFunction] {
    [
        ProjectFunction(address: callsHelper, name: "helper"),
        ProjectFunction(address: callsOther, name: "other"),
        ProjectFunction(address: callsAddress(0), name: "callee_0"),
    ]
}

private func sampleCallsImage() -> ImageUploadResponse {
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

/// What the server answers when it refuses a request.
private func callsRefusal(_ status: Int, _ code: String, _ message: String) -> DamselClientError {
    .httpStatus(status, DamselAPIErrorResponse(code: code, message: message, details: nil))
}

/// The annotation that the stand-in server stores for a rename.
private func callsRename(_ address: UInt64, _ value: String) -> ProjectAnnotation {
    ProjectAnnotation(
        object: "function:" + AddressValue(address).requestString,
        address: address,
        kind: "rename",
        value: value,
        actor: "ui"
    )
}

// MARK: - Stand-ins

/// A wait that a test ends itself.
@MainActor
private final class CallsDelayGate {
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

/// Waits until `condition` holds, for about two seconds at most.
private func callsWaitUntil(_ condition: @MainActor () async -> Bool) async -> Bool {
    for _ in 0..<2000 {
        if await condition() {
            return true
        }
        try? await Task.sleep(nanoseconds: 1_000_000)
    }
    return await condition()
}

/// Makes the servers and the clients of a store and keeps them. The
/// client of a server answers for the project that server was started
/// with.
private final class CallsServers {
    private(set) var servers: [CallsServer] = []
    private var clients: [String: CallsClient] = [:]

    func makeServer() -> CallsServer {
        let url = URL(string: "http://127.0.0.1:\(35_000 + servers.count)/")!
        let server = CallsServer(url: url)
        servers.append(server)
        return server
    }

    func makeClient(for url: URL) -> CallsClient {
        var bound: String?
        if let server = servers.first(where: { $0.url == url }), let last = server.startedProjects.last {
            bound = last
        }
        let client = CallsClient(projectId: bound)
        clients[bound ?? ""] = client
        return client
    }

    /// The client of the server that was started with the folder `path`.
    func client(ofProject path: String) -> CallsClient? {
        clients[path]
    }
}

/// A server that starts at once and keeps the project of each start.
private final class CallsServer: DamselServerStarting, @unchecked Sendable {
    let url: URL
    private let lock = NSLock()
    private var projects: [String?] = []

    init(url: URL) {
        self.url = url
    }

    /// The project folder of each start, nil for a start without one.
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

/// Answers as the server of one project does.
///
/// The callgraph route pages through `callsSample` as the real server
/// does: in address order after `after`, `limit` at most, with `next`
/// while more follow. The answer is made when the request arrives, and
/// the next request can be made to wait until it is released, for about
/// five seconds at most. A refusal that was set is thrown in place of
/// the answer. Every request is kept.
private actor CallsClient: WorkbenchAPIClient {
    private let projectId: String?
    private var holdsNext = false
    private var held = false
    private var waiting = 0
    private var refusal: DamselClientError?
    private var nameSuffix = ""
    /// The names that renames gave, and the renames Undo can take back,
    /// the newest last.
    private var renames: [UInt64: String] = [:]
    private var renameHistory: [(address: UInt64, value: String, previous: String?)] = []
    private(set) var callRequests: [ProjectCallsQuery] = []

    init(projectId: String?) {
        self.projectId = projectId
    }

    /// Makes the next callgraph request wait until `release` is called.
    func holdNextRequest() {
        holdsNext = true
    }

    func release() {
        held = false
    }

    var isWaiting: Bool {
        waiting > 0
    }

    /// Refuses the callgraph requests with `error`, or answers them
    /// again for nil.
    func refuse(_ error: DamselClientError?) {
        refusal = error
    }

    /// Ends the names of the answers that are made from now on with
    /// `suffix`.
    func useNameSuffix(_ suffix: String) {
        nameSuffix = suffix
    }

    private func checkProject(_ id: String) throws {
        guard id == projectId else {
            throw callsRefusal(404, "project_not_found", "no analysed project with this id")
        }
    }

    // MARK: Image routes

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        sampleCallsImage()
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

    // MARK: Project routes

    func serverSession() async throws -> SessionResponse {
        guard let projectId else {
            return SessionResponse(project: nil)
        }
        return SessionResponse(
            project: ProjectSession(id: projectId, name: "sample", sources: [], image: sampleCallsImage())
        )
    }

    func projectFunctions(projectId: String, query: ProjectFunctionsQuery) async throws -> [ProjectFunction] {
        try checkProject(projectId)
        return sampleCallsFunctions()
    }

    func addProjectAnnotation(
        projectId: String,
        request payload: ProjectAnnotationRequest
    ) async throws -> ProjectAnnotation {
        try checkProject(projectId)
        guard payload.kind == "rename", let address = AddressValue(text: payload.function)?.rawValue else {
            throw callsRefusal(400, "invalid_args", "only renames of an address are known")
        }
        renameHistory.append((address: address, value: payload.value, previous: renames[address]))
        renames[address] = payload.value
        return callsRename(address, payload.value)
    }

    func undoProjectAnnotation(projectId: String) async throws -> ProjectAnnotation? {
        try checkProject(projectId)
        guard let last = renameHistory.popLast() else {
            return nil
        }
        renames[last.address] = last.previous
        return callsRename(last.address, last.value)
    }

    func projectCallgraph(projectId: String, query: ProjectCallsQuery) async throws -> ProjectCallsResponse {
        callRequests.append(query)
        try checkProject(projectId)
        if let refusal {
            throw refusal
        }
        let all = callsSample(project: self.projectId, of: query.function, query.direction, suffix: nameSuffix)
            .map { edge in
                ProjectCallEdge(
                    address: edge.address,
                    name: renames[edge.address] ?? edge.name,
                    calls: edge.calls,
                    sites: edge.sites
                )
            }
        let rest = all.filter { edge in
            guard let after = query.after else {
                return true
            }
            return edge.address > after
        }
        let page = Array(rest.prefix(query.limit))
        let next = rest.count > query.limit ? page.last?.address : nil
        let name = renames[query.function] ?? sampleCallsFunctions().first { $0.address == query.function }?.name
        let unresolved = query.direction == .callees && query.function == callsHelper ? 2 : 0
        let answer = ProjectCallsResponse(
            function: ProjectCallFunction(address: query.function, name: name),
            direction: query.direction,
            edges: page,
            count: page.count,
            total: all.count,
            next: next,
            unresolved: unresolved
        )
        if holdsNext {
            holdsNext = false
            held = true
            waiting += 1
            defer { waiting -= 1 }
            var turns = 0
            while held, turns < 5000 {
                try await Task.sleep(nanoseconds: 1_000_000)
                turns += 1
            }
        }
        return answer
    }
}

/// A client with the routes every client has and nothing more.
private final class MinimalCallsClient: WorkbenchAPIClient {
    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        sampleCallsImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        throw DamselClientError.invalidResponse
    }
}

/// One request as the stand-in URL protocol saw it.
private struct CapturedCallsRequest {
    let method: String
    let url: String
    let token: String?
}

private final class CallsURLProtocol: URLProtocol {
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

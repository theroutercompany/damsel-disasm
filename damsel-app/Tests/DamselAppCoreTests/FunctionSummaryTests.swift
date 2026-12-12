import Foundation
import XCTest
@testable import DamselAppCore

/// The Function section of the Inspector (issue 518): the answer of the
/// summary route, the request of the client, the rules of the section,
/// and the store flow against a stand-in server.
final class FunctionSummaryTests: XCTestCase {
    private static let helper: UInt64 = 0x100000460
    private static let middle: UInt64 = 0x100000464
    private static let other: UInt64 = 0x100000468

    private static let refusedFunction = "function_not_found: function not found: function:0x100000460"

    override func tearDown() {
        SummaryURLProtocol.handler = nil
        super.tearDown()
    }

    // MARK: - Answer of the server

    func testSummaryAnswer() throws {
        let answer = try JSONDecoder().decode(ProjectFunctionSummaryResponse.self, from: Data(summaryJSON.utf8))

        XCTAssertEqual(
            answer.summary,
            ProjectFunctionSummary(
                function: "function:0x10000",
                name: "walk",
                bound: "0x10000-0x10040|stop=ret",
                seeds: ["symbol", "call_target"],
                calls: [
                    ProjectFunctionCallSite(from: 0x10004, kind: "call", target: "function:0x10100", unresolved: false),
                    // An address above 2^53 arrives as an exact hex string.
                    ProjectFunctionCallSite(
                        from: 0xffff_fff0_0700_4010,
                        kind: "indirect_call",
                        target: "register:x8",
                        unresolved: true
                    ),
                ],
                imports: ["_puts"],
                strings: ["string:0x10200"],
                problems: ["unresolved_indirect_call"]
            )
        )

        // A function without a name or a bound, and nothing found in it.
        let bare = try JSONDecoder().decode(
            ProjectFunctionSummaryResponse.self,
            from: Data(
                #"{"summary":{"function":"function:0x10000","name":null,"bound":null,"seeds":[],"calls":[],"imports":[],"strings":[],"problems":[]}}"#
                    .utf8
            )
        )
        XCTAssertEqual(
            bare.summary,
            ProjectFunctionSummary(
                function: "function:0x10000",
                name: nil,
                bound: nil,
                seeds: [],
                calls: [],
                imports: [],
                strings: [],
                problems: []
            )
        )
        // A call site accepts a JSON number and a decimal string too.
        let site = try JSONDecoder().decode(
            ProjectFunctionCallSite.self,
            from: Data(#"{"from":65540,"kind":"call","target":"function:0x10100","unresolved":false}"#.utf8)
        )
        XCTAssertEqual(site.from, 0x10004)
    }

    // MARK: - Request of the client

    func testSummaryPathKeepsTheProjectIdInOneSegment() throws {
        XCTAssertEqual(
            try DamselAPIClient.projectSummaryPath(projectId: summaryProjectPath, function: 0x10000),
            "api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel/summary/0x10000"
        )
        XCTAssertEqual(
            try DamselAPIClient.projectSummaryPath(
                projectId: "/work/my project/a+b.damsel",
                function: 0xffff_fff0_0700_4000
            ),
            "api/projects/%2Fwork%2Fmy%20project%2Fa%2Bb.damsel/summary/0xfffffff007004000"
        )
        XCTAssertThrowsError(try DamselAPIClient.projectSummaryPath(projectId: "", function: 0x10000)) { error in
            XCTAssertEqual(error as? DamselClientError, .invalidURL("project id"))
        }
    }

    func testClientAsksTheSummaryRoute() async throws {
        var captured: [CapturedSummaryRequest] = []
        SummaryURLProtocol.handler = { request in
            let url = try XCTUnwrap(request.url)
            captured.append(
                CapturedSummaryRequest(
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
            return (try XCTUnwrap(response), Data(summaryJSON.utf8))
        }
        let printedLine = "UI available at http://127.0.0.1:31337/#token=0a1b2c3d\n"
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(DamselServerProcess.parseReadyURL(from: printedLine)),
            session: Self.stubbedSession()
        )

        let answer = try await client.projectSummary(projectId: summaryProjectPath, function: 0x10000)

        XCTAssertEqual(answer.name, "walk")
        XCTAssertEqual(answer.calls.map(\.from), [0x10004, 0xffff_fff0_0700_4010])
        XCTAssertEqual(captured.map(\.method), ["GET"])
        XCTAssertEqual(
            captured.map(\.url),
            [
                "http://127.0.0.1:31337/api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel"
                    + "/summary/0x10000",
            ]
        )
        XCTAssertEqual(captured.map(\.token), ["0a1b2c3d"])
    }

    func testClientReportsAnUnknownFunction() async throws {
        SummaryURLProtocol.handler = { request in
            let response = HTTPURLResponse(
                url: try XCTUnwrap(request.url),
                statusCode: 404,
                httpVersion: nil,
                headerFields: ["Content-Type": "application/json"]
            )
            return (
                try XCTUnwrap(response),
                Data(
                    #"{"code":"function_not_found","message":"function not found: function:0x100000460","details":null}"#
                        .utf8
                )
            )
        }
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(URL(string: "http://127.0.0.1:31337/")),
            session: Self.stubbedSession()
        )

        do {
            _ = try await client.projectSummary(projectId: summaryProjectPath, function: Self.helper)
            XCTFail("A refused request must throw.")
        } catch {
            XCTAssertEqual(error.localizedDescription, Self.refusedFunction)
        }
    }

    /// A client that has no summary route refuses, so the fakes of the
    /// other tests need no change.
    func testClientWithoutTheRouteRefuses() async {
        let client = MinimalSummaryClient()
        do {
            _ = try await client.projectSummary(projectId: summaryProjectPath, function: 0x10)
            XCTFail("A client without the route must throw.")
        } catch {
            XCTAssertEqual(error as? DamselClientError, .invalidResponse)
        }
    }

    // MARK: - Rules of the section

    func testBoundRangeAndSize() {
        XCTAssertEqual(FunctionSummaryList.range(of: "0x10000-0x10040|stop=ret"), 0x10000..<0x10040)
        XCTAssertEqual(FunctionSummaryList.size(of: "0x10000-0x10040|stop=ret"), 0x40)
        XCTAssertEqual(FunctionSummaryList.stopReason(of: "0x10000-0x10040|stop=ret"), "ret")
        // An address above 2^53, and a range of one function without a
        // stop reason.
        XCTAssertEqual(
            FunctionSummaryList.range(of: "0xfffffff007004000-0xfffffff007004010"),
            0xffff_fff0_0700_4000..<0xffff_fff0_0700_4010
        )
        XCTAssertNil(FunctionSummaryList.stopReason(of: "0xfffffff007004000-0xfffffff007004010"))

        // No bound, a payload that is no range, or a range that ends
        // before it starts, has no size.
        for bound in [nil, "", "stop=ret", "0x10-", "0x10-zz|stop=ret", "0x40-0x10|stop=ret"] {
            XCTAssertNil(FunctionSummaryList.range(of: bound), bound ?? "nil")
            XCTAssertNil(FunctionSummaryList.size(of: bound), bound ?? "nil")
        }
        XCTAssertEqual(FunctionSummaryList.size(of: "0x10-0x10|stop=ret"), 0)

        XCTAssertEqual(FunctionSummaryList.sizeText(0), "0 bytes")
        XCTAssertEqual(FunctionSummaryList.sizeText(1), "1 byte")
        XCTAssertEqual(FunctionSummaryList.sizeText(64), "64 bytes")
    }

    func testCallTotalsAndStringAddresses() {
        func site(_ kind: String, unresolved: Bool = false) -> ProjectFunctionCallSite {
            ProjectFunctionCallSite(from: 0x10, kind: kind, target: "t", unresolved: unresolved)
        }
        XCTAssertNil(FunctionSummaryList.callTotalsText([]))
        XCTAssertEqual(
            FunctionSummaryList.callTotalsText([
                site("call"), site("data"), site("call"), site("indirect_call", unresolved: true), site("import"),
            ]),
            "2 call · 1 data · 1 import · 1 indirect_call"
        )
        XCTAssertNil(FunctionSummaryList.unresolvedText(0))
        XCTAssertEqual(FunctionSummaryList.unresolvedText(1), "1 reference has no known target")
        XCTAssertEqual(FunctionSummaryList.unresolvedText(3), "3 references have no known target")
        XCTAssertEqual(
            FunctionSummaryList.unresolvedCount([site("call"), site("indirect_call", unresolved: true)]),
            1
        )

        XCTAssertEqual(FunctionSummaryList.stringAddress(of: "string:0x10200"), 0x10200)
        XCTAssertEqual(FunctionSummaryList.stringAddress(of: "string:0xfffffff007004000"), 0xffff_fff0_0700_4000)
        for id in ["string:", "string:zz", "data:0x10", "0x10200", "string:0x"] {
            XCTAssertNil(FunctionSummaryList.stringAddress(of: id), id)
        }
    }

    func testRowLimit() {
        XCTAssertEqual(FunctionSummaryList.rowLimit, 50)
        let few = Array(0..<3)
        XCTAssertEqual(FunctionSummaryList.limited(few).shown, few)
        XCTAssertEqual(FunctionSummaryList.limited(few).hidden, 0)
        let many = Array(0..<80)
        XCTAssertEqual(FunctionSummaryList.limited(many).shown, Array(0..<50))
        XCTAssertEqual(FunctionSummaryList.limited(many).hidden, 30)
        XCTAssertEqual(FunctionSummaryList.moreText(hidden: 0), nil)
        XCTAssertEqual(FunctionSummaryList.moreText(hidden: 30), "30 more")
    }

    func testStatusTexts() {
        func make(_ function: UInt64?, _ load: ProjectFunctionSummaryLoad) -> ProjectFunctionSummaryState {
            var made = ProjectFunctionSummaryState()
            made.function = function
            made.load = load
            return made
        }
        // The load that shows is the load of the function of the
        // selection. Another function is still loading.
        XCTAssertEqual(FunctionSummaryList.load(of: make(0x10, .loaded), selection: 0x10), .loaded)
        XCTAssertEqual(FunctionSummaryList.load(of: make(0x10, .loaded), selection: 0x20), .loading)
        XCTAssertEqual(FunctionSummaryList.load(of: make(nil, .idle), selection: 0x20), .loading)
        XCTAssertEqual(FunctionSummaryList.load(of: make(0x10, .failed("no")), selection: 0x10), .failed("no"))
        XCTAssertEqual(FunctionSummaryList.load(of: make(0x10, .loaded), selection: nil), .idle)

        XCTAssertEqual(
            FunctionSummaryList.statusText(hasFunction: false, load: .idle),
            "Select an instruction inside a function to see its summary."
        )
        XCTAssertEqual(FunctionSummaryList.statusText(hasFunction: true, load: .idle), "Loading function summary...")
        XCTAssertEqual(
            FunctionSummaryList.statusText(hasFunction: true, load: .loading),
            "Loading function summary..."
        )
        XCTAssertEqual(FunctionSummaryList.statusText(hasFunction: true, load: .failed("refused")), "refused")
        XCTAssertNil(FunctionSummaryList.statusText(hasFunction: true, load: .loaded))
        XCTAssertEqual(FunctionSummaryList.syncDelayNanoseconds, 120_000_000)
    }

    // MARK: - Summary of the selection function

    @MainActor
    func testSummaryLoadsForTheSelectionFunction() async throws {
        let servers = SummaryServers()
        let (store, client) = try await openedStore(servers)
        await store.functionSummarySyncTask?.value

        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        XCTAssertEqual(store.selectionFunction?.start, Self.helper)
        XCTAssertEqual(store.functionSummary.function, Self.helper)
        XCTAssertEqual(store.functionSummary.load, .loaded)
        XCTAssertEqual(store.functionSummary.summary, summarySample(project: summaryProjectPath, of: Self.helper))
        XCTAssertNil(store.bannerMessage, "the section says it")
        let requests = await client.summaryRequests
        XCTAssertEqual(requests, [Self.helper])
    }

    /// A row of the same function asks nothing, a row of another function
    /// asks again after the wait.
    @MainActor
    func testSummaryFollowsTheFunctionOfTheSelection() async throws {
        let servers = SummaryServers()
        let (store, client) = try await openedStore(servers)
        await store.functionSummarySyncTask?.value
        var requests = await client.summaryRequests
        XCTAssertEqual(requests.count, 1)

        // Another row of the same function.
        let inside = try XCTUnwrap(store.disassembly?.instructions.first { $0.address == Self.middle })
        XCTAssertTrue(store.selectInstruction(inside))
        await store.functionSummarySyncTask?.value
        XCTAssertEqual(store.functionSummary.function, Self.helper)
        XCTAssertEqual(store.functionSummary.summary?.name, "helper")
        requests = await client.summaryRequests
        XCTAssertEqual(requests.count, 1, "the same function is not asked again")

        // A row of another function.
        let outside = try XCTUnwrap(store.disassembly?.instructions.first { $0.address == Self.other })
        XCTAssertTrue(store.selectInstruction(outside))
        XCTAssertEqual(store.selectionFunction?.start, Self.other)
        await store.functionSummarySyncTask?.value
        XCTAssertEqual(store.functionSummary.function, Self.other)
        XCTAssertEqual(store.functionSummary.load, .loaded)
        XCTAssertEqual(store.functionSummary.summary, summarySample(project: summaryProjectPath, of: Self.other))
        requests = await client.summaryRequests
        XCTAssertEqual(requests, [Self.helper, Self.other])
    }

    /// Selections in a row, across functions, send one request: for the
    /// function of the last selection. The section keeps the older
    /// function while the check waits.
    @MainActor
    func testQuickSelectionsAskOnceForTheLastFunction() async throws {
        let servers = SummaryServers()
        let (store, client) = try await openedStore(servers)
        await store.functionSummarySyncTask?.value
        let gate = SummaryDelayGate()
        store.functionSummarySyncDelay = { await gate.wait() }

        let outside = try XCTUnwrap(store.disassembly?.instructions.first { $0.address == Self.other })
        let home = try XCTUnwrap(store.disassembly?.instructions.first { $0.address == Self.helper })
        XCTAssertTrue(store.selectInstruction(outside))
        XCTAssertTrue(store.selectInstruction(home))
        XCTAssertTrue(store.selectInstruction(outside))
        let last = try XCTUnwrap(store.functionSummarySyncTask)

        let waiting = await summaryWaitUntil { gate.waitingCount == 1 }
        XCTAssertTrue(waiting, "only the newest check waits, the others were ended")
        XCTAssertEqual(store.functionSummary.function, Self.helper)
        var requests = await client.summaryRequests
        XCTAssertEqual(requests.count, 1, "nothing is asked while the check waits")

        gate.releaseAll()
        await last.value

        XCTAssertEqual(store.functionSummary.function, Self.other)
        XCTAssertEqual(store.functionSummary.load, .loaded)
        requests = await client.summaryRequests
        XCTAssertEqual(requests, [Self.helper, Self.other])
    }

    // MARK: - Stale answers

    @MainActor
    func testAnswerForAnotherFunctionIsDropped() async throws {
        let servers = SummaryServers()
        let (store, client) = try await openedStore(servers)
        await store.functionSummarySyncTask?.value
        store.functionSummarySyncDelay = {}

        // The summary of the other function is on its way.
        await client.holdNextRequest()
        let outside = try XCTUnwrap(store.disassembly?.instructions.first { $0.address == Self.other })
        XCTAssertTrue(store.selectInstruction(outside))
        let first = try XCTUnwrap(store.functionSummarySyncTask)
        let waiting = await summaryWaitUntil { await client.isWaiting }
        XCTAssertTrue(waiting)
        XCTAssertEqual(store.functionSummary.function, Self.other)
        XCTAssertEqual(store.functionSummary.load, .loading)

        // The selection goes back before the answer comes.
        let home = try XCTUnwrap(store.disassembly?.instructions.first { $0.address == Self.helper })
        XCTAssertTrue(store.selectInstruction(home))
        await store.functionSummarySyncTask?.value
        XCTAssertEqual(store.functionSummary.function, Self.helper)
        XCTAssertEqual(store.functionSummary.summary?.name, "helper")

        await client.release()
        await first.value

        XCTAssertEqual(store.functionSummary.function, Self.helper, "the older answer is dropped")
        XCTAssertEqual(store.functionSummary.summary?.name, "helper")
        XCTAssertEqual(store.functionSummary.load, .loaded)
    }

    @MainActor
    func testAnswerForAnotherProjectIsDropped() async throws {
        let servers = SummaryServers()
        let (store, client) = try await openedStore(servers)
        await store.functionSummarySyncTask?.value
        store.functionSummarySyncDelay = {}

        await client.holdNextRequest()
        let outside = try XCTUnwrap(store.disassembly?.instructions.first { $0.address == Self.other })
        XCTAssertTrue(store.selectInstruction(outside))
        let first = try XCTUnwrap(store.functionSummarySyncTask)
        let waiting = await summaryWaitUntil { await client.isWaiting }
        XCTAssertTrue(waiting)

        // The other project is asked for its own function.
        await store.openProject(URL(fileURLWithPath: otherSummaryProjectPath))
        XCTAssertEqual(store.project?.id, otherSummaryProjectPath)
        // A sync started during the open may already be asking; a later
        // one then finds the request on its way and returns at once. So
        // wait for the answer, not for the last sync.
        let answered = await summaryWaitUntil { store.functionSummary.load == .loaded }
        XCTAssertTrue(answered)
        XCTAssertEqual(store.functionSummary.summary?.name, "from_other_project")
        await client.release()
        await first.value

        XCTAssertEqual(
            store.functionSummary.summary?.name,
            "from_other_project",
            "the answer for the first project is dropped"
        )
        XCTAssertEqual(store.functionSummary.function, Self.helper)
        let other = try XCTUnwrap(servers.client(ofProject: otherSummaryProjectPath))
        let otherRequests = await other.summaryRequests
        XCTAssertEqual(otherRequests, [Self.helper])
    }

    // MARK: - Refusals

    @MainActor
    func testRefusalShowsTheServerMessageInTheSection() async throws {
        let servers = SummaryServers()
        let (store, client) = try await openedStore(servers)
        await store.functionSummarySyncTask?.value
        await client.refuse(summaryRefusal(404, "function_not_found", "function not found: function:0x100000468"))

        let outside = try XCTUnwrap(store.disassembly?.instructions.first { $0.address == Self.other })
        XCTAssertTrue(store.selectInstruction(outside))
        await store.functionSummarySyncTask?.value

        XCTAssertEqual(store.functionSummary.function, Self.other)
        XCTAssertEqual(
            store.functionSummary.load,
            .failed("function_not_found: function not found: function:0x100000468")
        )
        XCTAssertNil(store.functionSummary.summary)
        XCTAssertNil(store.bannerMessage, "the section says it")

        // Selecting again does not ask again after a refusal, Try Again
        // does. (The sample function holds one row only, so there is no
        // other instruction inside it to move to.)
        var requests = await client.summaryRequests
        XCTAssertEqual(requests.count, 2)
        let again = try XCTUnwrap(store.disassembly?.instructions.first { $0.address == Self.other })
        XCTAssertTrue(store.selectInstruction(again))
        await store.functionSummarySyncTask?.value
        requests = await client.summaryRequests
        XCTAssertEqual(requests.count, 2)
        XCTAssertEqual(
            store.functionSummary.load,
            .failed("function_not_found: function not found: function:0x100000468")
        )

        await client.refuse(nil)
        await store.retryFunctionSummary()
        XCTAssertEqual(store.functionSummary.load, .loaded)
        XCTAssertEqual(store.functionSummary.summary?.name, "other")
        requests = await client.summaryRequests
        XCTAssertEqual(requests, [Self.helper, Self.other, Self.other])
    }

    @MainActor
    func testWithoutAProjectNothingIsAsked() async {
        let client = SummaryClient(projectId: nil)
        let store = WorkbenchStore(client: client, loadedImage: sampleSummaryImage())

        await store.syncFunctionSummary()
        await store.retryFunctionSummary()

        XCTAssertEqual(store.functionSummary, ProjectFunctionSummaryState())
        let requests = await client.summaryRequests
        XCTAssertEqual(requests, [])
    }

    // MARK: - Rename and name filter

    /// A rename of the function that the section shows asks again, and
    /// the section shows the new name. A rename of another function does
    /// not.
    @MainActor
    func testRenameOfTheShownFunctionAsksAgain() async throws {
        let servers = SummaryServers()
        let (store, client) = try await openedStore(servers)
        await store.functionSummarySyncTask?.value
        XCTAssertEqual(store.functionSummary.summary?.name, "helper")

        let otherRenamed = await store.renameFunction(Self.other, to: "elsewhere")
        XCTAssertTrue(otherRenamed)
        var requests = await client.summaryRequests
        XCTAssertEqual(requests.count, 1)

        let renamed = await store.renameFunction(Self.helper, to: "assist")
        XCTAssertTrue(renamed)
        XCTAssertEqual(store.functionSummary.function, Self.helper)
        XCTAssertEqual(store.functionSummary.load, .loaded)
        XCTAssertEqual(store.functionSummary.summary?.name, "assist")
        requests = await client.summaryRequests
        XCTAssertEqual(requests, [Self.helper, Self.helper])
    }

    /// A name filter hides the Functions list from the selection. The
    /// section stays while the same instruction is selected, and goes
    /// when another one is.
    @MainActor
    func testNameFilterKeepsTheSummaryForTheSameInstruction() async throws {
        let servers = SummaryServers()
        let (store, client) = try await openedStore(servers)
        await store.functionSummarySyncTask?.value

        store.functionFilterText = "hel"
        await store.loadProjectFunctions()
        await store.functionSummarySyncTask?.value

        XCTAssertNil(store.selectionFunction, "the filter hides the function of the selection")
        XCTAssertEqual(store.functionSummary.function, Self.helper)
        XCTAssertEqual(store.functionSummary.load, .loaded)
        var requests = await client.summaryRequests
        XCTAssertEqual(requests.count, 1)

        let inside = try XCTUnwrap(store.disassembly?.instructions.first { $0.address == Self.middle })
        XCTAssertTrue(store.selectInstruction(inside))
        await store.functionSummarySyncTask?.value

        XCTAssertEqual(store.functionSummary, ProjectFunctionSummaryState())
        requests = await client.summaryRequests
        XCTAssertEqual(requests.count, 1)
    }

    // MARK: - Fixtures

    /// A store with the project at `path` open, and the stand-in client
    /// of that project. Its first server is not started, as at the launch
    /// of the app.
    @MainActor
    private func openedStore(
        _ servers: SummaryServers,
        project path: String = summaryProjectPath
    ) async throws -> (WorkbenchStore, SummaryClient) {
        let store = WorkbenchStore(
            serverProcess: servers.makeServer(),
            client: nil,
            makeServerProcess: { servers.makeServer() },
            makeClient: { servers.makeClient(for: $0) }
        )
        // No real wait: the syncs during the open find no function yet,
        // so they ask nothing. A test that needs the wait sets its own.
        store.functionSummarySyncDelay = {}
        await store.openProject(URL(fileURLWithPath: path))
        XCTAssertEqual(store.project?.id, path)
        XCTAssertNil(store.bannerMessage)
        return (store, try XCTUnwrap(servers.client(ofProject: path)))
    }

    private static func stubbedSession() -> URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [SummaryURLProtocol.self]
        return URLSession(configuration: configuration)
    }
}

// MARK: - Sample answers

/// The ids of the sample projects: the full paths of their folders.
private let summaryProjectPath = "/damsel-tests/projects/sample.damsel"
private let otherSummaryProjectPath = "/damsel-tests/projects/other.damsel"

/// The start addresses of the two functions of the sample listing.
private let summaryHelper: UInt64 = 0x100000460
private let summaryOther: UInt64 = 0x100000468

/// The answer of `GET /api/projects/{id}/summary/{function}`: a function
/// with a bound, two call sites (one at an address above 2^53 that
/// arrives as an exact hex string), an import, a string and a problem.
private let summaryJSON = #"""
{
  "summary": {
    "function": "function:0x10000",
    "name": "walk",
    "bound": "0x10000-0x10040|stop=ret",
    "seeds": ["symbol", "call_target"],
    "calls": [
      {"from": "0x10004", "kind": "call", "target": "function:0x10100", "unresolved": false},
      {"from": "0xfffffff007004010", "kind": "indirect_call", "target": "register:x8", "unresolved": true}
    ],
    "imports": ["_puts"],
    "strings": ["string:0x10200"],
    "problems": ["unresolved_indirect_call"]
  }
}
"""#

/// What the stand-in server answers for the function at `function`.
/// `name` replaces the default name, so a test can tell two answers apart.
private func summarySample(
    project: String?,
    of function: UInt64,
    name: String? = nil
) -> ProjectFunctionSummary {
    if project == otherSummaryProjectPath {
        return ProjectFunctionSummary(
            function: "function:" + AddressValue(function).requestString,
            name: "from_other_project",
            bound: nil,
            seeds: ["symbol"],
            calls: [],
            imports: [],
            strings: [],
            problems: []
        )
    }
    switch function {
    case summaryHelper:
        return ProjectFunctionSummary(
            function: "function:0x100000460",
            name: name ?? "helper",
            bound: "0x100000460-0x100000468|stop=ret",
            seeds: ["symbol", "call_target"],
            calls: [
                ProjectFunctionCallSite(from: 0x100000460, kind: "data", target: "data:0x100004000", unresolved: false),
                ProjectFunctionCallSite(
                    from: 0x100000464,
                    kind: "call",
                    target: "function:0x100010000",
                    unresolved: false
                ),
                ProjectFunctionCallSite(
                    from: 0x100000464,
                    kind: "indirect_call",
                    target: "register:x8",
                    unresolved: true
                ),
            ],
            imports: ["_puts"],
            strings: ["string:0x100004000"],
            problems: ["unresolved_indirect_call"]
        )
    default:
        return ProjectFunctionSummary(
            function: "function:" + AddressValue(function).requestString,
            name: name ?? "other",
            bound: nil,
            seeds: ["call_target"],
            calls: [],
            imports: [],
            strings: [],
            problems: []
        )
    }
}

/// The functions the Functions list of the sample projects holds.
private func sampleSummaryFunctions() -> [ProjectFunction] {
    [
        ProjectFunction(address: summaryHelper, name: "helper"),
        ProjectFunction(address: summaryOther, name: "other"),
    ]
}

private func sampleSummaryImage() -> ImageUploadResponse {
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
private func summaryRefusal(_ status: Int, _ code: String, _ message: String) -> DamselClientError {
    .httpStatus(status, DamselAPIErrorResponse(code: code, message: message, details: nil))
}

/// The annotation that the stand-in server stores for a rename.
private func summaryRename(_ address: UInt64, _ value: String) -> ProjectAnnotation {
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
private final class SummaryDelayGate {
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
private func summaryWaitUntil(_ condition: @MainActor () async -> Bool) async -> Bool {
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
private final class SummaryServers {
    private(set) var servers: [SummaryServer] = []
    private var clients: [String: SummaryClient] = [:]

    func makeServer() -> SummaryServer {
        let url = URL(string: "http://127.0.0.1:\(36_000 + servers.count)/")!
        let server = SummaryServer(url: url)
        servers.append(server)
        return server
    }

    func makeClient(for url: URL) -> SummaryClient {
        var bound: String?
        if let server = servers.first(where: { $0.url == url }), let last = server.startedProjects.last {
            bound = last
        }
        let client = SummaryClient(projectId: bound)
        clients[bound ?? ""] = client
        return client
    }

    /// The client of the server that was started with the folder `path`.
    func client(ofProject path: String) -> SummaryClient? {
        clients[path]
    }
}

/// A server that starts at once and keeps the project of each start.
private final class SummaryServer: DamselServerStarting, @unchecked Sendable {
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

/// Answers as the server of one project does. The next summary request
/// can be made to wait until it is released, for about five seconds at
/// most. A refusal that was set is thrown in place of the answer. Every
/// request is kept, by the start address of its function.
private actor SummaryClient: WorkbenchAPIClient {
    private let projectId: String?
    private var holdsNext = false
    private var held = false
    private var waiting = 0
    private var refusal: DamselClientError?
    /// The names that renames gave.
    private var renames: [UInt64: String] = [:]
    private var renameHistory: [(address: UInt64, value: String, previous: String?)] = []
    private(set) var summaryRequests: [UInt64] = []

    init(projectId: String?) {
        self.projectId = projectId
    }

    /// Makes the next summary request wait until `release` is called.
    func holdNextRequest() {
        holdsNext = true
    }

    func release() {
        held = false
    }

    var isWaiting: Bool {
        waiting > 0
    }

    /// Refuses the summary requests with `error`, or answers them again
    /// for nil.
    func refuse(_ error: DamselClientError?) {
        refusal = error
    }

    private func checkProject(_ id: String) throws {
        guard id == projectId else {
            throw summaryRefusal(404, "project_not_found", "no analysed project with this id")
        }
    }

    // MARK: Image routes

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        sampleSummaryImage()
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
            project: ProjectSession(id: projectId, name: "sample", sources: [], image: sampleSummaryImage())
        )
    }

    func projectFunctions(projectId: String, query: ProjectFunctionsQuery) async throws -> [ProjectFunction] {
        try checkProject(projectId)
        return sampleSummaryFunctions()
    }

    func addProjectAnnotation(
        projectId: String,
        request payload: ProjectAnnotationRequest
    ) async throws -> ProjectAnnotation {
        try checkProject(projectId)
        guard payload.kind == "rename", let address = AddressValue(text: payload.function)?.rawValue else {
            throw summaryRefusal(400, "invalid_args", "only renames of an address are known")
        }
        renameHistory.append((address: address, value: payload.value, previous: renames[address]))
        renames[address] = payload.value
        return summaryRename(address, payload.value)
    }

    func undoProjectAnnotation(projectId: String) async throws -> ProjectAnnotation? {
        try checkProject(projectId)
        guard let last = renameHistory.popLast() else {
            return nil
        }
        renames[last.address] = last.previous
        return summaryRename(last.address, last.value)
    }

    func projectSummary(projectId: String, function: UInt64) async throws -> ProjectFunctionSummary {
        summaryRequests.append(function)
        try checkProject(projectId)
        if let refusal {
            throw refusal
        }
        let answer = summarySample(project: self.projectId, of: function, name: renames[function])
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
private final class MinimalSummaryClient: WorkbenchAPIClient {
    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        sampleSummaryImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        throw DamselClientError.invalidResponse
    }
}

/// One request as the stand-in URL protocol saw it.
private struct CapturedSummaryRequest {
    let method: String
    let url: String
    let token: String?
}

private final class SummaryURLProtocol: URLProtocol {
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

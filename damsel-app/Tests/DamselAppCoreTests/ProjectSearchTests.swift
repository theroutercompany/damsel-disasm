import Foundation
import XCTest
@testable import DamselAppCore

/// The Search list of an open project (issue 489): the answer of the
/// search route, the request of the client, the rules of the list, the
/// store flow against a stand-in server, and the command.
final class ProjectSearchTests: XCTestCase {
    private static let helper: UInt64 = 0x100000460
    /// An address that the sample listing does not hold.
    private static let far: UInt64 = 0x100000904

    private static let needsProject =
        "Open an analysed project first. The search reads a project."
    private static let refusedQuery = "invalid_args: the query has more than 128 characters"

    override func tearDown() {
        SearchURLProtocol.handler = nil
        super.tearDown()
    }

    // MARK: - Answer of the server

    func testSearchAnswer() throws {
        let answer = try JSONDecoder().decode(ProjectSearchResponse.self, from: Data(searchPageJSON.utf8))

        XCTAssertEqual(
            answer,
            ProjectSearchResponse(
                results: [
                    ProjectSearchHit(kind: "function", name: "malloc", address: 0x100000460),
                    // A function above 2^53 arrives as an exact hex string.
                    ProjectSearchHit(kind: "function", name: "main", address: 0xffff_fff0_0700_4000),
                    // A symbol and an import have no address.
                    ProjectSearchHit(kind: "symbol", name: "_malloc_zone", address: nil),
                    ProjectSearchHit(kind: "import", name: "_malloc", address: nil),
                ],
                count: 4,
                total: 9,
                truncated: false
            )
        )

        let cut = try JSONDecoder().decode(
            ProjectSearchResponse.self,
            from: Data(#"{"mode":"fuzzy","results":[],"count":0,"total":0,"truncated":true}"#.utf8)
        )
        XCTAssertEqual(cut, ProjectSearchResponse(results: [], count: 0, total: 0, truncated: true))
    }

    /// The fields of a hit that the list does not use do not matter, and
    /// a hit without a kind still decodes.
    func testSearchHitWithoutAKindDecodes() throws {
        let hit = try JSONDecoder().decode(
            ProjectSearchHit.self,
            from: Data(#"{"kind":null,"name":"x","score":3,"ranges":[[0,1]]}"#.utf8)
        )
        XCTAssertEqual(hit, ProjectSearchHit(kind: nil, name: "x", address: nil))
    }

    // MARK: - Request of the client

    func testSearchPathKeepsTheProjectIdInOneSegment() throws {
        XCTAssertEqual(
            try DamselAPIClient.projectSearchPath(
                projectId: searchProjectPath,
                query: ProjectSearchQuery(text: "malloc", limit: 100)
            ),
            "api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel/search?mode=fuzzy&q=malloc&limit=100"
        )
        // A space, a plus, a slash and a non-ASCII letter are encoded in
        // full, so the server reads the text that was typed.
        XCTAssertEqual(
            try DamselAPIClient.projectSearchPath(
                projectId: "/work/my project/a+b.damsel",
                query: ProjectSearchQuery(text: "operator+ a/b \u{e9}", limit: 5)
            ),
            "api/projects/%2Fwork%2Fmy%20project%2Fa%2Bb.damsel/search?mode=fuzzy"
                + "&q=operator%2B%20a%2Fb%20%C3%A9&limit=5"
        )
        XCTAssertThrowsError(
            try DamselAPIClient.projectSearchPath(
                projectId: "",
                query: ProjectSearchQuery(text: "x", limit: 1)
            )
        ) { error in
            XCTAssertEqual(error as? DamselClientError, .invalidURL("project id"))
        }
    }

    func testClientAsksTheSearchRoute() async throws {
        var captured: [CapturedSearchRequest] = []
        SearchURLProtocol.handler = { request in
            let url = try XCTUnwrap(request.url)
            captured.append(
                CapturedSearchRequest(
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
            return (try XCTUnwrap(response), Data(searchPageJSON.utf8))
        }
        let printedLine = "UI available at http://127.0.0.1:31337/#token=0a1b2c3d\n"
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(DamselServerProcess.parseReadyURL(from: printedLine)),
            session: Self.stubbedSession()
        )

        let answer = try await client.projectSearch(
            projectId: searchProjectPath,
            query: ProjectSearchQuery(text: "mal loc", limit: 100)
        )

        XCTAssertEqual(answer.results.map(\.name), ["malloc", "main", "_malloc_zone", "_malloc"])
        XCTAssertEqual(answer.total, 9)
        XCTAssertEqual(captured.map(\.method), ["GET"])
        XCTAssertEqual(
            captured.map(\.url),
            [
                "http://127.0.0.1:31337/api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel"
                    + "/search?mode=fuzzy&q=mal%20loc&limit=100",
            ]
        )
        XCTAssertEqual(captured.map(\.token), ["0a1b2c3d"])
    }

    func testClientReportsARefusedQuery() async throws {
        SearchURLProtocol.handler = { request in
            let response = HTTPURLResponse(
                url: try XCTUnwrap(request.url),
                statusCode: 400,
                httpVersion: nil,
                headerFields: ["Content-Type": "application/json"]
            )
            return (
                try XCTUnwrap(response),
                Data(#"{"code":"invalid_args","message":"the query has more than 128 characters","details":null}"#.utf8)
            )
        }
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(URL(string: "http://127.0.0.1:31337/")),
            session: Self.stubbedSession()
        )

        do {
            _ = try await client.projectSearch(
                projectId: searchProjectPath,
                query: ProjectSearchQuery(text: String(repeating: "a", count: 129), limit: 100)
            )
            XCTFail("A refused request must throw.")
        } catch {
            XCTAssertEqual(error.localizedDescription, Self.refusedQuery)
        }
    }

    /// A client that has no search route refuses, so the fakes of the
    /// other tests need no change.
    func testClientWithoutTheRouteRefuses() async {
        let client = MinimalSearchClient()
        do {
            _ = try await client.projectSearch(
                projectId: searchProjectPath,
                query: ProjectSearchQuery(text: "x", limit: 1)
            )
            XCTFail("A client without the route must throw.")
        } catch {
            XCTAssertEqual(error as? DamselClientError, .invalidResponse)
        }
    }

    // MARK: - Rules of the list

    func testSearchTextIsTheTrimmedText() {
        XCTAssertNil(ProjectSearchList.searchText(""))
        XCTAssertNil(ProjectSearchList.searchText("  \t\n"))
        XCTAssertEqual(ProjectSearchList.searchText("  malloc "), "malloc")
        XCTAssertEqual(ProjectSearchList.searchText("m"), "m")
        XCTAssertEqual(ProjectSearchList.searchText("a b"), "a b")
    }

    func testQueryAsksFiftyToFiveHundredAtMost() {
        XCTAssertEqual(ProjectSearchList.query(text: "x"), ProjectSearchQuery(text: "x", limit: ProjectSearchList.limit))
        XCTAssertTrue((1...500).contains(ProjectSearchList.limit))
    }

    func testRowsAndTexts() {
        let function = ProjectSearchHit(kind: "function", name: "helper", address: 0x100000460)
        let symbol = ProjectSearchHit(kind: "symbol", name: "_target", address: nil)
        let importHit = ProjectSearchHit(kind: "import", name: "_malloc", address: nil)
        let unknown = ProjectSearchHit(kind: nil, name: "x", address: nil)

        XCTAssertEqual(ProjectSearchList.rowDetail(for: function, address: "0x100000460"), "Function · 0x100000460")
        XCTAssertEqual(ProjectSearchList.rowDetail(for: symbol, address: nil), "Symbol")
        XCTAssertEqual(ProjectSearchList.rowDetail(for: importHit, address: nil), "Import")
        XCTAssertEqual(ProjectSearchList.rowDetail(for: unknown, address: nil), "Name")

        XCTAssertEqual(ProjectSearchList.countText(shown: 4, total: 9, truncated: true), "4 of 9")
        XCTAssertEqual(ProjectSearchList.countText(shown: 4, total: 4, truncated: false), "4")
        XCTAssertEqual(ProjectSearchList.countText(shown: 0, total: nil, truncated: false), "")
        // The project has more names than one search reads.
        XCTAssertEqual(ProjectSearchList.countText(shown: 100, total: 100, truncated: true), "100 or more")
    }

    func testStatusLine() {
        func status(
            project: Bool = true,
            text: String = "mal",
            load: ProjectSearchLoad,
            rows: Int = 0
        ) -> String? {
            ProjectSearchList.statusText(hasProject: project, text: text, load: load, rowsShown: rows)
        }

        XCTAssertEqual(status(project: false, load: .idle), ProjectSearchList.needsProjectReason)
        XCTAssertEqual(status(text: "  ", load: .idle), ProjectSearchList.hintText)
        XCTAssertEqual(status(load: .loading), ProjectSearchList.searchingText)
        XCTAssertNil(status(load: .loading, rows: 3), "the rows of the last answer stay while the next comes")
        XCTAssertEqual(status(load: .loaded), ProjectSearchList.noMatchText)
        XCTAssertNil(status(load: .loaded, rows: 2))
        XCTAssertEqual(status(load: .failed("invalid_args: nope")), "invalid_args: nope")
    }

    func testNavigatorHasASearchChoice() {
        XCTAssertEqual(ProjectNavigator.allCases.map(\.title), ["Functions", "Strings", "Search", "Coverage", "Bytes", "Imports", "Sections"])
        XCTAssertEqual(ProjectNavigator.search.rawValue, "search")
    }

    // MARK: - Store flow

    /// Typing waits for a pause, asks once for the last text and lists
    /// the hits in the order of the server.
    @MainActor
    func testTypingAsksOnceAfterThePauseAndListsTheAnswer() async throws {
        let servers = SearchServers()
        let (store, client) = try await openedStore(servers)
        let gate = SearchDelayGate()
        store.projectSearchDelay = { await gate.wait() }
        XCTAssertEqual(store.projectSearchLoad, .idle)

        store.projectSearchText = "h"
        store.projectSearchText = "he"
        store.projectSearchText = "  hel "
        let task = try XCTUnwrap(store.projectSearchTask)
        let waiting = await searchWaitUntil { gate.waitingCount == 1 }
        XCTAssertTrue(waiting)
        var requests = await client.requests
        XCTAssertEqual(requests, [], "nothing is sent during the pause")
        XCTAssertEqual(store.projectSearchLoad, .loading)

        gate.releaseAll()
        await task.value

        requests = await client.requests
        XCTAssertEqual(requests, [ProjectSearchQuery(text: "hel", limit: ProjectSearchList.limit)])
        let projectIDs = await client.projectIDs
        XCTAssertEqual(projectIDs, [searchProjectPath])
        XCTAssertEqual(store.projectSearchHits, searchSampleAnswers["hel"]?.results)
        XCTAssertEqual(store.projectSearchTotal, 2)
        XCTAssertFalse(store.projectSearchTruncated)
        XCTAssertEqual(store.projectSearchLoad, .loaded)
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(gate.waitingCount, 0)
    }

    @MainActor
    func testTruncatedAnswerSaysSo() async throws {
        let servers = SearchServers()
        let (store, _) = try await openedStore(servers)
        let gate = SearchDelayGate()
        store.projectSearchDelay = { await gate.wait() }

        try await search("e", in: store, gate: gate)

        XCTAssertEqual(store.projectSearchHits.count, 2)
        XCTAssertEqual(store.projectSearchTotal, 7)
        XCTAssertTrue(store.projectSearchTruncated)
    }

    /// A text without a letter asks nothing and empties the list.
    @MainActor
    func testBlankTextAsksNothingAndEmptiesTheList() async throws {
        let servers = SearchServers()
        let (store, client) = try await openedStore(servers)
        let gate = SearchDelayGate()
        store.projectSearchDelay = { await gate.wait() }
        try await search("hel", in: store, gate: gate)
        XCTAssertEqual(store.projectSearchHits.count, 2)

        store.projectSearchText = "   "

        XCTAssertNil(store.projectSearchTask)
        XCTAssertEqual(store.projectSearchHits, [])
        XCTAssertNil(store.projectSearchTotal)
        XCTAssertFalse(store.projectSearchTruncated)
        XCTAssertEqual(store.projectSearchLoad, .idle)
        let requests = await client.requests
        XCTAssertEqual(requests.count, 1)
        XCTAssertEqual(gate.waitingCount, 0)
    }

    /// A refusal shows the message of the server in the list and keeps
    /// the banner empty.
    @MainActor
    func testRefusalShowsTheMessageInTheList() async throws {
        let servers = SearchServers()
        let (store, client) = try await openedStore(servers)
        let gate = SearchDelayGate()
        store.projectSearchDelay = { await gate.wait() }
        await client.refuse(searchRefusal(400, "invalid_args", "the query has more than 128 characters"))

        try await search("hel", in: store, gate: gate)

        XCTAssertEqual(store.projectSearchLoad, .failed(Self.refusedQuery))
        XCTAssertEqual(store.projectSearchHits, [])
        XCTAssertNil(store.bannerMessage)

        // The next text is asked for again.
        await client.refuse(nil)
        try await search("mal", in: store, gate: gate)
        XCTAssertEqual(store.projectSearchLoad, .loaded)
        XCTAssertEqual(store.projectSearchHits.map(\.name), ["_malloc"])
    }

    /// The answer for a text that was replaced while it was on its way is
    /// dropped, also when the server does not stop.
    @MainActor
    func testAnswerForAReplacedTextIsDropped() async throws {
        let servers = SearchServers()
        let (store, client) = try await openedStore(servers)
        let gate = SearchDelayGate()
        store.projectSearchDelay = { await gate.wait() }
        await client.hold(text: "hel")

        store.projectSearchText = "hel"
        let first = try XCTUnwrap(store.projectSearchTask)
        let firstWaits = await searchWaitUntil { gate.waitingCount == 1 }
        XCTAssertTrue(firstWaits)
        gate.releaseAll()
        let held = await searchWaitUntil { await client.isWaiting }
        XCTAssertTrue(held, "the request for the first text is on its way")

        store.projectSearchText = "mal"
        let second = try XCTUnwrap(store.projectSearchTask)
        let secondWaits = await searchWaitUntil { gate.waitingCount == 1 }
        XCTAssertTrue(secondWaits)
        gate.releaseAll()
        await second.value
        XCTAssertEqual(store.projectSearchHits.map(\.name), ["_malloc"])

        await client.release()
        await first.value

        XCTAssertEqual(store.projectSearchHits.map(\.name), ["_malloc"], "the old answer did not replace the new one")
        XCTAssertEqual(store.projectSearchLoad, .loaded)
        XCTAssertEqual(store.projectSearchTotal, 1)
    }

    /// Another project starts with an empty list, and an answer for the
    /// project that was shown is dropped.
    @MainActor
    func testAnotherProjectStartsEmptyAndDropsALateAnswer() async throws {
        let servers = SearchServers()
        let (store, client) = try await openedStore(servers)
        let gate = SearchDelayGate()
        store.projectSearchDelay = { await gate.wait() }
        try await search("mal", in: store, gate: gate)
        XCTAssertEqual(store.projectSearchHits.count, 1)

        await client.hold(text: "hel")
        store.projectSearchText = "hel"
        let late = try XCTUnwrap(store.projectSearchTask)
        let waits = await searchWaitUntil { gate.waitingCount == 1 }
        XCTAssertTrue(waits)
        gate.releaseAll()
        let held = await searchWaitUntil { await client.isWaiting }
        XCTAssertTrue(held)

        await store.openProject(URL(fileURLWithPath: otherSearchProjectPath))
        XCTAssertEqual(store.project?.id, otherSearchProjectPath)
        XCTAssertEqual(store.projectSearchText, "")
        XCTAssertEqual(store.projectSearchHits, [])
        XCTAssertNil(store.projectSearchTotal)
        XCTAssertEqual(store.projectSearchLoad, .idle)

        await client.release()
        await late.value

        XCTAssertEqual(store.projectSearchHits, [], "the answer of the first project is dropped")
        XCTAssertEqual(store.projectSearchLoad, .idle)
    }

    @MainActor
    func testWithoutAProjectNothingIsAsked() async throws {
        let client = SearchClient(projectId: nil)
        let store = WorkbenchStore(client: client)
        let gate = SearchDelayGate()
        store.projectSearchDelay = { await gate.wait() }

        store.projectSearchText = "hel"

        XCTAssertNil(store.projectSearchTask)
        XCTAssertEqual(store.projectSearchLoad, .idle)
        XCTAssertEqual(gate.waitingCount, 0)
        let requests = await client.requests
        XCTAssertEqual(requests, [])
    }

    // MARK: - Jump

    /// A function hit goes to its address on the jump path, and Back
    /// returns.
    @MainActor
    func testOpeningAFunctionHitJumpsToItsAddressAndBackReturns() async throws {
        let servers = SearchServers()
        let (store, _) = try await openedStore(servers)
        let hit = ProjectSearchHit(kind: "function", name: "far", address: Self.far)
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        XCTAssertEqual(store.backAddressRoutes, [])

        let opened = await store.openProjectSearchHit(hit)

        XCTAssertTrue(opened)
        XCTAssertEqual(store.selectedInstruction?.address, Self.far)
        XCTAssertEqual(store.backAddressRoutes, [Self.helper])

        await store.navigateBack()
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        XCTAssertEqual(store.forwardAddressRoutes, [Self.far])
    }

    /// A symbol has no address in the answer: it is decoded by its name,
    /// as a symbol of the palette is.
    @MainActor
    func testOpeningASymbolHitDecodesItByName() async throws {
        let servers = SearchServers()
        let (store, client) = try await openedStore(servers)
        let hit = ProjectSearchHit(kind: "symbol", name: "_target", address: nil)

        let opened = await store.openProjectSearchHit(hit)

        XCTAssertTrue(opened)
        let targets = await client.disassemblyTargets
        XCTAssertEqual(targets.last, DisasmTarget(kind: .symbol, value: "_target"))
        XCTAssertEqual(store.disassembly?.instructions.first?.address, 0x100000900)
        XCTAssertNil(store.bannerMessage)
    }

    /// An import has no address in this binary: nothing is asked and no
    /// banner shows.
    @MainActor
    func testOpeningAnImportHitAsksNothingAndShowsNoBanner() async throws {
        let servers = SearchServers()
        let (store, client) = try await openedStore(servers)
        let before = await client.disassemblyTargets
        let hit = ProjectSearchHit(kind: "import", name: "_printf", address: nil)

        let opened = await store.openProjectSearchHit(hit)

        XCTAssertFalse(opened)
        let after = await client.disassemblyTargets
        XCTAssertEqual(after, before)
        XCTAssertNil(store.bannerMessage)
    }

    // MARK: - Command

    @MainActor
    func testShowSearchChoosesTheListAndAsksNothing() async throws {
        let servers = SearchServers()
        let (store, client) = try await openedStore(servers)
        XCTAssertEqual(store.projectNavigator, .functions)

        await store.showSearch()

        XCTAssertEqual(store.projectNavigator, .search)
        XCTAssertEqual(store.projectSearchLoad, .idle)
        let requests = await client.requests
        XCTAssertEqual(requests, [])

        // The other lists stay as they are.
        await store.showStrings()
        XCTAssertEqual(store.projectNavigator, .strings)
        await store.showSearch()
        XCTAssertEqual(store.projectNavigator, .search)
    }

    @MainActor
    func testSearchNamesNeedsAProject() async throws {
        let withoutProject = WorkbenchStore(client: nil)
        XCTAssertEqual(withoutProject.commandAvailability(for: .searchNames), .disabled(Self.needsProject))

        let servers = SearchServers()
        let (store, _) = try await openedStore(servers)
        XCTAssertEqual(store.commandAvailability(for: .searchNames), .enabled)
    }

    func testSearchCommandDescriptor() {
        let search = DamselCommandRegistry.descriptor(for: .searchNames)
        XCTAssertEqual(search.id.rawValue, "view.search_names")
        XCTAssertEqual(search.title, "Search Names")
        XCTAssertEqual(search.menuPath, ["View"])
        // No shortcut: a free one is not worth the risk of a clash with
        // the keymap rules.
        XCTAssertNil(search.shortcut)
        XCTAssertNil(WorkbenchStore.surfaceMode(for: .searchNames))
    }

    /// The palette finds the command by its words, and the words that
    /// other tests look for find none of it.
    func testSearchCommandInThePalette() {
        let alwaysEnabled: (DamselCommandID) -> DamselCommandAvailability = { _ in .enabled }
        func found(_ query: String) -> [DamselCommandID] {
            DamselCommandPalette.results(matching: query, availability: alwaysEnabled).map(\.id)
        }

        XCTAssertEqual(found("search"), [.searchNames])
        XCTAssertEqual(found("search names"), [.searchNames])
        XCTAssertEqual(found("names"), [.searchNames])

        for query in ["search", "names"] {
            let entries = DamselCommandPalette.entries(
                matching: query,
                recentRoutes: [],
                sections: [],
                instructions: [],
                analysis: nil,
                availability: alwaysEnabled
            )
            XCTAssertEqual(entries.map(\.id), ["command:view.search_names"], query)
            XCTAssertEqual(
                DamselCommandPalette.defaultEntry(matching: query, in: entries)?.commandID,
                .searchNames,
                query
            )
        }

        let others = [
            "diag", "app show", "copy", "copy selected", "back", "route", "loop", "disassembly", "split",
            "listing", "pseudo", "label", "symbol", "function", "comment", "rename", "undo", "redo",
            "reference", "references", "references to", "project", "open", "bookmark", "boo", "mark",
            "toggle", "selection", "layer", "go to block", "hex", "navigator", "list", "string", "strings",
            "xrefs", "call", "callers", "callees", "find", "next", "previous",
        ]
        for query in others {
            XCTAssertFalse(found(query).contains(.searchNames), query)
        }
    }

    // MARK: - Fixtures

    /// A store with the project at `path` open, and the stand-in client
    /// of that project. Its first server is not started, as at the launch
    /// of the app.
    @MainActor
    private func openedStore(
        _ servers: SearchServers,
        project path: String = searchProjectPath
    ) async throws -> (WorkbenchStore, SearchClient) {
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

    /// Types `text`, ends the pause and waits for the answer.
    @MainActor
    private func search(_ text: String, in store: WorkbenchStore, gate: SearchDelayGate) async throws {
        store.projectSearchText = text
        let task = try XCTUnwrap(store.projectSearchTask)
        let waiting = await searchWaitUntil { gate.waitingCount == 1 }
        XCTAssertTrue(waiting)
        gate.releaseAll()
        await task.value
    }

    private static func stubbedSession() -> URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [SearchURLProtocol.self]
        return URLSession(configuration: configuration)
    }
}

// MARK: - Sample answers

/// The ids of the sample projects: the full paths of their folders.
private let searchProjectPath = "/damsel-tests/projects/sample.damsel"
private let otherSearchProjectPath = "/damsel-tests/projects/other.damsel"

/// A page of `GET /api/projects/{id}/search?mode=fuzzy`: two functions,
/// the second above 2^53, then a symbol and an import, which have no
/// address.
private let searchPageJSON = #"""
{
  "mode": "fuzzy",
  "results": [
    {"kind": "function", "name": "malloc", "address": "0x100000460", "score": 56, "ranges": [[0, 3]]},
    {"kind": "function", "name": "main", "address": "0xfffffff007004000", "score": 40, "ranges": [[0, 1]]},
    {"kind": "symbol", "name": "_malloc_zone", "address": null, "score": 30, "ranges": [[1, 4]]},
    {"kind": "import", "name": "_malloc", "address": null, "score": 29, "ranges": [[1, 4]]}
  ],
  "count": 4,
  "total": 9,
  "truncated": false
}
"""#

/// What the stand-in server answers for a text; a text that is not here
/// has no hit.
private let searchSampleAnswers: [String: ProjectSearchResponse] = [
    "hel": ProjectSearchResponse(
        results: [
            ProjectSearchHit(kind: "function", name: "helper", address: 0x100000460),
            ProjectSearchHit(kind: "symbol", name: "_helper_table", address: nil),
        ],
        count: 2,
        total: 2,
        truncated: false
    ),
    "mal": ProjectSearchResponse(
        results: [ProjectSearchHit(kind: "import", name: "_malloc", address: nil)],
        count: 1,
        total: 1,
        truncated: false
    ),
    "e": ProjectSearchResponse(
        results: [
            ProjectSearchHit(kind: "function", name: "helper", address: 0x100000460),
            ProjectSearchHit(kind: "function", name: "other", address: 0x100000468),
        ],
        count: 2,
        total: 7,
        truncated: true
    ),
]

private func sampleSearchImage() -> ImageUploadResponse {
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
private func searchRefusal(_ status: Int, _ code: String, _ message: String) -> DamselClientError {
    .httpStatus(status, DamselAPIErrorResponse(code: code, message: message, details: nil))
}

// MARK: - Stand-ins

/// A wait that a test ends itself.
@MainActor
private final class SearchDelayGate {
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
private func searchWaitUntil(_ condition: @MainActor () async -> Bool) async -> Bool {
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
private final class SearchServers {
    private(set) var servers: [SearchServer] = []
    private var clients: [String: SearchClient] = [:]

    func makeServer() -> SearchServer {
        let url = URL(string: "http://127.0.0.1:\(36_000 + servers.count)/")!
        let server = SearchServer(url: url)
        servers.append(server)
        return server
    }

    func makeClient(for url: URL) -> SearchClient {
        var bound: String?
        if let server = servers.first(where: { $0.url == url }), let last = server.startedProjects.last {
            bound = last
        }
        let client = SearchClient(projectId: bound)
        clients[bound ?? ""] = client
        return client
    }

    /// The client of the server that was started with the folder `path`.
    func client(ofProject path: String) -> SearchClient? {
        clients[path]
    }
}

/// A server that starts at once and keeps the project of each start.
private final class SearchServer: DamselServerStarting, @unchecked Sendable {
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

/// Answers as the server of one project does: the hits of
/// `searchSampleAnswers` for the text of the request. The request of a
/// text that was held waits until it is released, and does not end when
/// its task is cancelled, as a request that is on its way. A refusal that was set is thrown in place of the
/// answer. Every request is kept.
private actor SearchClient: WorkbenchAPIClient {
    private let projectId: String?
    private var heldText: String?
    private var held = false
    private var waiters: [CheckedContinuation<Void, Never>] = []
    private var refusal: DamselClientError?
    private(set) var requests: [ProjectSearchQuery] = []
    private(set) var projectIDs: [String] = []
    private(set) var disassemblyTargets: [DisasmTarget] = []

    init(projectId: String?) {
        self.projectId = projectId
    }

    /// Makes the requests for `text` wait until `release` is called.
    func hold(text: String) {
        heldText = text
        held = true
    }

    func release() {
        held = false
        let released = waiters
        waiters = []
        for continuation in released {
            continuation.resume()
        }
    }

    var isWaiting: Bool {
        !waiters.isEmpty
    }

    /// Refuses the search requests with `error`, or answers them again
    /// for nil.
    func refuse(_ error: DamselClientError?) {
        refusal = error
    }

    // MARK: Image routes

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        sampleSearchImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        disassemblyTargets.append(payload.target)
        let rows: [UInt64]
        if payload.target.kind == .address,
           let address = AddressValue(text: payload.target.value)?.rawValue {
            rows = [address]
        } else if payload.target.kind == .symbol {
            rows = [0x100000900, 0x100000904]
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
            project: ProjectSession(id: projectId, name: "sample", sources: [], image: sampleSearchImage())
        )
    }

    func projectFunctions(projectId: String, query: ProjectFunctionsQuery) async throws -> [ProjectFunction] {
        [
            ProjectFunction(address: 0x100000460, name: "helper"),
            ProjectFunction(address: 0x100000468, name: "other"),
        ]
    }

    func projectSearch(projectId: String, query: ProjectSearchQuery) async throws -> ProjectSearchResponse {
        requests.append(query)
        projectIDs.append(projectId)
        guard projectId == self.projectId else {
            throw searchRefusal(404, "project_not_found", "no analysed project with this id")
        }
        if let refusal {
            throw refusal
        }
        let answer = searchSampleAnswers[query.text]
            ?? ProjectSearchResponse(results: [], count: 0, total: 0, truncated: false)
        if held, heldText == query.text {
            await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
                waiters.append(continuation)
            }
        }
        return answer
    }
}

/// A client with the routes every client has and nothing more.
private final class MinimalSearchClient: WorkbenchAPIClient {
    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        sampleSearchImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        throw DamselClientError.invalidResponse
    }
}

/// One request as the stand-in URL protocol saw it.
private struct CapturedSearchRequest {
    let method: String
    let url: String
    let token: String?
}

private final class SearchURLProtocol: URLProtocol {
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

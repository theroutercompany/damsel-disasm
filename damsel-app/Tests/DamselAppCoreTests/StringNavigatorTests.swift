import Foundation
import XCTest
@testable import DamselAppCore

/// The Strings navigator of an open project (MAC-F27): the answer of the
/// strings route, the request of the client, the rules of the list, the
/// store flow against a stand-in server, and the commands.
final class StringNavigatorTests: XCTestCase {
    private static let helper: UInt64 = 0x100000460

    private static let needsProject =
        "Open an analysed project first. Strings are read from a project."
    private static let refusedAfter = "invalid_args: invalid `after` address"

    override func tearDown() {
        StringsURLProtocol.handler = nil
        super.tearDown()
    }

    // MARK: - Answer of the server

    func testStringsAnswer() throws {
        let answer = try JSONDecoder().decode(ProjectStringsResponse.self, from: Data(stringsPageJSON.utf8))

        XCTAssertEqual(answer.count, 3)
        XCTAssertEqual(answer.total, 18)
        // An address above 2^53 arrives as an exact hex string.
        XCTAssertEqual(answer.next, 0xffff_fff0_0700_4000)
        XCTAssertEqual(
            answer.strings,
            [
                ProjectString(
                    address: 0x1000016dc,
                    text: "speaker",
                    length: 7,
                    encoding: "utf8",
                    section: "__TEXT:__cstring"
                ),
                ProjectString(
                    address: 0x1000016e4,
                    text: "%s: %d\n",
                    length: 7,
                    encoding: "utf8",
                    stringClass: "format",
                    section: "__TEXT:__cstring"
                ),
                // The image could not be read there, and no section
                // holds the address.
                ProjectString(
                    address: 0xffff_fff0_0700_4000,
                    text: nil,
                    truncated: true,
                    length: 12,
                    encoding: "utf16le"
                ),
            ]
        )

        let last = try JSONDecoder().decode(
            ProjectStringsResponse.self,
            from: Data(#"{"strings":[],"count":0,"total":0,"next":null}"#.utf8)
        )
        XCTAssertEqual(last, ProjectStringsResponse(strings: [], count: 0, total: 0, next: nil))

        // An entry without `encoding` takes its `kind`.
        let older = try JSONDecoder().decode(
            ProjectString.self,
            from: Data(#"{"address":"0x10","kind":"utf16le","text":"a","length":1}"#.utf8)
        )
        XCTAssertEqual(older, ProjectString(address: 0x10, text: "a", length: 1, encoding: "utf16le"))
    }

    // MARK: - Request of the client

    func testStringsPathKeepsTheProjectIdInOneSegment() throws {
        XCTAssertEqual(
            try DamselAPIClient.projectStringsPath(projectId: stringsProjectPath, query: ProjectStringsQuery(limit: 200)),
            "api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel/strings?limit=200"
        )
        XCTAssertEqual(
            try DamselAPIClient.projectStringsPath(
                projectId: stringsProjectPath,
                query: ProjectStringsQuery(after: 0x1000016dc, stringClass: "selector_like", limit: 200)
            ),
            "api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel/strings?limit=200&after=0x1000016dc"
                + "&class=selector_like"
        )
        XCTAssertEqual(
            try DamselAPIClient.projectStringsPath(
                projectId: "/work/my project/a+b.damsel",
                query: ProjectStringsQuery(after: 0xffff_fff0_0700_4000, stringClass: "a b+c", limit: 5)
            ),
            "api/projects/%2Fwork%2Fmy%20project%2Fa%2Bb.damsel/strings?limit=5&after=0xfffffff007004000"
                + "&class=a%20b%2Bc"
        )
        XCTAssertThrowsError(
            try DamselAPIClient.projectStringsPath(projectId: "", query: ProjectStringsQuery(limit: 200))
        ) { error in
            XCTAssertEqual(error as? DamselClientError, .invalidURL("project id"))
        }
    }

    func testClientAsksTheStringsRoute() async throws {
        var captured: [CapturedStringsRequest] = []
        StringsURLProtocol.handler = { request in
            let url = try XCTUnwrap(request.url)
            captured.append(
                CapturedStringsRequest(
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
            return (try XCTUnwrap(response), Data(stringsPageJSON.utf8))
        }
        let printedLine = "UI available at http://127.0.0.1:31337/#token=0a1b2c3d\n"
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(DamselServerProcess.parseReadyURL(from: printedLine)),
            session: Self.stubbedSession()
        )

        let answer = try await client.projectStrings(
            projectId: stringsProjectPath,
            query: ProjectStringsQuery(after: 0x1000016dc, stringClass: "format", limit: 200)
        )

        XCTAssertEqual(answer.strings.map(\.address), [0x1000016dc, 0x1000016e4, 0xffff_fff0_0700_4000])
        XCTAssertEqual(captured.map(\.method), ["GET"])
        XCTAssertEqual(
            captured.map(\.url),
            [
                "http://127.0.0.1:31337/api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel"
                    + "/strings?limit=200&after=0x1000016dc&class=format",
            ]
        )
        XCTAssertEqual(captured.map(\.token), ["0a1b2c3d"])
    }

    func testClientReportsARefusedPage() async throws {
        StringsURLProtocol.handler = { request in
            let response = HTTPURLResponse(
                url: try XCTUnwrap(request.url),
                statusCode: 400,
                httpVersion: nil,
                headerFields: ["Content-Type": "application/json"]
            )
            return (
                try XCTUnwrap(response),
                Data(#"{"code":"invalid_args","message":"invalid `after` address","details":null}"#.utf8)
            )
        }
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(URL(string: "http://127.0.0.1:31337/")),
            session: Self.stubbedSession()
        )

        do {
            _ = try await client.projectStrings(projectId: stringsProjectPath, query: ProjectStringsQuery(limit: 200))
            XCTFail("A refused request must throw.")
        } catch {
            XCTAssertEqual(error.localizedDescription, Self.refusedAfter)
        }
    }

    /// A client that has no strings route refuses, so the fakes of the
    /// other tests need no change.
    func testClientWithoutTheRouteRefuses() async {
        let client = MinimalStringsClient()
        do {
            _ = try await client.projectStrings(projectId: stringsProjectPath, query: ProjectStringsQuery(limit: 1))
            XCTFail("A client without the route must throw.")
        } catch {
            XCTAssertEqual(error as? DamselClientError, .invalidResponse)
        }
    }

    // MARK: - Rules of the list

    func testQueryAndPage() {
        XCTAssertEqual(ProjectStringList.pageSize, 200)
        XCTAssertEqual(ProjectStringList.query(stringClass: nil), ProjectStringsQuery(limit: 200))
        XCTAssertEqual(
            ProjectStringList.query(stringClass: "format", after: 0x10),
            ProjectStringsQuery(after: 0x10, stringClass: "format", limit: 200)
        )
        XCTAssertEqual(
            ProjectStringList.classChoices.map(\.value),
            [nil, "format", "url", "path", "selector_like"]
        )
        XCTAssertEqual(ProjectStringList.classChoices.map(\.id), ["", "format", "url", "path", "selector_like"])

        let addresses: [UInt64] = [0x10, 0x20, 0x20, 0x30]
        let answer = addresses.map { ProjectString(address: $0, text: "s") }
        // Each address once, and only those after the last listed row.
        XCTAssertEqual(ProjectStringList.page(answer, after: nil).map(\.address), [0x10, 0x20, 0x30])
        XCTAssertEqual(ProjectStringList.page(answer, after: 0x20).map(\.address), [0x30])
    }

    func testFilterNarrowsByTextOrAddress() {
        let strings = [
            ProjectString(address: 0x1000016dc, text: "speaker"),
            ProjectString(address: 0x1000016e4, text: "%s: %d\n", stringClass: "format"),
            ProjectString(address: 0x100001700, text: nil),
        ]

        XCTAssertEqual(ProjectStringList.filter(strings, by: "").map(\.address), strings.map(\.address))
        XCTAssertEqual(ProjectStringList.filter(strings, by: "  ").map(\.address), strings.map(\.address))
        // Upper and lower case match each other.
        XCTAssertEqual(ProjectStringList.filter(strings, by: "SPEAK").map(\.address), [0x1000016dc])
        XCTAssertEqual(ProjectStringList.filter(strings, by: "%d").map(\.address), [0x1000016e4])
        // A hex address matches the start of the address of a row.
        XCTAssertEqual(ProjectStringList.filter(strings, by: "0x1000017").map(\.address), [0x100001700])
        XCTAssertEqual(ProjectStringList.filter(strings, by: "0x1000016").map(\.address), [0x1000016dc, 0x1000016e4])
        // Digits alone are text.
        XCTAssertEqual(ProjectStringList.filter(strings, by: "1000016").map(\.address), [])
        XCTAssertEqual(ProjectStringList.filter(strings, by: "zzz").map(\.address), [])
    }

    func testRowTexts() {
        XCTAssertEqual(ProjectStringList.displayText(for: ProjectString(address: 1, text: "speaker")), "speaker")
        // One line: line ends and tabs are shown as escapes.
        XCTAssertEqual(
            ProjectStringList.displayText(for: ProjectString(address: 1, text: "a\nb\tc\r\nd")),
            "a\\nb\\tc\\r\\nd"
        )
        XCTAssertEqual(ProjectStringList.displayText(for: ProjectString(address: 1, text: nil)), "(no text)")
        XCTAssertEqual(ProjectStringList.displayText(for: ProjectString(address: 1, text: "")), "(empty)")
        // The server cut the text, or the row cuts it.
        XCTAssertEqual(
            ProjectStringList.displayText(for: ProjectString(address: 1, text: "abc", truncated: true)),
            "abc…"
        )
        let long = String(repeating: "x", count: 200)
        XCTAssertEqual(
            ProjectStringList.displayText(for: ProjectString(address: 1, text: long)),
            String(repeating: "x", count: 160) + "…"
        )

        XCTAssertEqual(
            ProjectStringList.detailText(
                for: ProjectString(address: 1, text: "a", encoding: "utf8", stringClass: "format", section: "__TEXT:__cstring"),
                address: "0x1000016dc"
            ),
            "0x1000016dc · utf8 · format · __TEXT:__cstring"
        )
        XCTAssertEqual(
            ProjectStringList.detailText(for: ProjectString(address: 1, text: nil, encoding: "utf16le"), address: "0x10"),
            "0x10 · utf16le"
        )
    }

    func testCountAndStatusTexts() {
        XCTAssertEqual(ProjectStringList.countText(shown: 0, loaded: 0, total: nil, filtered: false), "")
        XCTAssertEqual(ProjectStringList.countText(shown: 200, loaded: 200, total: 250, filtered: false), "200 of 250")
        XCTAssertEqual(
            ProjectStringList.countText(shown: 11, loaded: 200, total: 250, filtered: true),
            "11 of 200 loaded, 250 in all"
        )

        XCTAssertEqual(ProjectStringList.statusText(for: .idle, rowsShown: 0, filtered: false), "Loading strings...")
        XCTAssertEqual(ProjectStringList.statusText(for: .loading, rowsShown: 0, filtered: false), "Loading strings...")
        XCTAssertEqual(ProjectStringList.statusText(for: .loaded, rowsShown: 0, filtered: false), "No strings to list.")
        XCTAssertEqual(
            ProjectStringList.statusText(for: .loaded, rowsShown: 0, filtered: true),
            "No loaded string matches the filter."
        )
        XCTAssertNil(ProjectStringList.statusText(for: .loaded, rowsShown: 3, filtered: false))
        // A refusal is said also below rows.
        XCTAssertEqual(ProjectStringList.statusText(for: .failed("refused"), rowsShown: 3, filtered: false), "refused")
    }

    // MARK: - Paging

    @MainActor
    func testPagesLoadUntilNextIsNull() async throws {
        let servers = StringsServers()
        let (store, client) = try await openedStore(servers)
        XCTAssertEqual(store.projectNavigator, .functions)
        XCTAssertEqual(store.projectStringsLoad, .idle)
        let before = await client.stringRequests
        XCTAssertEqual(before, [], "nothing is asked before the navigator shows")

        await store.showStrings()

        XCTAssertEqual(store.projectNavigator, .strings)
        XCTAssertEqual(store.projectStringsLoad, .loaded)
        XCTAssertEqual(store.projectStrings.map(\.address), (0..<200).map(stringAddress))
        XCTAssertEqual(store.projectStringsTotal, 250)
        XCTAssertEqual(store.projectStringsNext, stringAddress(199))
        XCTAssertEqual(store.projectStringsCountText, "200 of 250")

        // Shown again, the list is not asked again.
        await store.loadProjectStringsIfNeeded()
        await store.showStrings()
        let first = await client.stringRequests
        XCTAssertEqual(first, [ProjectStringsQuery(limit: 200)])

        await store.loadMoreProjectStrings()

        XCTAssertEqual(store.projectStrings.map(\.address), (0..<250).map(stringAddress))
        XCTAssertNil(store.projectStringsNext)
        XCTAssertNil(store.loadingStringsPageAfter)
        XCTAssertEqual(store.projectStringsCountText, "250 of 250")

        // The last page was listed: nothing more is asked.
        await store.loadMoreProjectStrings()
        let requests = await client.stringRequests
        XCTAssertEqual(
            requests,
            [ProjectStringsQuery(limit: 200), ProjectStringsQuery(after: stringAddress(199), limit: 200)]
        )
    }

    /// The Functions pane asks for a new filter text a moment after the
    /// last key and gives that up when it goes away. A text typed just
    /// before the Strings navigator shows is asked for when Functions
    /// shows again.
    @MainActor
    func testFunctionsFilterTypedBeforeTheSwitchIsAskedOnReturn() async throws {
        let servers = StringsServers()
        let (store, client) = try await openedStore(servers)
        let opened = await client.functionRequests
        XCTAssertEqual(opened, [ProjectFunctionsQuery(limit: 200)])

        // The list has the rows of the text in the field: nothing is asked.
        await store.resumeProjectFunctionsFilter()
        let unchanged = await client.functionRequests
        XCTAssertEqual(unchanged, opened)

        store.functionFilterText = "main"
        await store.showStrings()
        store.projectNavigator = .functions
        await store.resumeProjectFunctionsFilter()

        let asked = await client.functionRequests
        XCTAssertEqual(asked, opened + [ProjectFunctionsQuery(name: "main", limit: 200)])

        // Shown again with the same text, nothing more is asked.
        await store.resumeProjectFunctionsFilter()
        let again = await client.functionRequests
        XCTAssertEqual(again, asked)
    }

    /// A request for the Functions list that did not answer, as one
    /// that ended with the pane, is made again when Functions shows.
    @MainActor
    func testFunctionsListThatFailedIsAskedAgainOnReturn() async throws {
        let servers = StringsServers()
        let (store, client) = try await openedStore(servers)
        await client.refuseFunctions(stringsRefusal(503, "unavailable", "try again"))
        store.functionFilterText = "main"
        await store.loadProjectFunctions()
        XCTAssertEqual(store.projectFunctionsLoad, .failed)
        let failed = await client.functionRequests

        await client.refuseFunctions(nil)
        await store.resumeProjectFunctionsFilter()

        XCTAssertEqual(store.projectFunctionsLoad, .loaded)
        let asked = await client.functionRequests
        XCTAssertEqual(asked, failed + [ProjectFunctionsQuery(name: "main", limit: 200)])
    }

    @MainActor
    func testClassPickerAsksTheServerAndStartsAgain() async throws {
        let servers = StringsServers()
        let (store, client) = try await openedStore(servers)
        await store.showStrings()
        await store.loadMoreProjectStrings()
        XCTAssertEqual(store.projectStrings.count, 250)

        await store.setProjectStringClass("format")

        XCTAssertEqual(store.projectStringClass, "format")
        XCTAssertEqual(store.projectStrings.map(\.address), stride(from: 0, to: 250, by: 5).map(stringAddress))
        XCTAssertEqual(store.projectStringsTotal, 50)
        XCTAssertNil(store.projectStringsNext)
        var requests = await client.stringRequests
        XCTAssertEqual(requests.last, ProjectStringsQuery(stringClass: "format", limit: 200))

        // All classes again: the first page again.
        await store.setProjectStringClass(nil)
        XCTAssertNil(store.projectStringClass)
        XCTAssertEqual(store.projectStrings.count, 200)
        XCTAssertEqual(store.projectStringsNext, stringAddress(199))
        requests = await client.stringRequests
        XCTAssertEqual(requests.last, ProjectStringsQuery(limit: 200))

        // The class that is listed asks nothing.
        let asked = requests.count
        await store.setProjectStringClass(nil)
        await store.setProjectStringClass("")
        requests = await client.stringRequests
        XCTAssertEqual(requests.count, asked)
    }

    // MARK: - Stale answers

    @MainActor
    func testAnswerForAnOlderRequestIsDropped() async throws {
        let servers = StringsServers()
        let (store, client) = try await openedStore(servers)

        await client.holdNextRequest()
        let shown = Task { await store.showStrings() }
        let waiting = await stringsWaitUntil { await client.isWaiting }
        XCTAssertTrue(waiting)
        XCTAssertEqual(store.projectStringsLoad, .loading)

        // A newer request is answered first.
        await store.setProjectStringClass("format")
        XCTAssertEqual(store.projectStrings.count, 50)

        await client.release()
        await shown.value

        XCTAssertEqual(store.projectStringClass, "format")
        XCTAssertEqual(store.projectStrings.count, 50, "the older answer is dropped")
        XCTAssertTrue(store.projectStrings.allSatisfy { $0.stringClass == "format" })
        XCTAssertEqual(store.projectStringsTotal, 50)
        XCTAssertEqual(store.projectStringsLoad, .loaded)

        // A next page of the older list is not added to the newer one.
        await store.setProjectStringClass(nil)
        await client.holdNextRequest()
        let more = Task { await store.loadMoreProjectStrings() }
        let pageWaiting = await stringsWaitUntil { await client.isWaiting }
        XCTAssertTrue(pageWaiting)
        XCTAssertEqual(store.loadingStringsPageAfter, stringAddress(199))
        // The same page is not asked twice.
        await store.loadMoreProjectStrings()
        var requests = await client.stringRequests
        XCTAssertEqual(requests.filter { $0.after == stringAddress(199) }.count, 1)

        await store.setProjectStringClass("format")
        await client.release()
        await more.value

        XCTAssertEqual(store.projectStrings.count, 50)
        XCTAssertTrue(store.projectStrings.allSatisfy { $0.stringClass == "format" })
        XCTAssertNil(store.loadingStringsPageAfter)
        requests = await client.stringRequests
        XCTAssertEqual(requests.last, ProjectStringsQuery(stringClass: "format", limit: 200))
    }

    @MainActor
    func testAnswerForAnotherProjectIsDropped() async throws {
        let servers = StringsServers()
        let (store, client) = try await openedStore(servers)

        await client.holdNextRequest()
        let shown = Task { await store.showStrings() }
        let waiting = await stringsWaitUntil { await client.isWaiting }
        XCTAssertTrue(waiting)

        await store.openProject(URL(fileURLWithPath: otherStringsProjectPath))
        XCTAssertEqual(store.project?.id, otherStringsProjectPath)
        await client.release()
        await shown.value

        XCTAssertEqual(store.projectStrings, [], "the answer for the first project is dropped")
        XCTAssertNil(store.projectStringsTotal)
        XCTAssertNil(store.projectStringsNext)
        XCTAssertEqual(store.projectStringsLoad, .idle, "the other project was not asked yet")

        // The other project lists its own strings.
        await store.loadProjectStringsIfNeeded()
        let other = try XCTUnwrap(servers.client(ofProject: otherStringsProjectPath))
        let otherRequests = await other.stringRequests
        XCTAssertEqual(otherRequests, [ProjectStringsQuery(limit: 200)])
        XCTAssertEqual(store.projectStrings.count, 200)
        XCTAssertEqual(store.projectStringsLoad, .loaded)
    }

    @MainActor
    func testRefusalShowsTheServerMessageInTheNavigator() async throws {
        let servers = StringsServers()
        let (store, client) = try await openedStore(servers)

        await client.refuse(stringsRefusal(400, "invalid_args", "invalid `after` address"))
        await store.showStrings()

        XCTAssertEqual(store.projectStringsLoad, .failed(Self.refusedAfter))
        XCTAssertEqual(store.projectStrings, [])
        XCTAssertEqual(
            ProjectStringList.statusText(for: store.projectStringsLoad, rowsShown: 0, filtered: false),
            Self.refusedAfter
        )
        XCTAssertNil(store.bannerMessage, "the navigator says it")

        await client.refuse(nil)
        await store.retryProjectStrings()
        XCTAssertEqual(store.projectStringsLoad, .loaded)
        XCTAssertEqual(store.projectStrings.count, 200)

        // A refused next page keeps the rows, and Try Again asks for it.
        await client.refuse(stringsRefusal(400, "invalid_args", "invalid `after` address"))
        await store.loadMoreProjectStrings()
        XCTAssertEqual(store.projectStringsLoad, .failed(Self.refusedAfter))
        XCTAssertEqual(store.projectStrings.count, 200)
        XCTAssertEqual(store.projectStringsNext, stringAddress(199))
        XCTAssertNil(store.loadingStringsPageAfter)

        await client.refuse(nil)
        await store.retryProjectStrings()
        XCTAssertEqual(store.projectStringsLoad, .loaded)
        XCTAssertEqual(store.projectStrings.count, 250)
        let requests = await client.stringRequests
        XCTAssertEqual(requests.filter { $0.after == nil }.count, 2)
        XCTAssertEqual(requests.filter { $0.after == stringAddress(199) }.count, 2)
    }

    /// The same project opened again empties the list. The navigator
    /// asks again when the list is back to not asked, also when the
    /// project id did not change.
    @MainActor
    func testSameProjectOpenedAgainListsItsStringsAgain() async throws {
        let servers = StringsServers()
        let (store, _) = try await openedStore(servers)
        await store.showStrings()
        await store.setProjectStringClass("format")
        XCTAssertEqual(store.projectStrings.count, 50)

        await store.openProject(URL(fileURLWithPath: stringsProjectPath))

        XCTAssertEqual(store.project?.id, stringsProjectPath)
        XCTAssertEqual(store.projectStringsLoad, .idle)
        XCTAssertEqual(store.projectStrings, [])
        XCTAssertNil(store.projectStringClass, "the class starts again too")
        XCTAssertEqual(store.projectNavigator, .strings, "the navigator stays")

        await store.loadProjectStringsIfNeeded()
        let reopened = try XCTUnwrap(servers.client(ofProject: stringsProjectPath))
        let requests = await reopened.stringRequests
        XCTAssertEqual(requests, [ProjectStringsQuery(limit: 200)])
        XCTAssertEqual(store.projectStringsLoad, .loaded)
        XCTAssertEqual(store.projectStrings.count, 200)

        // Asked once: loaded or loading, the list is not asked again.
        await store.loadProjectStringsIfNeeded()
        let again = await reopened.stringRequests
        XCTAssertEqual(again.count, 1)
    }

    @MainActor
    func testWithoutAProjectNothingIsAsked() async {
        let client = MinimalStringsClient()
        let store = WorkbenchStore(client: client, loadedImage: sampleStringsImage())

        await store.loadProjectStrings()
        await store.loadMoreProjectStrings()

        XCTAssertEqual(store.projectStringsLoad, .idle)
        XCTAssertEqual(store.projectStrings, [])
        XCTAssertEqual(store.commandAvailability(for: .showStrings), .disabled(Self.needsProject))
        XCTAssertEqual(store.commandAvailability(for: .stringXrefs), .disabled(Self.needsProject))
    }

    // MARK: - Filter

    @MainActor
    func testFilterNarrowsTheLoadedRowsWithoutARequest() async throws {
        let servers = StringsServers()
        let (store, client) = try await openedStore(servers)
        await store.showStrings()
        let asked = await client.stringRequests.count

        store.stringFilterText = "STRING 19"

        XCTAssertEqual(store.visibleProjectStrings.map(\.address), ([19] + Array(190..<200)).map(stringAddress))
        XCTAssertEqual(store.projectStringsCountText, "11 of 200 loaded, 250 in all")

        // The row without text is found by its address.
        store.stringFilterText = AddressValue(stringAddress(3)).requestString
        XCTAssertEqual(store.visibleProjectStrings.map(\.address), [stringAddress(3)])

        store.stringFilterText = ""
        XCTAssertEqual(store.visibleProjectStrings.count, 200)
        XCTAssertEqual(store.projectStringsCountText, "200 of 250")
        let requests = await client.stringRequests
        XCTAssertEqual(requests.count, asked, "the filter asks the server nothing")
    }

    // MARK: - Jump and references

    @MainActor
    func testSelectingAStringListsItsXrefsAndLeavesTheListing() async throws {
        let servers = StringsServers()
        let (store, client) = try await openedStore(servers)
        await store.showStrings()
        let string = store.projectStrings[2]
        let listed = store.visibleInstructions.map(\.address)
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)

        // A click on the row: the address holds data, so it is not
        // decoded; the References panel lists the code that uses it.
        let shown = await store.selectProjectString(string)

        XCTAssertTrue(shown)
        XCTAssertEqual(store.selectedProjectStringAddress, string.address)
        XCTAssertEqual(store.references?.target, string.address)
        XCTAssertEqual(store.references?.load, .loaded)
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper, "the listing stays")
        XCTAssertEqual(store.visibleInstructions.map(\.address), listed)
        XCTAssertEqual(store.backAddressRoutes, [])
        let requests = await client.xrefRequests
        XCTAssertEqual(requests, [string.address])

        // Next Reference goes to the code that uses the string, and Back
        // returns.
        let stepped = await store.selectReference(.next)
        XCTAssertTrue(stepped)
        XCTAssertEqual(store.selectedInstruction?.address, 0x1000004c0)
        XCTAssertEqual(store.backAddressRoutes, [Self.helper])
        await store.navigateBack()
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        XCTAssertEqual(store.selectedProjectStringAddress, string.address, "Back keeps the selected string")
    }

    /// Jump to Address in the menu of a row goes to the string on the
    /// jump path, and Back returns.
    @MainActor
    func testJumpToAddressOfAStringAndBackReturns() async throws {
        let servers = StringsServers()
        let (store, _) = try await openedStore(servers)
        await store.showStrings()
        let string = store.projectStrings[2]
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertNil(store.selectedProjectStringAddress)

        let opened = await store.openProjectString(string)

        XCTAssertTrue(opened)
        XCTAssertEqual(store.selectedInstruction?.address, string.address)
        XCTAssertEqual(store.selectedProjectStringAddress, string.address)
        XCTAssertEqual(store.backAddressRoutes, [Self.helper])

        await store.navigateBack()
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        XCTAssertEqual(store.forwardAddressRoutes, [string.address])
        XCTAssertEqual(store.projectStrings.count, 200, "Back keeps the list")
        XCTAssertEqual(store.selectedProjectStringAddress, string.address, "Back keeps the selected string")
    }

    @MainActor
    func testXrefsOfAStringFillTheReferencesPanel() async throws {
        let servers = StringsServers()
        let (store, client) = try await openedStore(servers)
        await store.showStrings()
        XCTAssertEqual(
            store.commandAvailability(for: .stringXrefs),
            .disabled("Select a string in the Strings list first.")
        )
        let string = store.projectStrings[1]

        let shown = await store.showReferencesToString(string)

        XCTAssertTrue(shown)
        XCTAssertEqual(store.references?.target, string.address)
        XCTAssertEqual(store.references?.load, .loaded)
        XCTAssertEqual(
            store.references?.xrefs,
            [ProjectXref(from: 0x1000004c0, kind: "data", to: "string:\(AddressValue(string.address).requestString)")]
        )
        XCTAssertEqual(store.selectedProjectStringAddress, string.address)
        XCTAssertEqual(store.commandAvailability(for: .stringXrefs), .enabled)
        var requests = await client.xrefRequests
        XCTAssertEqual(requests, [string.address])

        // The command lists them again for the selected string.
        store.closeReferences()
        let again = await store.showReferencesToSelectedString()
        XCTAssertTrue(again)
        XCTAssertEqual(store.references?.target, string.address)
        requests = await client.xrefRequests
        XCTAssertEqual(requests, [string.address, string.address])

        // A row of the panel goes to the code that uses the string.
        let opened = await store.openReference(at: 0)
        XCTAssertTrue(opened)
        XCTAssertEqual(store.selectedInstruction?.address, 0x1000004c0)
    }

    // MARK: - Commands

    func testStringCommands() {
        let show = DamselCommandRegistry.descriptor(for: .showStrings)
        XCTAssertEqual(show.id.rawValue, "view.show_strings")
        XCTAssertEqual(show.title, "Show Strings")
        XCTAssertEqual(show.menuPath, ["View"])
        XCTAssertEqual(show.shortcut, DamselCommandShortcut("s", modifiers: [.command, .option]))
        XCTAssertEqual(show.shortcut?.displayText, "Opt-Cmd-S")
        XCTAssertEqual(DamselCommandRegistry.all.filter { $0.shortcut == show.shortcut }.map(\.id), [.showStrings])
        XCTAssertNil(WorkbenchStore.surfaceMode(for: .showStrings))

        let xrefs = DamselCommandRegistry.descriptor(for: .stringXrefs)
        XCTAssertEqual(xrefs.id.rawValue, "navigation.string_xrefs")
        XCTAssertEqual(xrefs.title, "Xrefs to Selected String")
        XCTAssertEqual(xrefs.menuPath, ["Navigate"])
        XCTAssertNil(xrefs.shortcut)
    }

    /// The palette finds the commands by their words, and the words that
    /// other tests look for find none of them.
    func testStringCommandsInThePalette() {
        let alwaysEnabled: (DamselCommandID) -> DamselCommandAvailability = { _ in .enabled }
        func found(_ query: String) -> [DamselCommandID] {
            DamselCommandPalette.results(matching: query, availability: alwaysEnabled).map(\.id)
        }

        XCTAssertEqual(found("strings"), [.showStrings])
        XCTAssertEqual(found("show strings"), [.showStrings])
        XCTAssertEqual(found("string"), [.showStrings, .stringXrefs])
        XCTAssertEqual(found("xrefs"), [.stringXrefs])

        for (query, command) in [("strings", DamselCommandID.showStrings), ("xrefs", .stringXrefs)] {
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

        let added: Set<DamselCommandID> = [.showStrings, .stringXrefs]
        let others = [
            "diag", "app show", "copy", "copy selected", "back", "route", "loop", "disassembly", "split",
            "listing", "pseudo", "label", "symbol", "function", "comment", "rename", "undo", "redo",
            "reference", "references", "references to", "project", "open", "bookmark", "boo", "mark",
            "toggle", "selection", "layer", "go to block", "hex", "navigator", "list",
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
        _ servers: StringsServers,
        project path: String = stringsProjectPath
    ) async throws -> (WorkbenchStore, StringsClient) {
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
        configuration.protocolClasses = [StringsURLProtocol.self]
        return URLSession(configuration: configuration)
    }
}

// MARK: - Sample answers

/// The ids of the sample projects: the full paths of their folders.
private let stringsProjectPath = "/damsel-tests/projects/sample.damsel"
private let otherStringsProjectPath = "/damsel-tests/projects/other.damsel"

/// A page of `GET /api/projects/{id}/strings`: two C strings, then a
/// UTF-16 string whose text the image does not hold.
private let stringsPageJSON = #"""
{
  "strings": [
    {"address": "0x1000016dc", "kind": "utf8", "object": "string:0x1000016dc", "text": "speaker",
     "truncated": false, "length": 7, "encoding": "utf8", "class": null, "section": "__TEXT:__cstring"},
    {"address": "0x1000016e4", "kind": "utf8", "object": "string:0x1000016e4", "text": "%s: %d\n",
     "truncated": false, "length": 7, "encoding": "utf8", "class": "format", "section": "__TEXT:__cstring"},
    {"address": "0xfffffff007004000", "kind": "utf16le", "object": "string:0xfffffff007004000", "text": null,
     "truncated": true, "length": 12, "encoding": "utf16le", "class": null, "section": null}
  ],
  "count": 3,
  "total": 18,
  "next": "0xfffffff007004000"
}
"""#

/// The address of the sample string `index`.
private func stringAddress(_ index: Int) -> UInt64 {
    0x100004000 + UInt64(index) * 0x10
}

/// The 250 strings of the sample project, in address order. Every fifth
/// is a format string, and the fourth has no text.
private func sampleStrings() -> [ProjectString] {
    (0..<250).map { index in
        ProjectString(
            address: stringAddress(index),
            text: index == 3 ? nil : "string \(index)",
            length: 9,
            encoding: "utf8",
            stringClass: index % 5 == 0 ? "format" : nil,
            section: index == 3 ? nil : "__TEXT:__cstring"
        )
    }
}

private func sampleStringsImage() -> ImageUploadResponse {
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
private func stringsRefusal(_ status: Int, _ code: String, _ message: String) -> DamselClientError {
    .httpStatus(status, DamselAPIErrorResponse(code: code, message: message, details: nil))
}

// MARK: - Stand-ins

/// Waits until `condition` holds, for about two seconds at most.
private func stringsWaitUntil(_ condition: @MainActor () async -> Bool) async -> Bool {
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
private final class StringsServers {
    private(set) var servers: [StringsServer] = []
    private var clients: [String: StringsClient] = [:]

    func makeServer() -> StringsServer {
        let url = URL(string: "http://127.0.0.1:\(34_000 + servers.count)/")!
        let server = StringsServer(url: url)
        servers.append(server)
        return server
    }

    func makeClient(for url: URL) -> StringsClient {
        var bound: String?
        if let server = servers.first(where: { $0.url == url }), let last = server.startedProjects.last {
            bound = last
        }
        let client = StringsClient(projectId: bound)
        clients[bound ?? ""] = client
        return client
    }

    /// The client of the server that was started with the folder `path`.
    func client(ofProject path: String) -> StringsClient? {
        clients[path]
    }
}

/// A server that starts at once and keeps the project of each start.
private final class StringsServer: DamselServerStarting, @unchecked Sendable {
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
/// The strings route pages through `sampleStrings` as the real server
/// does: in address order after `after`, of one class, `limit` at most,
/// with `next` while more follow. The next request can be made to wait
/// until it is released, for about five seconds at most. A refusal that
/// was set is thrown in place of the answer. Every request is kept. The
/// xrefs route answers one data reference to any address.
private actor StringsClient: WorkbenchAPIClient {
    private let projectId: String?
    private var holdsNext = false
    private var held = false
    private var waiting = 0
    private var refusal: DamselClientError?
    private(set) var stringRequests: [ProjectStringsQuery] = []
    private(set) var xrefRequests: [UInt64] = []
    private(set) var functionRequests: [ProjectFunctionsQuery] = []
    private var functionsRefusal: DamselClientError?

    init(projectId: String?) {
        self.projectId = projectId
    }

    /// Makes the next strings request wait until `release` is called.
    func holdNextRequest() {
        holdsNext = true
    }

    func release() {
        held = false
    }

    var isWaiting: Bool {
        waiting > 0
    }

    /// Refuses the strings requests with `error`, or answers them again
    /// for nil.
    func refuse(_ error: DamselClientError?) {
        refusal = error
    }

    /// Refuses the functions requests with `error`, or answers them
    /// again for nil.
    func refuseFunctions(_ error: DamselClientError?) {
        functionsRefusal = error
    }

    private func checkProject(_ id: String) throws {
        guard id == projectId else {
            throw stringsRefusal(404, "project_not_found", "no analysed project with this id")
        }
    }

    // MARK: Image routes

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        sampleStringsImage()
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
            project: ProjectSession(id: projectId, name: "sample", sources: [], image: sampleStringsImage())
        )
    }

    func projectFunctions(projectId: String, query: ProjectFunctionsQuery) async throws -> [ProjectFunction] {
        functionRequests.append(query)
        try checkProject(projectId)
        if let functionsRefusal {
            throw functionsRefusal
        }
        return []
    }

    func projectStrings(projectId: String, query: ProjectStringsQuery) async throws -> ProjectStringsResponse {
        stringRequests.append(query)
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
        try checkProject(projectId)
        if let refusal {
            throw refusal
        }
        var matching = sampleStrings()
        if let stringClass = query.stringClass {
            matching = matching.filter { $0.stringClass == stringClass }
        }
        let rest = matching.filter { string in
            guard let after = query.after else {
                return true
            }
            return string.address > after
        }
        let page = Array(rest.prefix(query.limit))
        let next = rest.count > query.limit ? page.last?.address : nil
        return ProjectStringsResponse(strings: page, count: page.count, total: matching.count, next: next)
    }

    func projectXrefs(projectId: String, to address: UInt64) async throws -> [ProjectXref] {
        xrefRequests.append(address)
        try checkProject(projectId)
        return [ProjectXref(from: 0x1000004c0, kind: "data", to: "string:\(AddressValue(address).requestString)")]
    }
}

/// A client with the routes every client has and nothing more.
private final class MinimalStringsClient: WorkbenchAPIClient {
    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        sampleStringsImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        throw DamselClientError.invalidResponse
    }
}

/// One request as the stand-in URL protocol saw it.
private struct CapturedStringsRequest {
    let method: String
    let url: String
    let token: String?
}

private final class StringsURLProtocol: URLProtocol {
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

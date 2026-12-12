import Foundation
import XCTest
@testable import DamselAppCore

/// The Bytes navigator of an image (issue 537): the answer of the
/// find-bytes route, the request of the client, the check of a pattern, the
/// texts of the list, and the store flow against a stand-in server.
final class FindBytesTests: XCTestCase {
    private static let helper: UInt64 = 0x100000460

    private static let oddMessage =
        "`abc` has an odd number of digits; write each byte as two hex digits or `??`"

    override func tearDown() {
        BytesURLProtocol.handler = nil
        super.tearDown()
    }

    // MARK: - Answers of the server

    func testAnswerWithMatchesAndANextPage() throws {
        let answer = try JSONDecoder().decode(FindBytesResponse.self, from: Data(bytesPageJSON.utf8))

        XCTAssertEqual(
            answer,
            FindBytesResponse(
                patternBytes: 4,
                matches: [
                    FindBytesMatch(
                        address: 0x100000470,
                        section: "__TEXT:__text",
                        function: FindBytesFunction(name: "main", address: 0x100000460)
                    ),
                    // An address above 2^53 arrives as an exact hex string,
                    // and a match in no function has none.
                    FindBytesMatch(address: 0xffff_fff0_0700_4000, section: ".data", function: nil),
                ],
                truncated: true,
                next: 0xffff_fff0_0700_4000,
                stopped: "limit",
                scanned: 1234
            )
        )
        XCTAssertEqual(answer.matches.map(\.id), [0x100000470, 0xffff_fff0_0700_4000])
    }

    func testAnswerOfTheLastPage() throws {
        let json = #"{"pattern_bytes":1,"matches":[],"truncated":false,"next":null,"stopped":null,"scanned":0}"#
        let answer = try JSONDecoder().decode(FindBytesResponse.self, from: Data(json.utf8))

        XCTAssertEqual(answer, FindBytesResponse(patternBytes: 1, matches: []))
        XCTAssertFalse(answer.truncated)
        XCTAssertNil(answer.next)
        XCTAssertNil(answer.stopped)

        let scanLimit = try JSONDecoder().decode(
            FindBytesResponse.self,
            from: Data(
                (#"{"pattern_bytes":4,"matches":[],"truncated":true,"next":"0x100100000","#
                    + #""stopped":"scan_limit","scanned":268435456}"#).utf8
            )
        )
        XCTAssertEqual(scanLimit.stopped, "scan_limit")
        XCTAssertEqual(scanLimit.next, 0x100100000)
        XCTAssertEqual(scanLimit.scanned, 268_435_456)
    }

    // MARK: - Request of the client

    func testQueryEscapesThePatternAndLeavesOutWhatIsNotSet() {
        XCTAssertEqual(
            DamselAPIClient.findBytesQuery(pattern: "48 8b ?? 24", section: nil, after: nil, limit: 100),
            "pattern=48%208b%20%3F%3F%2024&limit=100"
        )
        XCTAssertEqual(
            DamselAPIClient.findBytesQuery(pattern: "ff", section: "__TEXT:__text", after: 0x100000490, limit: 50),
            "pattern=ff&section=__TEXT%3A__text&after=0x100000490&limit=50"
        )
        // An empty section names none.
        XCTAssertEqual(
            DamselAPIClient.findBytesQuery(pattern: "ff", section: "", after: nil, limit: 1),
            "pattern=ff&limit=1"
        )
    }

    func testClientAsksTheFindBytesRoute() async throws {
        var captured: [CapturedBytesRequest] = []
        BytesURLProtocol.handler = { request in
            let url = try XCTUnwrap(request.url)
            captured.append(
                CapturedBytesRequest(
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
            return (try XCTUnwrap(response), Data(bytesPageJSON.utf8))
        }
        let printedLine = "UI available at http://127.0.0.1:31337/#token=0a1b2c3d\n"
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(DamselServerProcess.parseReadyURL(from: printedLine)),
            session: Self.stubbedSession()
        )

        let first = try await client.findBytes(
            imageId: "1",
            pattern: "48 8b ?? 24",
            section: nil,
            after: nil,
            limit: 100
        )
        let second = try await client.findBytes(
            imageId: "1",
            pattern: "48 8b ?? 24",
            section: "__TEXT:__text",
            after: 0x100000490,
            limit: 100
        )

        XCTAssertEqual(first.matches.count, 2)
        XCTAssertEqual(second.next, 0xffff_fff0_0700_4000)
        XCTAssertEqual(captured.map(\.method), ["GET", "GET"])
        XCTAssertEqual(
            captured.map(\.url),
            [
                "http://127.0.0.1:31337/api/images/1/find-bytes?pattern=48%208b%20%3F%3F%2024&limit=100",
                "http://127.0.0.1:31337/api/images/1/find-bytes"
                    + "?pattern=48%208b%20%3F%3F%2024&section=__TEXT%3A__text&after=0x100000490&limit=100",
            ]
        )
        XCTAssertEqual(captured.map(\.token), ["0a1b2c3d", "0a1b2c3d"])
    }

    func testClientReportsTheMessageOfARefusedPattern() async throws {
        BytesURLProtocol.handler = { request in
            let response = HTTPURLResponse(
                url: try XCTUnwrap(request.url),
                statusCode: 400,
                httpVersion: nil,
                headerFields: ["Content-Type": "application/json"]
            )
            return (
                try XCTUnwrap(response),
                Data(
                    (#"{"code":"invalid_args","message":"invalid pattern: "#
                        + Self.oddMessage
                        + #"","details":null}"#).utf8
                )
            )
        }
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(URL(string: "http://127.0.0.1:31337/")),
            session: Self.stubbedSession()
        )

        do {
            _ = try await client.findBytes(imageId: "1", pattern: "abc", section: nil, after: nil, limit: 100)
            XCTFail("A refused request must throw.")
        } catch {
            XCTAssertEqual(error.localizedDescription, "invalid_args: invalid pattern: " + Self.oddMessage)
        }
    }

    /// A client that has no find-bytes route refuses, so the fakes of the
    /// other tests need no change.
    func testClientWithoutTheRouteRefuses() async {
        let client = MinimalBytesClient()
        do {
            _ = try await client.findBytes(imageId: "1", pattern: "ff", section: nil, after: nil, limit: 1)
            XCTFail("A client without the route must throw.")
        } catch {
            XCTAssertEqual(error as? DamselClientError, .invalidResponse)
        }
    }

    // MARK: - Check of a pattern

    func testPatternsThatTheServerReads() {
        XCTAssertEqual(FindBytesPattern.check("48 8b ?? 24"), .valid(bytes: 4))
        XCTAssertEqual(FindBytesPattern.check("488B??24"), .valid(bytes: 4))
        XCTAssertEqual(FindBytesPattern.check(" 48\t8b\n??  24 "), .valid(bytes: 4))
        XCTAssertEqual(FindBytesPattern.check("48 8b??24"), .valid(bytes: 4))
        XCTAssertEqual(FindBytesPattern.check("00"), .valid(bytes: 1))
        XCTAssertEqual(FindBytesPattern.check("?? ff"), .valid(bytes: 2))
        XCTAssertEqual(FindBytesPattern.check(String(repeating: "ff ", count: 256)), .valid(bytes: 256))
        XCTAssertNil(FindBytesPattern.problem(in: "48 8b ?? 24"))
        XCTAssertEqual(FindBytesPattern.maxBytes, 256)
    }

    func testPatternsThatTheServerRefuses() {
        let empty = "the pattern is empty; give hex bytes, with `??` for any byte"
        XCTAssertEqual(FindBytesPattern.check(""), .invalid(empty))
        XCTAssertEqual(FindBytesPattern.check("  \t\n "), .invalid(empty))
        XCTAssertEqual(FindBytesPattern.problem(in: ""), empty)

        let odd = "has an odd number of digits; write each byte as two hex digits or `??`"
        XCTAssertEqual(FindBytesPattern.check("abc"), .invalid("`abc` " + odd))
        // A byte is never split by whitespace.
        XCTAssertEqual(FindBytesPattern.check("4 8b"), .invalid("`4` " + odd))
        XCTAssertEqual(FindBytesPattern.check("?"), .invalid("`?` " + odd))

        let noByte = "is no byte; write two hex digits or `??`"
        XCTAssertEqual(FindBytesPattern.check("zz"), .invalid("`zz` " + noByte))
        XCTAssertEqual(FindBytesPattern.check("4g"), .invalid("`4g` " + noByte))
        XCTAssertEqual(FindBytesPattern.check("?a"), .invalid("`?a` " + noByte))
        // The first group that is wrong is the one named.
        XCTAssertEqual(FindBytesPattern.check("48 zz abc"), .invalid("`zz` " + noByte))
        // The pair is the one that is wrong, not the group.
        XCTAssertEqual(FindBytesPattern.check("48ffzz"), .invalid("`zz` " + noByte))

        XCTAssertEqual(
            FindBytesPattern.check("48 \u{e9}1"),
            .invalid("`\u{e9}1` holds a character that is no hex digit")
        )
        // A no-break space is no whitespace: it is in the group.
        XCTAssertEqual(
            FindBytesPattern.check("48\u{a0}8b"),
            .invalid("`48\u{a0}8b` holds a character that is no hex digit")
        )

        XCTAssertEqual(
            FindBytesPattern.check(String(repeating: "ff ", count: 257)),
            .invalid("the pattern has 257 bytes; at most 256 are allowed")
        )
        // Too long is said before no fixed byte.
        XCTAssertEqual(
            FindBytesPattern.check(String(repeating: "?? ", count: 300)),
            .invalid("the pattern has 300 bytes; at most 256 are allowed")
        )
        XCTAssertEqual(
            FindBytesPattern.check("?? ?? ??"),
            .invalid("the pattern has no fixed byte; every byte is `??`")
        )
    }

    // MARK: - Texts of the list

    func testRowTexts() {
        let inMain = FindBytesMatch(
            address: 0x100000470,
            section: "__TEXT:__text",
            function: FindBytesFunction(name: "main", address: 0x100000460)
        )
        XCTAssertEqual(FindBytesPattern.functionText(for: inMain), "main+0x10")
        XCTAssertEqual(FindBytesPattern.detailText(for: inMain), "__TEXT:__text · main+0x10")

        let atStart = FindBytesMatch(
            address: 0x100000460,
            section: "__TEXT:__text",
            function: FindBytesFunction(name: "main", address: 0x100000460)
        )
        XCTAssertEqual(FindBytesPattern.functionText(for: atStart), "main")

        let alone = FindBytesMatch(address: 0x100004000, section: "__DATA:__data")
        XCTAssertEqual(FindBytesPattern.functionText(for: alone), "no function")
        XCTAssertEqual(FindBytesPattern.detailText(for: alone), "__DATA:__data · no function")

        XCTAssertEqual(FindBytesPattern.countText(matches: 0, truncated: false), "")
        XCTAssertEqual(FindBytesPattern.countText(matches: 0, truncated: true), "")
        XCTAssertEqual(FindBytesPattern.countText(matches: 1, truncated: false), "1 match")
        XCTAssertEqual(FindBytesPattern.countText(matches: 3, truncated: false), "3 matches")
        XCTAssertEqual(FindBytesPattern.countText(matches: 100, truncated: true), "100+ matches")
        XCTAssertEqual(FindBytesPattern.countText(matches: 1, truncated: true), "1+ matches")
    }

    func testStatusTexts() {
        XCTAssertEqual(
            FindBytesPattern.statusText(for: .idle, rowsShown: 0, truncated: false),
            "Type hex bytes, with ?? for any byte, and press Return."
        )
        XCTAssertNil(FindBytesPattern.statusText(for: .idle, rowsShown: 2, truncated: false))
        XCTAssertEqual(FindBytesPattern.statusText(for: .loading, rowsShown: 0, truncated: false), "Searching...")
        XCTAssertNil(FindBytesPattern.statusText(for: .loading, rowsShown: 2, truncated: true))
        XCTAssertEqual(FindBytesPattern.statusText(for: .loaded, rowsShown: 0, truncated: false), "No match.")
        XCTAssertNil(FindBytesPattern.statusText(for: .loaded, rowsShown: 2, truncated: false))
        // A page without a match that stopped early is not "no match".
        XCTAssertNil(FindBytesPattern.statusText(for: .loaded, rowsShown: 0, truncated: true))
        XCTAssertEqual(
            FindBytesPattern.statusText(for: .failed("refused"), rowsShown: 2, truncated: true),
            "refused"
        )

        XCTAssertEqual(
            FindBytesPattern.stoppedNote(stopped: "scan_limit"),
            "Scan limit reached; Load More continues"
        )
        XCTAssertNil(FindBytesPattern.stoppedNote(stopped: "limit"))
        XCTAssertNil(FindBytesPattern.stoppedNote(stopped: nil))
    }

    func testNavigatorHasABytesChoiceAfterCoverage() {
        XCTAssertEqual(
            ProjectNavigator.allCases.map(\.title),
            ["Functions", "Strings", "Search", "Coverage", "Bytes", "Imports", "Sections"]
        )
        XCTAssertEqual(ProjectNavigator.bytes.rawValue, "bytes")
        XCTAssertEqual(ProjectNavigator.bytes.title, "Bytes")
        XCTAssertEqual(FindBytesPattern.pageSize, 100)
    }

    // MARK: - Store flow

    @MainActor
    func testSearchListsTheMatchesOfTheFirstPage() async throws {
        let servers = BytesServers()
        let (store, client) = try await openedStore(servers)
        XCTAssertEqual(store.findBytes, FindBytesState())
        let before = await client.requests
        XCTAssertEqual(before, [], "nothing is asked before a search")

        store.projectNavigator = .bytes
        store.findBytesPattern = Self.pattern
        await store.searchBytes()

        XCTAssertEqual(store.findBytes.load, .loaded)
        XCTAssertEqual(store.findBytes.matches, sampleBytesPages[0].matches)
        XCTAssertTrue(store.findBytes.truncated)
        XCTAssertEqual(store.findBytes.next, 0x100000490)
        XCTAssertEqual(store.findBytes.stopped, "limit")
        XCTAssertEqual(store.findBytes.pattern, Self.pattern)
        let requests = await client.requests
        XCTAssertEqual(
            requests,
            [BytesRequest(imageId: "1", pattern: Self.pattern, section: nil, after: nil, limit: 100)]
        )
        XCTAssertNil(store.bannerMessage)
    }

    @MainActor
    func testLoadMoreAddsThePageAfterTheNextAddress() async throws {
        let servers = BytesServers()
        let (store, client) = try await openedStore(servers)
        store.findBytesPattern = Self.pattern
        await store.searchBytes()

        await store.loadMoreBytes()

        XCTAssertEqual(store.findBytes.load, .loaded)
        XCTAssertEqual(
            store.findBytes.matches,
            sampleBytesPages[0].matches + sampleBytesPages[1].matches
        )
        XCTAssertFalse(store.findBytes.truncated)
        XCTAssertNil(store.findBytes.next)
        XCTAssertNil(store.findBytes.stopped)

        // The search reached the end: Load More asks nothing more.
        await store.loadMoreBytes()
        let requests = await client.requests
        XCTAssertEqual(requests.map(\.after), [nil, 0x100000490])
        XCTAssertEqual(store.findBytes.matches.count, 3)
    }

    @MainActor
    func testLoadMoreKeepsTheSectionThatWasSearched() async throws {
        let servers = BytesServers()
        let (store, client) = try await openedStore(servers)
        store.findBytesPattern = Self.pattern
        store.findBytesSection = "__TEXT:__text"
        await store.searchBytes()

        // The field changes after the search; the next page is of the
        // search that was made.
        store.findBytesPattern = "ff"
        store.findBytesSection = ""
        await store.loadMoreBytes()

        let requests = await client.requests
        XCTAssertEqual(requests.map(\.section), ["__TEXT:__text", "__TEXT:__text"])
        XCTAssertEqual(requests.map(\.pattern), [Self.pattern, Self.pattern])
        XCTAssertEqual(store.findBytes.matches.count, 3)
        XCTAssertEqual(store.findBytes.section, "__TEXT:__text")
    }

    @MainActor
    func testScanLimitPageHasNoMatchAndLoadMoreContinues() async throws {
        let servers = BytesServers()
        let (store, client) = try await openedStore(servers)
        store.findBytesPattern = "de ad be ef"

        await store.searchBytes()

        XCTAssertEqual(store.findBytes.load, .loaded)
        XCTAssertEqual(store.findBytes.matches, [])
        XCTAssertTrue(store.findBytes.truncated)
        XCTAssertEqual(store.findBytes.stopped, "scan_limit")
        XCTAssertEqual(FindBytesPattern.stoppedNote(stopped: store.findBytes.stopped), FindBytesPattern.scanLimitNote)
        XCTAssertNil(
            FindBytesPattern.statusText(
                for: store.findBytes.load,
                rowsShown: store.findBytes.matches.count,
                truncated: store.findBytes.truncated
            ),
            "an early stop is not a search without a match"
        )

        await store.loadMoreBytes()

        XCTAssertEqual(store.findBytes.matches.map(\.address), [0x100200000])
        XCTAssertFalse(store.findBytes.truncated)
        XCTAssertNil(store.findBytes.stopped)
        let requests = await client.requests
        XCTAssertEqual(requests.map(\.after), [nil, 0x100100000])
    }

    @MainActor
    func testSearchWithoutAMatchSaysSo() async throws {
        let servers = BytesServers()
        let (store, _) = try await openedStore(servers)
        store.findBytesPattern = "11 22"

        await store.searchBytes()

        XCTAssertEqual(store.findBytes.load, .loaded)
        XCTAssertEqual(store.findBytes.matches, [])
        XCTAssertEqual(
            FindBytesPattern.statusText(for: .loaded, rowsShown: 0, truncated: store.findBytes.truncated),
            "No match."
        )
    }

    @MainActor
    func testPatternThatIsNoPatternAsksNothingAndClearsTheRows() async throws {
        let servers = BytesServers()
        let (store, client) = try await openedStore(servers)
        store.findBytesPattern = Self.pattern
        await store.searchBytes()
        XCTAssertEqual(store.findBytes.matches.count, 2)

        store.findBytesPattern = "abc"
        await store.searchBytes()

        XCTAssertEqual(store.findBytes.load, .failed(Self.oddMessage))
        XCTAssertEqual(store.findBytes.matches, [])
        XCTAssertFalse(store.findBytes.truncated)
        XCTAssertNil(store.findBytes.next)
        let requests = await client.requests
        XCTAssertEqual(requests.count, 1, "only the first pattern was asked")

        // Load More has nothing to continue.
        await store.loadMoreBytes()
        let after = await client.requests
        XCTAssertEqual(after.count, 1)
    }

    @MainActor
    func testRefusalShowsTheServerMessageAndKeepsTheRowsOfAFailedLoadMore() async throws {
        let servers = BytesServers()
        let (store, client) = try await openedStore(servers)
        store.findBytesPattern = Self.pattern
        let refusal = bytesRefusal(400, "invalid_args", "invalid pattern: " + Self.oddMessage)

        await client.refuse(refusal)
        await store.searchBytes()

        XCTAssertEqual(store.findBytes.load, .failed("invalid_args: invalid pattern: " + Self.oddMessage))
        XCTAssertEqual(store.findBytes.matches, [])
        XCTAssertNil(store.bannerMessage, "the navigator says it")

        await client.refuse(nil)
        await store.searchBytes()
        XCTAssertEqual(store.findBytes.load, .loaded)
        XCTAssertEqual(store.findBytes.matches.count, 2)

        // A failed Load More keeps the rows and the next address.
        await client.refuse(bytesRefusal(500, "store_error", "the image could not be read"))
        await store.loadMoreBytes()
        XCTAssertEqual(store.findBytes.load, .failed("store_error: the image could not be read"))
        XCTAssertEqual(store.findBytes.matches.count, 2)
        XCTAssertEqual(store.findBytes.next, 0x100000490)
        XCTAssertTrue(store.findBytes.truncated)

        await client.refuse(nil)
        await store.loadMoreBytes()
        XCTAssertEqual(store.findBytes.load, .loaded)
        XCTAssertEqual(store.findBytes.matches.count, 3)
    }

    @MainActor
    func testAnswerOfAnOlderSearchIsDropped() async throws {
        let servers = BytesServers()
        let (store, client) = try await openedStore(servers)
        store.findBytesPattern = Self.pattern

        await client.holdNext()
        let older = Task { await store.searchBytes() }
        let waiting = await bytesWaitUntil { await client.isWaiting }
        XCTAssertTrue(waiting)
        XCTAssertEqual(store.findBytes.load, .loading)

        // A newer search is answered first.
        store.findBytesPattern = "de ad be ef"
        await store.searchBytes()
        XCTAssertEqual(store.findBytes.pattern, "de ad be ef")
        XCTAssertEqual(store.findBytes.stopped, "scan_limit")

        await client.release()
        await older.value

        XCTAssertEqual(store.findBytes.pattern, "de ad be ef", "the older answer is dropped")
        XCTAssertEqual(store.findBytes.matches, [])
        XCTAssertEqual(store.findBytes.stopped, "scan_limit")
        XCTAssertEqual(store.findBytes.load, .loaded)
    }

    @MainActor
    func testAnswerAfterTheImageWasOpenedAgainIsDroppedAndTheFieldsReset() async throws {
        let servers = BytesServers()
        let (store, _) = try await openedStore(servers)
        store.projectNavigator = .bytes
        store.findBytesPattern = Self.pattern
        store.findBytesSection = "__TEXT:__text"
        await store.searchBytes()
        XCTAssertEqual(store.findBytes.matches.count, 2)

        await store.openProject(URL(fileURLWithPath: bytesProjectPath))

        XCTAssertEqual(store.findBytes, FindBytesState())
        XCTAssertEqual(store.findBytesPattern, "")
        XCTAssertEqual(store.findBytesSection, "")
        XCTAssertEqual(store.projectNavigator, .bytes, "the navigator stays")

        // A search that is on its way when the image changes is dropped.
        let reopened = try XCTUnwrap(servers.client(ofProject: bytesProjectPath))
        store.findBytesPattern = Self.pattern
        await reopened.holdNext()
        let running = Task { await store.searchBytes() }
        let waiting = await bytesWaitUntil { await reopened.isWaiting }
        XCTAssertTrue(waiting)
        await store.openProject(URL(fileURLWithPath: bytesProjectPath))
        await reopened.release()
        await running.value

        XCTAssertEqual(store.findBytes, FindBytesState(), "the answer for the image that was shown is dropped")
        XCTAssertEqual(store.findBytesPattern, "")
    }

    @MainActor
    func testWithoutAnImageNothingIsAsked() async {
        let client = MinimalBytesClient()
        let store = WorkbenchStore(client: client)
        store.findBytesPattern = Self.pattern

        await store.searchBytes()

        XCTAssertEqual(store.findBytes.load, .failed("No binary is loaded."))
        XCTAssertEqual(store.findBytes.matches, [])
    }

    /// A click on a match goes to its address on the jump path, and Back
    /// returns.
    @MainActor
    func testJumpToAMatchAndBackReturns() async throws {
        let servers = BytesServers()
        let (store, _) = try await openedStore(servers)
        store.findBytesPattern = Self.pattern
        await store.searchBytes()
        let match = try XCTUnwrap(store.findBytes.matches.first)
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        XCTAssertEqual(store.backAddressRoutes, [])

        let opened = await store.openFindBytesMatch(match)

        XCTAssertTrue(opened)
        XCTAssertEqual(match.address, 0x100000470)
        XCTAssertEqual(store.selectedInstruction?.address, 0x100000470)
        XCTAssertEqual(store.backAddressRoutes, [Self.helper])

        await store.navigateBack()
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        XCTAssertEqual(store.forwardAddressRoutes, [0x100000470])
        XCTAssertEqual(store.findBytes.matches.count, 2, "Back keeps the matches")
        XCTAssertEqual(store.findBytes.load, .loaded)
    }

    // MARK: - Fixtures

    private static let pattern = "48 8b ?? 24"

    /// A store with the project at `path` open, and the stand-in client
    /// of that project. Its first server is not started, as at the launch
    /// of the app.
    @MainActor
    private func openedStore(
        _ servers: BytesServers,
        project path: String = bytesProjectPath
    ) async throws -> (WorkbenchStore, BytesClient) {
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
        configuration.protocolClasses = [BytesURLProtocol.self]
        return URLSession(configuration: configuration)
    }
}

// MARK: - Sample answers

private let bytesProjectPath = "/damsel-tests/projects/sample.damsel"

/// A page with a match in a function and one in no function, which the
/// server cut at its limit.
private let bytesPageJSON = #"""
{
  "pattern_bytes": 4,
  "matches": [
    {"address": "0x100000470", "section": "__TEXT:__text",
     "function": {"name": "main", "address": "0x100000460"}},
    {"address": "0xfffffff007004000", "section": ".data", "function": null}
  ],
  "truncated": true,
  "next": "0xfffffff007004000",
  "stopped": "limit",
  "scanned": 1234
}
"""#

/// The two pages the stand-in server gives for `48 8b ?? 24`: the first
/// stopped at its limit, the second the end of the image.
private let sampleBytesPages: [FindBytesResponse] = [
    FindBytesResponse(
        patternBytes: 4,
        matches: [
            FindBytesMatch(
                address: 0x100000470,
                section: "__TEXT:__text",
                function: FindBytesFunction(name: "main", address: 0x100000460)
            ),
            FindBytesMatch(address: 0x100000490, section: "__TEXT:__text", function: nil),
        ],
        truncated: true,
        next: 0x100000490,
        stopped: "limit",
        scanned: 300
    ),
    FindBytesResponse(
        patternBytes: 4,
        matches: [
            FindBytesMatch(
                address: 0x1000004c0,
                section: "__TEXT:__text",
                function: FindBytesFunction(name: "helper", address: 0x1000004b8)
            ),
        ],
        truncated: false,
        next: nil,
        stopped: nil,
        scanned: 500
    ),
]

/// What the stand-in server answers for a request: the two pages for
/// `48 8b ?? 24`; for `de ad be ef` a page that the scan limit cut with no
/// match, then one match; nothing for any other pattern.
private func sampleBytesAnswer(pattern: String, after: UInt64?) -> FindBytesResponse {
    if pattern == "48 8b ?? 24" {
        return after == nil ? sampleBytesPages[0] : sampleBytesPages[1]
    }
    if pattern == "de ad be ef" {
        if after == nil {
            return FindBytesResponse(
                patternBytes: 4,
                matches: [],
                truncated: true,
                next: 0x100100000,
                stopped: "scan_limit",
                scanned: 268_435_456
            )
        }
        return FindBytesResponse(
            patternBytes: 4,
            matches: [FindBytesMatch(address: 0x100200000, section: "__TEXT:__text", function: nil)],
            truncated: false,
            scanned: 1000
        )
    }
    return FindBytesResponse(patternBytes: 2, matches: [], truncated: false, scanned: 10)
}

private func sampleBytesImage() -> ImageUploadResponse {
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
private func bytesRefusal(_ status: Int, _ code: String, _ message: String) -> DamselClientError {
    .httpStatus(status, DamselAPIErrorResponse(code: code, message: message, details: nil))
}

// MARK: - Stand-ins

/// Waits until `condition` holds, for about two seconds at most.
private func bytesWaitUntil(_ condition: @MainActor () async -> Bool) async -> Bool {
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
private final class BytesServers {
    private(set) var servers: [BytesServer] = []
    private var clients: [String: BytesClient] = [:]

    func makeServer() -> BytesServer {
        let url = URL(string: "http://127.0.0.1:\(39_000 + servers.count)/")!
        let server = BytesServer(url: url)
        servers.append(server)
        return server
    }

    func makeClient(for url: URL) -> BytesClient {
        var bound: String?
        if let server = servers.first(where: { $0.url == url }), let last = server.startedProjects.last {
            bound = last
        }
        let client = BytesClient(projectId: bound)
        clients[bound ?? ""] = client
        return client
    }

    /// The client of the server that was started with the folder `path`.
    func client(ofProject path: String) -> BytesClient? {
        clients[path]
    }
}

/// A server that starts at once and keeps the project of each start.
private final class BytesServer: DamselServerStarting, @unchecked Sendable {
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

/// What the find-bytes route was asked for.
private struct BytesRequest: Equatable {
    let imageId: String
    let pattern: String
    let section: String?
    let after: UInt64?
    let limit: Int
}

/// Answers as the server of one project does, see `sampleBytesAnswer`. The
/// next request can be made to wait until it is released. A refusal that
/// was set is thrown in place of the answer. Every request is kept.
private actor BytesClient: WorkbenchAPIClient {
    private let projectId: String?
    private var holdsNext = false
    private var waiters: [CheckedContinuation<Void, Never>] = []
    private var refusal: DamselClientError?
    private(set) var requests: [BytesRequest] = []

    init(projectId: String?) {
        self.projectId = projectId
    }

    /// Makes the next request wait until `release` is called.
    func holdNext() {
        holdsNext = true
    }

    func release() {
        holdsNext = false
        let released = waiters
        waiters = []
        for continuation in released {
            continuation.resume()
        }
    }

    var isWaiting: Bool {
        !waiters.isEmpty
    }

    /// Refuses the requests with `error`, or answers them again for nil.
    func refuse(_ error: DamselClientError?) {
        refusal = error
    }

    private func waitIfHeld() async {
        guard holdsNext else {
            return
        }
        holdsNext = false
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            waiters.append(continuation)
        }
    }

    // MARK: Image routes

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        sampleBytesImage()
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

    func findBytes(
        imageId: String,
        pattern: String,
        section: String?,
        after: UInt64?,
        limit: Int
    ) async throws -> FindBytesResponse {
        requests.append(BytesRequest(imageId: imageId, pattern: pattern, section: section, after: after, limit: limit))
        await waitIfHeld()
        if let refusal {
            throw refusal
        }
        return sampleBytesAnswer(pattern: pattern, after: after)
    }

    // MARK: Project routes

    func serverSession() async throws -> SessionResponse {
        guard let projectId else {
            return SessionResponse(project: nil)
        }
        return SessionResponse(
            project: ProjectSession(id: projectId, name: "sample", sources: [], image: sampleBytesImage())
        )
    }

    func projectFunctions(projectId: String, query: ProjectFunctionsQuery) async throws -> [ProjectFunction] {
        []
    }
}

/// A client with the routes every client has and nothing more.
private final class MinimalBytesClient: WorkbenchAPIClient {
    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        sampleBytesImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        throw DamselClientError.invalidResponse
    }
}

/// One request as the stand-in URL protocol saw it.
private struct CapturedBytesRequest {
    let method: String
    let url: String
    let token: String?
}

private final class BytesURLProtocol: URLProtocol {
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

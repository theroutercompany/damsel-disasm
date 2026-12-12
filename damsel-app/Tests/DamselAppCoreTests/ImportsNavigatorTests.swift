import Foundation
import XCTest
@testable import DamselAppCore

/// The Imports navigator of an image (issue 542): the answer of the
/// imports route, the request of the client, the rules of the list, and the
/// store flow against a stand-in server.
final class ImportsNavigatorTests: XCTestCase {
    private static let refusedOffset = "invalid `offset`: expected a non-negative integer"

    override func tearDown() {
        ImportsURLProtocol.handler = nil
        super.tearDown()
    }

    // MARK: - Answers of the server

    func testAnswerWithNullsDecodes() throws {
        let answer = try JSONDecoder().decode(ImportsResponse.self, from: Data(importsPageJSON.utf8))

        XCTAssertEqual(
            answer,
            ImportsResponse(
                imports: [
                    ImportEntry(
                        name: "_puts",
                        library: "/usr/lib/libSystem.B.dylib",
                        address: 0x100008018,
                        isLazy: true,
                        isWeak: false
                    ),
                    // An address above 2^53 arrives as an exact hex string.
                    ImportEntry(
                        name: "_big",
                        library: "/usr/lib/libSystem.B.dylib",
                        address: 0xffff_fff0_0700_4000,
                        isLazy: false,
                        isWeak: true
                    ),
                    // An ELF import says nothing but its name.
                    ImportEntry(name: "free", library: nil, address: nil, isLazy: nil, isWeak: nil),
                ],
                total: 9,
                offset: 0,
                limit: 100
            )
        )
        XCTAssertNil(answer.imports[2].address)
        XCTAssertNil(answer.imports[2].isLazy)
        XCTAssertNil(answer.imports[2].isWeak)
    }

    func testEntryWithOnlyANameDecodes() throws {
        let json = #"{"imports":[{"name":"x"}],"total":1,"offset":0,"limit":100}"#
        let answer = try JSONDecoder().decode(ImportsResponse.self, from: Data(json.utf8))

        XCTAssertEqual(answer.imports, [ImportEntry(name: "x")])
        XCTAssertEqual(answer.total, 1)
    }

    // MARK: - Request of the client

    func testQueryEscapesTheFilterAndLeavesOutWhatIsNotSet() {
        XCTAssertEqual(
            DamselAPIClient.importsQuery(query: nil, offset: 0, limit: 100),
            "offset=0&limit=100"
        )
        XCTAssertEqual(
            DamselAPIClient.importsQuery(query: "puts", offset: 100, limit: 50),
            "q=puts&offset=100&limit=50"
        )
        XCTAssertEqual(
            DamselAPIClient.importsQuery(query: "a b&c", offset: 0, limit: 5),
            "q=a%20b%26c&offset=0&limit=5"
        )
        // An empty filter names none.
        XCTAssertEqual(
            DamselAPIClient.importsQuery(query: "", offset: 3, limit: 1),
            "offset=3&limit=1"
        )
    }

    func testClientAsksTheImportsRoute() async throws {
        var captured: [CapturedImportsRequest] = []
        ImportsURLProtocol.handler = { request in
            let url = try XCTUnwrap(request.url)
            captured.append(
                CapturedImportsRequest(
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
            return (try XCTUnwrap(response), Data(importsPageJSON.utf8))
        }
        let printedLine = "UI available at http://127.0.0.1:31337/#token=0a1b2c3d\n"
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(DamselServerProcess.parseReadyURL(from: printedLine)),
            session: Self.stubbedSession()
        )

        let first = try await client.imageImports(imageId: "1", query: nil, offset: 0, limit: 100)
        let second = try await client.imageImports(imageId: "1", query: "put", offset: 100, limit: 50)

        XCTAssertEqual(first.imports.count, 3)
        XCTAssertEqual(second.total, 9)
        XCTAssertEqual(captured.map(\.method), ["GET", "GET"])
        XCTAssertEqual(
            captured.map(\.url),
            [
                "http://127.0.0.1:31337/api/images/1/imports?offset=0&limit=100",
                "http://127.0.0.1:31337/api/images/1/imports?q=put&offset=100&limit=50",
            ]
        )
        XCTAssertEqual(captured.map(\.token), ["0a1b2c3d", "0a1b2c3d"])
    }

    func testClientReportsTheMessageOfARefusedPaging() async throws {
        ImportsURLProtocol.handler = { request in
            let response = HTTPURLResponse(
                url: try XCTUnwrap(request.url),
                statusCode: 400,
                httpVersion: nil,
                headerFields: ["Content-Type": "application/json"]
            )
            return (
                try XCTUnwrap(response),
                Data(
                    (#"{"code":"invalid_args","message":""#
                        + Self.refusedOffset
                        + #"","details":null}"#).utf8
                )
            )
        }
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(URL(string: "http://127.0.0.1:31337/")),
            session: Self.stubbedSession()
        )

        do {
            _ = try await client.imageImports(imageId: "1", query: nil, offset: -1, limit: 100)
            XCTFail("A refused request must throw.")
        } catch {
            XCTAssertEqual(error.localizedDescription, "invalid_args: " + Self.refusedOffset)
        }
    }

    /// A client that has no imports route refuses, so the fakes of the
    /// other tests need no change.
    func testClientWithoutTheRouteRefuses() async {
        let client = MinimalImportsClient()
        do {
            _ = try await client.imageImports(imageId: "1", query: nil, offset: 0, limit: 1)
            XCTFail("A client without the route must throw.")
        } catch {
            XCTAssertEqual(error as? DamselClientError, .invalidResponse)
        }
    }

    // MARK: - Rules of the list

    func testNavigatorHasAnImportsChoiceAfterBytes() {
        XCTAssertEqual(
            ProjectNavigator.allCases.map(\.title),
            ["Functions", "Strings", "Search", "Coverage", "Bytes", "Imports", "Sections"]
        )
        XCTAssertEqual(ProjectNavigator.imports.rawValue, "imports")
        XCTAssertEqual(ProjectNavigator.imports.title, "Imports")
        XCTAssertEqual(ImportsList.pageSize, 100)
    }

    func testFilterTextIsTrimmedAndEmptyAsksForEverything() {
        XCTAssertEqual(ImportsList.queryText("  puts "), "puts")
        XCTAssertNil(ImportsList.queryText(""))
        XCTAssertNil(ImportsList.queryText(" \t\n"))
    }

    func testLibraryShowsTheLastPathComponent() {
        XCTAssertEqual(ImportsList.libraryName("/usr/lib/libSystem.B.dylib"), "libSystem.B.dylib")
        XCTAssertEqual(ImportsList.libraryName("@rpath/Foo.framework/Foo"), "Foo")
        XCTAssertEqual(ImportsList.libraryName("libc.so.6"), "libc.so.6")
        XCTAssertEqual(ImportsList.libraryName("/usr/lib/"), "lib")
        XCTAssertEqual(ImportsList.libraryName("/"), "/")
        XCTAssertNil(ImportsList.libraryName(""))
        XCTAssertNil(ImportsList.libraryName(nil))
    }

    func testRowTexts() {
        let puts = ImportEntry(
            name: "_puts",
            library: "/usr/lib/libSystem.B.dylib",
            address: 0x100008018,
            isLazy: true,
            isWeak: false
        )
        XCTAssertEqual(
            ImportsList.detailText(for: puts, address: "0x100008018"),
            "0x100008018 · libSystem.B.dylib · lazy"
        )
        XCTAssertEqual(
            ImportsList.helpText(for: puts, address: "0x100008018"),
            "Jump to 0x100008018\nLibrary: /usr/lib/libSystem.B.dylib"
        )
        XCTAssertTrue(ImportsList.canOpen(puts))

        let both = ImportEntry(
            name: "_w",
            library: "/usr/lib/libz.dylib",
            address: 0x100008020,
            isLazy: true,
            isWeak: true
        )
        XCTAssertEqual(
            ImportsList.detailText(for: both, address: "0x100008020"),
            "0x100008020 · libz.dylib · lazy · weak"
        )

        let noAddress = ImportEntry(name: "free", library: nil, address: nil, isLazy: nil, isWeak: true)
        XCTAssertEqual(ImportsList.detailText(for: noAddress, address: nil), "no address · weak")
        XCTAssertEqual(
            ImportsList.helpText(for: noAddress, address: nil),
            "This import has no address in this image, so it cannot be opened."
        )
        XCTAssertFalse(ImportsList.canOpen(noAddress))

        let plain = ImportEntry(name: "free", library: nil, address: 0x4000, isLazy: nil, isWeak: nil)
        XCTAssertEqual(ImportsList.detailText(for: plain, address: "0x4000"), "0x4000")
        XCTAssertEqual(ImportsList.helpText(for: plain, address: "0x4000"), "Jump to 0x4000")
    }

    func testCountAndStatusTexts() {
        XCTAssertEqual(ImportsList.countText(shown: 0, total: nil), "")
        XCTAssertEqual(ImportsList.countText(shown: 2, total: 9), "2 of 9")
        XCTAssertEqual(ImportsList.countText(shown: 9, total: 9), "9")
        XCTAssertEqual(ImportsList.countText(shown: 0, total: 0), "0")

        XCTAssertEqual(ImportsList.statusText(load: .idle, rowsShown: 0, filtered: false), "Loading imports...")
        XCTAssertNil(ImportsList.statusText(load: .idle, rowsShown: 2, filtered: false))
        XCTAssertEqual(ImportsList.statusText(load: .loading, rowsShown: 0, filtered: true), "Loading imports...")
        XCTAssertNil(ImportsList.statusText(load: .loading, rowsShown: 2, filtered: true))
        XCTAssertEqual(ImportsList.statusText(load: .loaded, rowsShown: 0, filtered: false), "No imports.")
        XCTAssertEqual(
            ImportsList.statusText(load: .loaded, rowsShown: 0, filtered: true),
            "No import matches the filter."
        )
        XCTAssertNil(ImportsList.statusText(load: .loaded, rowsShown: 2, filtered: true))
        XCTAssertEqual(ImportsList.statusText(load: .failed("refused"), rowsShown: 2, filtered: false), "refused")
    }

    func testLoadMoreNeedsRowsAndAHigherTotal() {
        var state = ImportsState()
        XCTAssertFalse(ImportsList.hasMore(state))
        state.imports = [ImportEntry(name: "a"), ImportEntry(name: "b")]
        state.total = 5
        state.load = .loaded
        XCTAssertTrue(ImportsList.hasMore(state))
        state.load = .failed("refused")
        XCTAssertTrue(ImportsList.hasMore(state), "a failed Load More can be asked again")
        state.load = .loading
        XCTAssertFalse(ImportsList.hasMore(state))
        state.load = .loaded
        state.total = 2
        XCTAssertFalse(ImportsList.hasMore(state))
        state.total = nil
        XCTAssertFalse(ImportsList.hasMore(state))
    }

    func testRetryIsOfferedWhenTheFirstPageFailed() {
        var state = ImportsState()
        XCTAssertFalse(ImportsList.canRetry(state))
        state.load = .failed("refused")
        XCTAssertTrue(ImportsList.canRetry(state))
        state.imports = [ImportEntry(name: "a")]
        state.total = 5
        XCTAssertFalse(ImportsList.canRetry(state), "rows that were listed offer Load More instead")
    }

    // MARK: - Store flow

    @MainActor
    func testFirstPageIsAskedOnceWhenTheListShows() async throws {
        let servers = ImportsServers()
        let (store, client) = try await openedStore(servers)
        XCTAssertEqual(store.importsState, ImportsState())
        let before = await client.requests
        XCTAssertEqual(before, [], "nothing is asked before the list shows")

        store.projectNavigator = .imports
        await store.loadImportsIfNeeded()

        XCTAssertEqual(store.importsState.load, .loaded)
        XCTAssertEqual(store.importsState.imports, Array(sampleImports.prefix(2)))
        XCTAssertEqual(store.importsState.total, 5)
        XCTAssertEqual(store.importsState.filter, "")
        let requests = await client.requests
        XCTAssertEqual(requests, [ImportsRequest(imageId: "1", query: nil, offset: 0, limit: 100)])
        XCTAssertNil(store.bannerMessage)

        await store.loadImportsIfNeeded()
        let after = await client.requests
        XCTAssertEqual(after.count, 1, "a list that was asked for is not asked again")
    }

    @MainActor
    func testLoadMoreAddsThePageAtTheOffset() async throws {
        let servers = ImportsServers()
        let (store, client) = try await openedStore(servers)
        await store.loadImportsIfNeeded()

        await store.loadMoreImports()
        XCTAssertEqual(store.importsState.imports, Array(sampleImports.prefix(4)))
        XCTAssertEqual(store.importsState.load, .loaded)

        await store.loadMoreImports()
        XCTAssertEqual(store.importsState.imports, sampleImports)
        XCTAssertFalse(ImportsList.hasMore(store.importsState))

        // Every import is listed: Load More asks nothing more.
        await store.loadMoreImports()
        let requests = await client.requests
        XCTAssertEqual(requests.map(\.offset), [0, 2, 4])
        XCTAssertEqual(store.importsState.imports.count, 5)
    }

    @MainActor
    func testLoadMoreKeepsTheFilterThatWasAsked() async throws {
        let servers = ImportsServers()
        let (store, client) = try await openedStore(servers)
        store.importsDelay = {}
        store.importsFilterText = "_"
        let listed = await importsWaitUntil { store.importsState.load == .loaded && store.importsState.filter == "_" }
        XCTAssertTrue(listed)

        await store.loadMoreImports()

        let requests = await client.requests
        XCTAssertEqual(requests.map(\.query), ["_", "_"])
        XCTAssertEqual(requests.map(\.offset), [0, 2])
        XCTAssertEqual(store.importsState.imports.count, 4)
    }

    /// Typing waits for a pause, asks once for the last text, and the rows
    /// that were listed stay until the answer.
    @MainActor
    func testTypingAsksOnceAfterThePause() async throws {
        let servers = ImportsServers()
        let (store, client) = try await openedStore(servers)
        await store.loadImportsIfNeeded()
        let gate = ImportsDelayGate()
        store.importsDelay = { await gate.wait() }

        store.importsFilterText = "m"
        store.importsFilterText = "ma"
        store.importsFilterText = "  mal "
        let waiting = await importsWaitUntil { gate.waitingCount == 1 }
        XCTAssertTrue(waiting)
        var requests = await client.requests
        XCTAssertEqual(requests.count, 1, "nothing is sent during the pause")
        XCTAssertEqual(store.importsState.load, .loading)
        XCTAssertEqual(store.importsState.imports.count, 2, "the rows stay until the answer")

        gate.releaseAll()
        let answered = await importsWaitUntil {
            store.importsState.load == .loaded && store.importsState.filter == "mal"
        }
        XCTAssertTrue(answered)

        requests = await client.requests
        XCTAssertEqual(requests.last, ImportsRequest(imageId: "1", query: "mal", offset: 0, limit: 100))
        XCTAssertEqual(requests.count, 2)
        XCTAssertEqual(store.importsState.imports.map(\.name), ["_malloc"])
        XCTAssertEqual(store.importsState.total, 1)
        XCTAssertEqual(gate.waitingCount, 0)
    }

    @MainActor
    func testClearingTheFilterAsksForEveryImportAgain() async throws {
        let servers = ImportsServers()
        let (store, client) = try await openedStore(servers)
        store.importsDelay = {}
        store.importsFilterText = "free"
        let filtered = await importsWaitUntil {
            store.importsState.load == .loaded && store.importsState.filter == "free"
        }
        XCTAssertTrue(filtered)
        XCTAssertEqual(store.importsState.imports.map(\.name), ["_free"])

        store.importsFilterText = ""
        let everything = await importsWaitUntil {
            store.importsState.load == .loaded && store.importsState.imports.count == 2
        }
        XCTAssertTrue(everything)

        let requests = await client.requests
        XCTAssertEqual(requests.map(\.query), ["free", nil])
        XCTAssertEqual(store.importsState.total, 5)
        XCTAssertEqual(store.importsState.filter, "")
    }

    @MainActor
    func testFilterThatMatchesNothingSaysSo() async throws {
        let servers = ImportsServers()
        let (store, _) = try await openedStore(servers)
        store.importsDelay = {}
        store.importsFilterText = "zzz"
        let answered = await importsWaitUntil {
            store.importsState.load == .loaded && store.importsState.filter == "zzz"
        }
        XCTAssertTrue(answered)

        XCTAssertEqual(store.importsState.imports, [])
        XCTAssertEqual(store.importsState.total, 0)
        XCTAssertEqual(
            ImportsList.statusText(load: store.importsState.load, rowsShown: 0, filtered: true),
            "No import matches the filter."
        )
    }

    @MainActor
    func testRefusalShowsTheServerMessageAndKeepsTheRowsOfAFailedLoadMore() async throws {
        let servers = ImportsServers()
        let (store, client) = try await openedStore(servers)
        let refusal = importsRefusal(400, "invalid_args", Self.refusedOffset)

        await client.refuse(refusal)
        await store.loadImports()

        XCTAssertEqual(store.importsState.load, .failed("invalid_args: " + Self.refusedOffset))
        XCTAssertEqual(store.importsState.imports, [])
        XCTAssertNil(store.importsState.total)
        XCTAssertNil(store.bannerMessage, "the navigator says it")
        XCTAssertFalse(ImportsList.hasMore(store.importsState))

        await client.refuse(nil)
        await store.loadImports()
        XCTAssertEqual(store.importsState.load, .loaded)
        XCTAssertEqual(store.importsState.imports.count, 2)

        // A failed Load More keeps the rows and can be asked again.
        await client.refuse(importsRefusal(500, "store_error", "the image could not be read"))
        await store.loadMoreImports()
        XCTAssertEqual(store.importsState.load, .failed("store_error: the image could not be read"))
        XCTAssertEqual(store.importsState.imports.count, 2)
        XCTAssertEqual(store.importsState.total, 5)
        XCTAssertTrue(ImportsList.hasMore(store.importsState))

        await client.refuse(nil)
        await store.loadMoreImports()
        XCTAssertEqual(store.importsState.load, .loaded)
        XCTAssertEqual(store.importsState.imports.count, 4)
    }

    @MainActor
    func testAnswerOfAnOlderFilterIsDropped() async throws {
        let servers = ImportsServers()
        let (store, client) = try await openedStore(servers)
        store.importsDelay = {}

        await client.holdNext()
        let older = Task { await store.loadImports() }
        let held = await importsWaitUntil { await client.isWaiting }
        XCTAssertTrue(held)
        XCTAssertEqual(store.importsState.load, .loading)

        // A newer filter is answered first.
        store.importsFilterText = "free"
        let newer = await importsWaitUntil {
            store.importsState.load == .loaded && store.importsState.filter == "free"
        }
        XCTAssertTrue(newer)

        await client.release()
        await older.value

        XCTAssertEqual(store.importsState.imports.map(\.name), ["_free"], "the older answer is dropped")
        XCTAssertEqual(store.importsState.total, 1)
        XCTAssertEqual(store.importsState.filter, "free")
        XCTAssertEqual(store.importsState.load, .loaded)
        let requests = await client.requests
        XCTAssertEqual(requests.map(\.query), [nil, "free"])
    }

    @MainActor
    func testLoadMoreAnswerOfAnOlderFilterIsDropped() async throws {
        let servers = ImportsServers()
        let (store, client) = try await openedStore(servers)
        store.importsDelay = {}
        await store.loadImportsIfNeeded()

        await client.holdNext()
        let older = Task { await store.loadMoreImports() }
        let held = await importsWaitUntil { await client.isWaiting }
        XCTAssertTrue(held)

        store.importsFilterText = "free"
        let newer = await importsWaitUntil {
            store.importsState.load == .loaded && store.importsState.filter == "free"
        }
        XCTAssertTrue(newer)

        await client.release()
        await older.value

        XCTAssertEqual(store.importsState.imports.map(\.name), ["_free"], "the page of the older filter is dropped")
        XCTAssertEqual(store.importsState.total, 1)
        XCTAssertEqual(store.importsState.load, .loaded)
    }

    @MainActor
    func testAnswerAfterTheImageWasOpenedAgainIsDroppedAndTheFieldReset() async throws {
        let servers = ImportsServers()
        let (store, _) = try await openedStore(servers)
        store.projectNavigator = .imports
        store.importsDelay = {}
        store.importsFilterText = "_"
        let listed = await importsWaitUntil { store.importsState.load == .loaded && store.importsState.filter == "_" }
        XCTAssertTrue(listed)

        await store.openProject(URL(fileURLWithPath: importsProjectPath))

        XCTAssertEqual(store.importsState, ImportsState())
        XCTAssertEqual(store.importsFilterText, "")
        XCTAssertEqual(store.projectNavigator, .imports, "the navigator stays")

        // A request that is on its way when the image changes is dropped.
        let reopened = try XCTUnwrap(servers.client(ofProject: importsProjectPath))
        await reopened.holdNext()
        let running = Task { await store.loadImports() }
        let waiting = await importsWaitUntil { await reopened.isWaiting }
        XCTAssertTrue(waiting)
        await store.openProject(URL(fileURLWithPath: importsProjectPath))
        await reopened.release()
        await running.value

        XCTAssertEqual(store.importsState, ImportsState(), "the answer for the image that was shown is dropped")
        XCTAssertEqual(store.importsFilterText, "")
    }

    /// A filter that waits for its pause when the image changes asks
    /// nothing for the image that went.
    @MainActor
    func testPausedFilterIsDroppedWhenTheImageChanges() async throws {
        let servers = ImportsServers()
        let (store, client) = try await openedStore(servers)
        let gate = ImportsDelayGate()
        store.importsDelay = { await gate.wait() }
        store.importsFilterText = "free"
        let pending = try XCTUnwrap(store.importsTask)
        let waiting = await importsWaitUntil { gate.waitingCount == 1 }
        XCTAssertTrue(waiting)

        await store.openProject(URL(fileURLWithPath: importsProjectPath))
        gate.releaseAll()
        await pending.value

        XCTAssertEqual(store.importsState, ImportsState())
        XCTAssertEqual(store.importsFilterText, "")
        let requests = await client.requests
        XCTAssertEqual(requests, [])
        let reopened = try XCTUnwrap(servers.client(ofProject: importsProjectPath))
        let reopenedRequests = await reopened.requests
        XCTAssertEqual(reopenedRequests, [])
    }

    @MainActor
    func testWithoutAnImageNothingIsAsked() async {
        let client = MinimalImportsClient()
        let store = WorkbenchStore(client: client)

        await store.loadImportsIfNeeded()
        XCTAssertEqual(store.importsState, ImportsState())

        await store.loadImports()
        XCTAssertEqual(store.importsState.load, .failed("No binary is loaded."))
        XCTAssertEqual(store.importsState.imports, [])

        // Typing with no image asks nothing.
        let gate = ImportsDelayGate()
        store.importsDelay = { await gate.wait() }
        store.importsFilterText = "free"
        XCTAssertNil(store.importsTask)
        XCTAssertEqual(store.importsState, ImportsState())
        XCTAssertEqual(gate.waitingCount, 0)
    }

    // MARK: - Jump

    /// A click on an import with an address goes there on the jump path,
    /// and Back returns.
    @MainActor
    func testJumpToAnImportAndBackReturns() async throws {
        let servers = ImportsServers()
        let (store, _) = try await openedStore(servers)
        await store.loadImportsIfNeeded()
        let entry = try XCTUnwrap(store.importsState.imports.first)
        XCTAssertEqual(entry.address, 0x100000470)
        XCTAssertEqual(store.selectedInstruction?.address, 0x100000460)
        XCTAssertEqual(store.backAddressRoutes, [])

        let opened = await store.openImport(entry)

        XCTAssertTrue(opened)
        XCTAssertEqual(store.selectedInstruction?.address, 0x100000470)
        XCTAssertEqual(store.backAddressRoutes, [0x100000460])

        await store.navigateBack()
        XCTAssertEqual(store.selectedInstruction?.address, 0x100000460)
        XCTAssertEqual(store.forwardAddressRoutes, [0x100000470])
        XCTAssertEqual(store.importsState.imports.count, 2, "Back keeps the rows")
        XCTAssertEqual(store.importsState.load, .loaded)
    }

    /// An import with no address cannot be opened: no jump, no request,
    /// no banner.
    @MainActor
    func testImportWithNoAddressIsNotOpened() async throws {
        let servers = ImportsServers()
        let (store, client) = try await openedStore(servers)
        store.importsDelay = {}
        store.importsFilterText = "objc"
        let listed = await importsWaitUntil {
            store.importsState.load == .loaded && store.importsState.filter == "objc"
        }
        XCTAssertTrue(listed)
        let entry = try XCTUnwrap(store.importsState.imports.first)
        XCTAssertEqual(entry.name, "_objc_msgSend")
        XCTAssertNil(entry.address)
        XCTAssertFalse(ImportsList.canOpen(entry))
        let requestsBefore = await client.requests

        let opened = await store.openImport(entry)

        XCTAssertFalse(opened)
        XCTAssertEqual(store.selectedInstruction?.address, 0x100000460)
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertNil(store.bannerMessage)
        let requestsAfter = await client.requests
        XCTAssertEqual(requestsAfter, requestsBefore)
    }

    // MARK: - Fixtures

    /// A store with the project at `path` open, and the stand-in client
    /// of that project. Its first server is not started, as at the launch
    /// of the app.
    @MainActor
    private func openedStore(
        _ servers: ImportsServers,
        project path: String = importsProjectPath
    ) async throws -> (WorkbenchStore, ImportsClient) {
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
        configuration.protocolClasses = [ImportsURLProtocol.self]
        return URLSession(configuration: configuration)
    }
}

// MARK: - Sample answers

private let importsProjectPath = "/damsel-tests/projects/sample.damsel"

/// A page with a Mach-O import, one above 2^53 and an ELF import that
/// says nothing but its name.
private let importsPageJSON = #"""
{
  "imports": [
    {"name": "_puts", "library": "/usr/lib/libSystem.B.dylib",
     "address": "0x100008018", "lazy": true, "weak": false},
    {"name": "_big", "library": "/usr/lib/libSystem.B.dylib",
     "address": "0xfffffff007004000", "lazy": false, "weak": true},
    {"name": "free", "library": null, "address": null, "lazy": null, "weak": null}
  ],
  "total": 9,
  "offset": 0,
  "limit": 100
}
"""#

/// The imports of the stand-in image, by name. The addresses are in its
/// section, so a jump to one decodes. The fourth has no address.
private let sampleImports: [ImportEntry] = [
    ImportEntry(
        name: "_exit",
        library: "/usr/lib/libSystem.B.dylib",
        address: 0x100000470,
        isLazy: true,
        isWeak: false
    ),
    ImportEntry(
        name: "_free",
        library: "/usr/lib/libSystem.B.dylib",
        address: 0x100000478,
        isLazy: true,
        isWeak: false
    ),
    ImportEntry(
        name: "_malloc",
        library: "/usr/lib/libSystem.B.dylib",
        address: 0x100000480,
        isLazy: true,
        isWeak: false
    ),
    ImportEntry(
        name: "_objc_msgSend",
        library: "/usr/lib/libobjc.A.dylib",
        address: nil,
        isLazy: nil,
        isWeak: true
    ),
    ImportEntry(
        name: "_puts",
        library: "/usr/lib/libSystem.B.dylib",
        address: 0x100000488,
        isLazy: true,
        isWeak: false
    ),
]

/// What the stand-in server answers: the imports whose name contains the
/// filter, two to a page whatever the limit, from the offset.
private func sampleImportsAnswer(query: String?, offset: Int) -> ImportsResponse {
    let needle = (query ?? "").lowercased()
    let matching = needle.isEmpty
        ? sampleImports
        : sampleImports.filter { $0.name.lowercased().contains(needle) }
    let page = Array(matching.dropFirst(offset).prefix(2))
    return ImportsResponse(imports: page, total: matching.count, offset: offset, limit: 2)
}

private func sampleImportsImage() -> ImageUploadResponse {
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
private func importsRefusal(_ status: Int, _ code: String, _ message: String) -> DamselClientError {
    .httpStatus(status, DamselAPIErrorResponse(code: code, message: message, details: nil))
}

// MARK: - Stand-ins

/// A wait that a test ends itself.
@MainActor
private final class ImportsDelayGate {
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
private func importsWaitUntil(_ condition: @MainActor () async -> Bool) async -> Bool {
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
private final class ImportsServers {
    private(set) var servers: [ImportsServer] = []
    private var clients: [String: ImportsClient] = [:]

    func makeServer() -> ImportsServer {
        let url = URL(string: "http://127.0.0.1:\(41_000 + servers.count)/")!
        let server = ImportsServer(url: url)
        servers.append(server)
        return server
    }

    func makeClient(for url: URL) -> ImportsClient {
        var bound: String?
        if let server = servers.first(where: { $0.url == url }), let last = server.startedProjects.last {
            bound = last
        }
        let client = ImportsClient(projectId: bound)
        clients[bound ?? ""] = client
        return client
    }

    /// The client of the server that was started with the folder `path`.
    func client(ofProject path: String) -> ImportsClient? {
        clients[path]
    }
}

/// A server that starts at once and keeps the project of each start.
private final class ImportsServer: DamselServerStarting, @unchecked Sendable {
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

/// What the imports route was asked for.
private struct ImportsRequest: Equatable {
    let imageId: String
    let query: String?
    let offset: Int
    let limit: Int
}

/// Answers as the server of one project does, see `sampleImportsAnswer`.
/// The next request can be made to wait until it is released. A refusal
/// that was set is thrown in place of the answer. Every request is kept.
private actor ImportsClient: WorkbenchAPIClient {
    private let projectId: String?
    private var holdsNext = false
    private var waiters: [CheckedContinuation<Void, Never>] = []
    private var refusal: DamselClientError?
    private(set) var requests: [ImportsRequest] = []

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
        sampleImportsImage()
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

    func imageImports(
        imageId: String,
        query: String?,
        offset: Int,
        limit: Int
    ) async throws -> ImportsResponse {
        requests.append(ImportsRequest(imageId: imageId, query: query, offset: offset, limit: limit))
        await waitIfHeld()
        if let refusal {
            throw refusal
        }
        return sampleImportsAnswer(query: query, offset: offset)
    }

    // MARK: Project routes

    func serverSession() async throws -> SessionResponse {
        guard let projectId else {
            return SessionResponse(project: nil)
        }
        return SessionResponse(
            project: ProjectSession(id: projectId, name: "sample", sources: [], image: sampleImportsImage())
        )
    }

    func projectFunctions(projectId: String, query: ProjectFunctionsQuery) async throws -> [ProjectFunction] {
        []
    }
}

/// A client with the routes every client has and nothing more.
private final class MinimalImportsClient: WorkbenchAPIClient {
    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        sampleImportsImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        throw DamselClientError.invalidResponse
    }
}

/// One request as the stand-in URL protocol saw it.
private struct CapturedImportsRequest {
    let method: String
    let url: String
    let token: String?
}

private final class ImportsURLProtocol: URLProtocol {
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

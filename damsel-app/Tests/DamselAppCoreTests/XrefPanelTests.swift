import Foundation
import XCTest
@testable import DamselAppCore

/// The References panel of an open project (MAC-F10): the answer of the
/// xrefs route, the request of the client, the rules of the panel, the
/// store flow against a stand-in server, and the commands.
final class XrefPanelTests: XCTestCase {
    private static let header: UInt64 = 0x100000000
    private static let helper: UInt64 = 0x100000460
    private static let unnamed: UInt64 = 0x1000004a0
    private static let main: UInt64 = 0x1000004b8
    /// An address that nothing refers to.
    private static let lonely: UInt64 = 0x100000464

    private static let needsProject =
        "Open an analysed project first. References are read from a project."
    private static let refusedTarget = "invalid_args: missing or invalid `to` address"

    override func tearDown() {
        XrefURLProtocol.handler = nil
        super.tearDown()
    }

    // MARK: - Answer of the server

    func testXrefsAnswer() throws {
        let answer = try JSONDecoder().decode(ProjectXrefsResponse.self, from: Data(xrefListJSON.utf8))

        XCTAssertEqual(answer.count, 3)
        XCTAssertEqual(answer.xrefs, sampleXrefsToHelper())

        let empty = try JSONDecoder().decode(
            ProjectXrefsResponse.self,
            from: Data(#"{"count":0,"xrefs":[]}"#.utf8)
        )
        XCTAssertEqual(empty.xrefs, [])
        XCTAssertEqual(empty.count, 0)

        // An address above 2^53 arrives as an exact hex string.
        let high = try JSONDecoder().decode(
            ProjectXrefsResponse.self,
            from: Data(
                (#"{"xrefs":[{"from":"0xfffffff007004000","kind":"data","#
                    + #""to":"data:0xfffffff007008000"}],"count":1}"#).utf8
            )
        )
        XCTAssertEqual(
            high.xrefs,
            [ProjectXref(from: 0xffff_fff0_0700_4000, kind: "data", to: "data:0xfffffff007008000")]
        )
    }

    // MARK: - Request of the client

    func testXrefsPathKeepsTheProjectIdInOneSegmentAndSendsHex() throws {
        XCTAssertEqual(
            try DamselAPIClient.projectXrefsPath(projectId: xrefProjectPath, to: Self.helper),
            "api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel/xrefs?to=0x100000460"
        )
        // Hex digits that are all 0 to 9 keep the `0x`.
        XCTAssertEqual(
            try DamselAPIClient.projectXrefsPath(projectId: "/work/my project/a+b.damsel", to: 0x1000),
            "api/projects/%2Fwork%2Fmy%20project%2Fa%2Bb.damsel/xrefs?to=0x1000"
        )
        XCTAssertEqual(
            try DamselAPIClient.projectXrefsPath(projectId: xrefProjectPath, to: 0xffff_fff0_0700_4000),
            "api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel/xrefs?to=0xfffffff007004000"
        )
        XCTAssertThrowsError(try DamselAPIClient.projectXrefsPath(projectId: "", to: Self.helper)) { error in
            XCTAssertEqual(error as? DamselClientError, .invalidURL("project id"))
        }
    }

    func testClientAsksTheXrefsRoute() async throws {
        var captured: [CapturedXrefRequest] = []
        XrefURLProtocol.handler = { request in
            let url = try XCTUnwrap(request.url)
            captured.append(
                CapturedXrefRequest(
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
            return (try XCTUnwrap(response), Data(xrefListJSON.utf8))
        }
        let printedLine = "UI available at http://127.0.0.1:31337/#token=0a1b2c3d\n"
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(DamselServerProcess.parseReadyURL(from: printedLine)),
            session: Self.stubbedSession()
        )

        let listed = try await client.projectXrefs(projectId: xrefProjectPath, to: Self.helper)

        // The client keeps the order of the server.
        XCTAssertEqual(listed, sampleXrefsToHelper())
        XCTAssertEqual(captured.map(\.method), ["GET"])
        XCTAssertEqual(
            captured.map(\.url),
            [
                "http://127.0.0.1:31337/api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel"
                    + "/xrefs?to=0x100000460",
            ]
        )
        XCTAssertEqual(captured.map(\.token), ["0a1b2c3d"])
    }

    func testClientReportsARefusedRequest() async throws {
        var status = 400
        var answerJSON = xrefRefusedTargetJSON
        XrefURLProtocol.handler = { request in
            let response = HTTPURLResponse(
                url: try XCTUnwrap(request.url),
                statusCode: status,
                httpVersion: nil,
                headerFields: ["Content-Type": "application/json"]
            )
            return (try XCTUnwrap(response), Data(answerJSON.utf8))
        }
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(URL(string: "http://127.0.0.1:31337/")),
            session: Self.stubbedSession()
        )

        do {
            _ = try await client.projectXrefs(projectId: xrefProjectPath, to: Self.helper)
            XCTFail("A refused request must throw.")
        } catch let error as DamselClientError {
            guard case let .httpStatus(code, answer) = error else {
                return XCTFail("unexpected error \(error)")
            }
            XCTAssertEqual(code, 400)
            XCTAssertEqual(answer?.code, "invalid_args")
            XCTAssertEqual(error.localizedDescription, Self.refusedTarget)
        }

        // The id names no analysed project.
        status = 404
        answerJSON = xrefUnknownProjectJSON
        do {
            _ = try await client.projectXrefs(projectId: otherXrefProjectPath, to: Self.helper)
            XCTFail("A refused request must throw.")
        } catch let error as DamselClientError {
            guard case let .httpStatus(code, answer) = error else {
                return XCTFail("unexpected error \(error)")
            }
            XCTAssertEqual(code, 404)
            XCTAssertEqual(answer?.code, "project_not_found")
            XCTAssertEqual(answer?.message, "no analysed project with this id")
        }
    }

    // MARK: - Rules of the panel

    func testRowsAreInTheOrderOfTheReferringAddress() {
        let first = ProjectXref(from: 0x100000468, kind: "data", to: "data:0x100000460")
        let second = ProjectXref(from: 0x100000468, kind: "branch", to: "function:0x100000460")
        let low = ProjectXref(from: 0x100000010, kind: "call", to: "function:0x100000460")
        let high = ProjectXref(from: 0xffff_fff0_0700_4000, kind: "call", to: "function:0x100000460")

        // The same address keeps the order of the server.
        XCTAssertEqual(
            ProjectReferenceList.ordered([high, first, low, second]),
            [low, first, second, high]
        )
        XCTAssertEqual(ProjectReferenceList.ordered([]), [])
    }

    func testFunctionOfAnAddressComesFromTheListedFunctions() {
        let functions = sampleXrefFunctions()
        func holder(_ address: UInt64, hasMore: Bool = false) -> ProjectFunction? {
            ProjectReferenceList.holder(of: address, in: functions, hasMore: hasMore)
        }

        XCTAssertEqual(holder(0x100000468), ProjectFunction(address: Self.helper, name: "_helper"))
        XCTAssertEqual(holder(Self.unnamed), ProjectFunction(address: Self.unnamed, name: nil))
        XCTAssertEqual(holder(0x1000004a4), ProjectFunction(address: Self.unnamed, name: nil))
        XCTAssertEqual(holder(Self.main), ProjectFunction(address: Self.main, name: "_main"))
        XCTAssertEqual(holder(UInt64.max), ProjectFunction(address: Self.main, name: "_main"))
        // No function starts at or before the address.
        XCTAssertNil(holder(0x10))
        XCTAssertNil(ProjectReferenceList.holder(of: Self.helper, in: [], hasMore: false))

        // The server has more functions after the last row. One of them
        // can hold an address after that row.
        XCTAssertNil(holder(0x1000004c0, hasMore: true))
        XCTAssertNil(holder(Self.main, hasMore: true))
        XCTAssertEqual(holder(0x1000004a4, hasMore: true), ProjectFunction(address: Self.unnamed, name: nil))
    }

    func testStepsStopAtTheEndsOfTheList() {
        XCTAssertEqual(ProjectReferenceList.step(from: nil, .next, count: 3), 0)
        XCTAssertEqual(ProjectReferenceList.step(from: nil, .previous, count: 3), 2)
        XCTAssertEqual(ProjectReferenceList.step(from: 0, .next, count: 3), 1)
        XCTAssertEqual(ProjectReferenceList.step(from: 1, .next, count: 3), 2)
        XCTAssertNil(ProjectReferenceList.step(from: 2, .next, count: 3))
        XCTAssertEqual(ProjectReferenceList.step(from: 2, .previous, count: 3), 1)
        XCTAssertNil(ProjectReferenceList.step(from: 0, .previous, count: 3))
        XCTAssertNil(ProjectReferenceList.step(from: nil, .next, count: 0))
        XCTAssertNil(ProjectReferenceList.step(from: nil, .previous, count: 0))
        XCTAssertNil(ProjectReferenceList.step(from: 0, .next, count: 1))
        XCTAssertNil(ProjectReferenceList.step(from: 0, .previous, count: 1))
    }

    func testPanelSaysWhatItHasNoRowsFor() {
        XCTAssertEqual(
            ProjectReferenceList.statusText(for: ProjectReferences(target: Self.helper, load: .loading)),
            "Loading references..."
        )
        XCTAssertEqual(
            ProjectReferenceList.statusText(for: ProjectReferences(target: Self.lonely, load: .loaded)),
            "Nothing refers to 0x100000464."
        )
        XCTAssertEqual(
            ProjectReferenceList.statusText(
                for: ProjectReferences(target: Self.helper, load: .failed(Self.refusedTarget))
            ),
            Self.refusedTarget
        )
        XCTAssertNil(
            ProjectReferenceList.statusText(
                for: ProjectReferences(target: Self.helper, load: .loaded, xrefs: sampleXrefsToHelper())
            )
        )
        XCTAssertEqual(ProjectReferenceList.kindText("call"), "call")
        XCTAssertEqual(ProjectReferenceList.kindText(""), "reference")
    }

    func testPanelShowsAPartOfAVeryLongList() {
        XCTAssertEqual(ProjectReferenceList.rowLimit, 500)
        func shown(_ count: Int, at position: Int? = nil) -> Range<Int> {
            ProjectReferenceList.shownRows(count: count, position: position)
        }

        // A list up to the limit shows every row.
        XCTAssertEqual(shown(0), 0..<0)
        XCTAssertEqual(shown(3), 0..<3)
        XCTAssertEqual(shown(500, at: 499), 0..<500)
        // A longer list starts with its first rows.
        XCTAssertEqual(shown(501), 0..<500)
        XCTAssertEqual(shown(2000), 0..<500)
        XCTAssertEqual(shown(2000, at: 0), 0..<500)
        XCTAssertEqual(shown(2000, at: 250), 0..<500)
        // Then it shows the rows around the one that was gone to last.
        XCTAssertEqual(shown(2000, at: 251), 1..<501)
        XCTAssertEqual(shown(2000, at: 1000), 750..<1250)
        XCTAssertEqual(shown(2000, at: 1999), 1500..<2000)
        XCTAssertEqual(ProjectReferenceList.shownRows(count: 10, position: 5, limit: 4), 3..<7)

        // The panel says how many references it leaves out.
        XCTAssertNil(ProjectReferenceList.hiddenBeforeText(0))
        XCTAssertNil(ProjectReferenceList.hiddenAfterText(0))
        XCTAssertEqual(ProjectReferenceList.hiddenBeforeText(750), "750 more before these")
        XCTAssertEqual(ProjectReferenceList.hiddenAfterText(750), "and 750 more")
    }

    func testPanelIsLowerWithAStatusLineOnly() {
        let withRows = ProjectReferences(target: Self.helper, load: .loaded, xrefs: sampleXrefsToHelper())
        XCTAssertEqual(ProjectReferenceList.panelHeight(for: withRows), 240)
        for load in [ProjectReferencesLoad.loading, .loaded, .failed(Self.refusedTarget)] {
            XCTAssertEqual(
                ProjectReferenceList.panelHeight(for: ProjectReferences(target: Self.helper, load: load)),
                84
            )
        }
    }

    func testListingKeyIsX() {
        XCTAssertEqual(ProjectReferenceList.listingKey, "x")
        XCTAssertTrue(ProjectReferenceList.isListingKey("x"))
        // Caps Lock sends the capital letter.
        XCTAssertTrue(ProjectReferenceList.isListingKey("X"))
        XCTAssertFalse(ProjectReferenceList.isListingKey("y"))
        XCTAssertFalse(ProjectReferenceList.isListingKey("xx"))
        XCTAssertFalse(ProjectReferenceList.isListingKey(""))
        XCTAssertFalse(ProjectReferenceList.isListingKey(nil))
    }

    // MARK: - Listing the references

    @MainActor
    func testReferencesToTheSelectionAreListed() async throws {
        let servers = XrefServers()
        let (store, client) = try await openedStore(servers)
        XCTAssertNil(store.references)
        XCTAssertEqual(store.referenceRows, [])
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)

        let shown = await store.showReferencesToSelection()

        XCTAssertTrue(shown)
        // The rows are in the order of the address that refers.
        XCTAssertEqual(
            store.references,
            ProjectReferences(
                target: Self.helper,
                load: .loaded,
                xrefs: [
                    ProjectXref(from: 0x100000468, kind: "branch", to: "function:0x100000460"),
                    ProjectXref(from: 0x1000004a4, kind: "branch", to: "function:0x100000460"),
                    ProjectXref(from: 0x1000004c0, kind: "call", to: "function:0x100000460"),
                ]
            )
        )
        XCTAssertEqual(
            store.referenceRows,
            [
                ProjectReferenceRow(
                    index: 0,
                    kind: "branch",
                    address: 0x100000468,
                    function: ProjectFunction(address: Self.helper, name: "_helper")
                ),
                ProjectReferenceRow(
                    index: 1,
                    kind: "branch",
                    address: 0x1000004a4,
                    function: ProjectFunction(address: Self.unnamed, name: nil)
                ),
                ProjectReferenceRow(
                    index: 2,
                    kind: "call",
                    address: 0x1000004c0,
                    function: ProjectFunction(address: Self.main, name: "_main")
                ),
            ]
        )
        XCTAssertNil(store.bannerMessage)
        let xrefRequests = await client.xrefRequests
        XCTAssertEqual(xrefRequests, [Self.helper])
        // The functions of the rows come from the Functions list.
        let functionRequests = await client.functionRequests
        XCTAssertEqual(functionRequests, [ProjectFunctionsQuery(limit: 200)], "no row is asked for")
    }

    @MainActor
    func testFunctionOfARowIsLeftOutWhenTheListDoesNotTell() async throws {
        let servers = XrefServers()
        let (store, client) = try await openedStore(servers)
        _ = await store.showReferences(to: Self.helper)
        XCTAssertEqual(
            store.referenceRows.map { $0.function?.address },
            [Self.helper, Self.unnamed, Self.main]
        )

        // A name filter leaves functions out between the rows of the
        // list, so the list does not tell which function holds a row.
        store.functionFilterText = "_main"
        await store.loadProjectFunctions()
        XCTAssertEqual(store.projectFunctions.map(\.address), [Self.main])
        XCTAssertEqual(store.referenceRows.map(\.address), [0x100000468, 0x1000004a4, 0x1000004c0])
        XCTAssertEqual(store.referenceRows.map(\.function), [nil, nil, nil])

        // An address filter lists the functions from one address on.
        store.functionFilterText = "0x1000004a0"
        await store.loadProjectFunctions()
        XCTAssertEqual(store.projectFunctions.map(\.address), [Self.unnamed, Self.main])
        XCTAssertEqual(store.referenceRows.map { $0.function?.address }, [nil, Self.unnamed, Self.main])

        // Without a filter the list tells again.
        store.functionFilterText = ""
        await store.loadProjectFunctions()
        XCTAssertEqual(
            store.referenceRows.map { $0.function?.address },
            [Self.helper, Self.unnamed, Self.main]
        )
        let xrefRequests = await client.xrefRequests
        XCTAssertEqual(xrefRequests, [Self.helper], "the list of references is asked for once")
    }

    @MainActor
    func testEmptyAnswerSaysNothingRefersToTheAddress() async throws {
        let servers = XrefServers()
        let (store, _) = try await openedStore(servers)

        let shown = await store.showReferences(to: Self.lonely)

        XCTAssertTrue(shown)
        let references = try XCTUnwrap(store.references)
        XCTAssertEqual(references, ProjectReferences(target: Self.lonely, load: .loaded))
        XCTAssertEqual(ProjectReferenceList.statusText(for: references), "Nothing refers to 0x100000464.")
        XCTAssertEqual(store.referenceRows, [])
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(
            store.commandAvailability(for: .nextReference),
            .disabled("Nothing refers to the address.")
        )
        XCTAssertEqual(
            store.commandAvailability(for: .previousReference),
            .disabled("Nothing refers to the address.")
        )
        let stepped = await store.selectReference(.next)
        XCTAssertFalse(stepped)
    }

    @MainActor
    func testRefusalShowsTheMessageOfTheServer() async throws {
        let servers = XrefServers()
        let (store, client) = try await openedStore(servers)
        await client.refuse(xrefRefusal(400, "invalid_args", "missing or invalid `to` address"))

        let shown = await store.showReferences(to: Self.helper)

        XCTAssertFalse(shown)
        let references = try XCTUnwrap(store.references)
        XCTAssertEqual(references, ProjectReferences(target: Self.helper, load: .failed(Self.refusedTarget)))
        XCTAssertEqual(ProjectReferenceList.statusText(for: references), Self.refusedTarget)
        XCTAssertEqual(store.referenceRows, [])
        XCTAssertEqual(
            store.commandAvailability(for: .nextReference),
            .disabled("The references could not be loaded.")
        )

        // The next request takes the place of the refused one.
        await client.refuse(nil)
        let shownAgain = await store.showReferences(to: Self.helper)
        XCTAssertTrue(shownAgain)
        XCTAssertEqual(store.references?.load, .loaded)
        XCTAssertEqual(store.referenceRows.count, 3)
    }

    // MARK: - Going to a reference

    @MainActor
    func testRowJumpsToItsAddressAndBackReturns() async throws {
        let servers = XrefServers()
        let (store, _) = try await openedStore(servers)
        _ = await store.showReferencesToSelection()
        XCTAssertEqual(store.backAddressRoutes, [])

        // The address is outside the listing, so it is decoded.
        let opened = await store.openReference(at: 2)

        XCTAssertTrue(opened)
        XCTAssertEqual(store.selectedInstruction?.address, 0x1000004c0)
        XCTAssertEqual(store.backAddressRoutes, [Self.helper])
        // The panel keeps its list and marks the row.
        XCTAssertEqual(store.references?.target, Self.helper)
        XCTAssertEqual(store.references?.position, 2)
        XCTAssertEqual(store.referenceRows.count, 3)

        await store.navigateBack()
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertEqual(store.forwardAddressRoutes, [0x1000004c0])
        XCTAssertEqual(store.references?.position, 2, "Back keeps the panel")

        // There is no such row.
        let missing = await store.openReference(at: 3)
        let negative = await store.openReference(at: -1)
        XCTAssertFalse(missing)
        XCTAssertFalse(negative)
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
    }

    @MainActor
    func testRowOfTheListingIsSelectedInPlace() async throws {
        let servers = XrefServers()
        let (store, _) = try await openedStore(servers)
        _ = await store.showReferencesToSelection()
        let listed = store.visibleInstructions.map(\.address)
        XCTAssertEqual(listed, [Self.helper, 0x100000464, 0x100000468])

        let opened = await store.openReference(at: 0)

        XCTAssertTrue(opened)
        XCTAssertEqual(store.selectedInstruction?.address, 0x100000468)
        XCTAssertEqual(store.visibleInstructions.map(\.address), listed, "the listing stays")
        XCTAssertEqual(store.backAddressRoutes, [Self.helper])
        XCTAssertEqual(store.references?.position, 0)
    }

    @MainActor
    func testNextAndPreviousWalkTheListAndStopAtItsEnds() async throws {
        let servers = XrefServers()
        let (store, client) = try await openedStore(servers)
        XCTAssertEqual(
            store.commandAvailability(for: .nextReference),
            .disabled("List the references to an address first.")
        )
        XCTAssertEqual(
            store.commandAvailability(for: .previousReference),
            .disabled("List the references to an address first.")
        )
        let steppedWithoutAList = await store.selectReference(.next)
        XCTAssertFalse(steppedWithoutAList)

        _ = await store.showReferencesToSelection()
        XCTAssertNil(store.references?.position)
        XCTAssertEqual(store.commandAvailability(for: .nextReference), .enabled)
        XCTAssertEqual(store.commandAvailability(for: .previousReference), .enabled)

        // Next starts at the first reference.
        var visited: [UInt64?] = []
        for _ in 0..<3 {
            let stepped = await store.selectReference(.next)
            XCTAssertTrue(stepped)
            visited.append(store.selectedInstruction?.address)
        }
        XCTAssertEqual(visited, [0x100000468, 0x1000004a4, 0x1000004c0])
        XCTAssertEqual(store.references?.position, 2)

        // The list ends here.
        XCTAssertEqual(
            store.commandAvailability(for: .nextReference),
            .disabled("This is the last reference.")
        )
        XCTAssertEqual(store.commandAvailability(for: .previousReference), .enabled)
        let pastTheEnd = await store.selectReference(.next)
        XCTAssertFalse(pastTheEnd)
        XCTAssertEqual(store.selectedInstruction?.address, 0x1000004c0)
        XCTAssertEqual(store.references?.position, 2)

        visited = []
        for _ in 0..<2 {
            let stepped = await store.selectReference(.previous)
            XCTAssertTrue(stepped)
            visited.append(store.selectedInstruction?.address)
        }
        XCTAssertEqual(visited, [0x1000004a4, 0x100000468])
        XCTAssertEqual(store.references?.position, 0)
        XCTAssertEqual(
            store.commandAvailability(for: .previousReference),
            .disabled("This is the first reference.")
        )
        XCTAssertEqual(store.commandAvailability(for: .nextReference), .enabled)
        let beforeTheStart = await store.selectReference(.previous)
        XCTAssertFalse(beforeTheStart)
        XCTAssertEqual(store.selectedInstruction?.address, 0x100000468)

        // Each step is a jump, so Back returns to the place before it.
        XCTAssertEqual(store.backAddressRoutes.first, 0x1000004a4)
        // The steps ask the server for no list.
        let xrefRequests = await client.xrefRequests
        XCTAssertEqual(xrefRequests, [Self.helper])
    }

    @MainActor
    func testStepsPassAReferenceThatCannotBeShown() async throws {
        let servers = XrefServers()
        let (store, client) = try await openedStore(servers)
        _ = await store.showReferencesToSelection()
        await client.refuseDecode(at: 0x1000004a4)

        let first = await store.selectReference(.next)
        XCTAssertTrue(first)
        XCTAssertEqual(store.references?.position, 0)

        // The decode of the second reference fails. The step still
        // counts, so the next one goes on.
        let second = await store.selectReference(.next)
        XCTAssertFalse(second)
        XCTAssertEqual(store.bannerMessage, "decode_failed: no code at the address")
        XCTAssertEqual(store.selectedInstruction?.address, 0x100000468, "the listing stays")
        XCTAssertEqual(store.references?.position, 1)
        XCTAssertEqual(store.commandAvailability(for: .nextReference), .enabled)

        let third = await store.selectReference(.next)
        XCTAssertTrue(third)
        XCTAssertEqual(store.selectedInstruction?.address, 0x1000004c0)
        XCTAssertEqual(store.references?.position, 2)

        // The same on the way back.
        let back = await store.selectReference(.previous)
        XCTAssertFalse(back)
        XCTAssertEqual(store.references?.position, 1)
        let start = await store.selectReference(.previous)
        XCTAssertTrue(start)
        XCTAssertEqual(store.selectedInstruction?.address, 0x100000468)
        XCTAssertEqual(store.references?.position, 0)
    }

    @MainActor
    func testOlderJumpThatEndsLastKeepsTheNewerRow() async throws {
        let servers = XrefServers()
        let (store, client) = try await openedStore(servers)
        _ = await store.showReferencesToSelection()

        // The decode of the third reference waits. The second reference
        // is opened while it waits, and its decode ends first.
        await client.holdDecode(at: 0x1000004c0)
        let older = Task { await store.openReference(at: 2) }
        let waits = await xrefWaitUntil { await client.isDecodeWaiting }
        XCTAssertTrue(waits, "the decode must wait")

        let newer = await store.openReference(at: 1)
        XCTAssertTrue(newer)
        XCTAssertEqual(store.selectedInstruction?.address, 0x1000004a4)
        XCTAssertEqual(store.references?.position, 1)

        await client.releaseDecode()
        _ = await older.value

        // The listing shows the newer reference, and so does the panel.
        XCTAssertEqual(store.selectedInstruction?.address, 0x1000004a4)
        XCTAssertEqual(store.references?.position, 1, "the older jump must not move the row")

        // Next steps from the row the listing shows.
        let stepped = await store.selectReference(.next)
        XCTAssertTrue(stepped)
        XCTAssertEqual(store.selectedInstruction?.address, 0x1000004c0)
        XCTAssertEqual(store.references?.position, 2)
    }

    @MainActor
    func testNextPageWaitsForTheListOfANewNameFilter() async throws {
        let address: (Int) -> UInt64 = { 0x100000000 + UInt64($0) * 0x10 }
        let functions = (0..<450).map { ProjectFunction(address: address($0), name: "_fn\($0)") }
        let servers = XrefServers(functions: functions)
        let (store, client) = try await openedStore(servers)
        XCTAssertEqual(store.projectFunctions.count, 200)
        XCTAssertTrue(store.projectFunctionsHaveMore)

        // The field has a name the list was not asked for yet. A page
        // for that name would leave functions out between the rows.
        store.functionFilterText = "_fn1"
        await store.loadMoreProjectFunctions()
        XCTAssertEqual(store.projectFunctions.count, 200)
        var requests = await client.functionRequests
        XCTAssertEqual(requests, [ProjectFunctionsQuery(limit: 200)])

        // With the text of the list the next page is added.
        store.functionFilterText = ""
        await store.loadMoreProjectFunctions()
        XCTAssertEqual(store.projectFunctions.map(\.address), (0..<400).map(address))
        requests = await client.functionRequests
        XCTAssertEqual(requests.last, ProjectFunctionsQuery(from: address(199) + 1, limit: 201))
    }

    @MainActor
    func testPreviousStartsAtTheLastReference() async throws {
        let servers = XrefServers()
        let (store, _) = try await openedStore(servers)
        _ = await store.showReferencesToSelection()

        let stepped = await store.selectReference(.previous)

        XCTAssertTrue(stepped)
        XCTAssertEqual(store.selectedInstruction?.address, 0x1000004c0)
        XCTAssertEqual(store.references?.position, 2)
    }

    // MARK: - Late answers

    @MainActor
    func testAnswerAfterANewerRequestIsDropped() async throws {
        let servers = XrefServers()
        let (store, client) = try await openedStore(servers)

        await client.hold(to: Self.helper)
        let late = Task { await store.showReferences(to: Self.helper) }
        let waits = await xrefWaitUntil { await client.isWaiting }
        XCTAssertTrue(waits, "the request must wait for its answer")
        XCTAssertEqual(store.references, ProjectReferences(target: Self.helper, load: .loading))
        XCTAssertEqual(
            store.commandAvailability(for: .nextReference),
            .disabled("Wait for the references to load.")
        )

        // Another address is asked for while the first request waits.
        let shown = await store.showReferences(to: Self.lonely)
        XCTAssertTrue(shown)

        await client.release()
        let lateShown = await late.value
        XCTAssertFalse(lateShown)
        XCTAssertEqual(store.references, ProjectReferences(target: Self.lonely, load: .loaded))
        XCTAssertEqual(store.referenceRows, [])
    }

    @MainActor
    func testAnswerAfterThePanelWasClosedIsDropped() async throws {
        let servers = XrefServers()
        let (store, client) = try await openedStore(servers)

        await client.hold(to: Self.helper)
        let late = Task { await store.showReferences(to: Self.helper) }
        let waits = await xrefWaitUntil { await client.isWaiting }
        XCTAssertTrue(waits, "the request must wait for its answer")

        store.closeReferences()
        XCTAssertNil(store.references)

        await client.release()
        let lateShown = await late.value
        XCTAssertFalse(lateShown)
        XCTAssertNil(store.references)
    }

    @MainActor
    func testAnswerAfterAProjectSwitchIsDropped() async throws {
        let servers = XrefServers()
        let (store, first) = try await openedStore(servers)
        _ = await store.showReferences(to: Self.lonely)
        XCTAssertNotNil(store.references)

        await first.hold(to: Self.helper)
        let late = Task { await store.showReferences(to: Self.helper) }
        let waits = await xrefWaitUntil { await first.isWaiting }
        XCTAssertTrue(waits, "the request must wait for its answer")

        // Another project is opened while the request waits.
        await store.openProject(URL(fileURLWithPath: otherXrefProjectPath))
        let second = try XCTUnwrap(servers.client(ofProject: otherXrefProjectPath))
        XCTAssertEqual(store.project?.id, otherXrefProjectPath)
        XCTAssertNil(store.references, "the panel belongs to the project it was asked in")

        await first.release()
        let lateShown = await late.value
        XCTAssertFalse(lateShown)
        XCTAssertNil(store.references)
        XCTAssertNil(store.bannerMessage)
        let secondRequests = await second.xrefRequests
        XCTAssertEqual(secondRequests, [])

        // The open project takes the next request.
        let shown = await store.showReferences(to: Self.helper)
        XCTAssertTrue(shown)
        XCTAssertEqual(store.referenceRows.count, 3)
        let nextRequests = await second.xrefRequests
        XCTAssertEqual(nextRequests, [Self.helper])
    }

    @MainActor
    func testAnswerAfterABinarySwitchIsDropped() async throws {
        let servers = XrefServers()
        let (store, client) = try await openedStore(servers)

        await client.hold(to: Self.helper)
        let late = Task { await store.showReferences(to: Self.helper) }
        let waits = await xrefWaitUntil { await client.isWaiting }
        XCTAssertTrue(waits, "the request must wait for its answer")

        // A binary is opened while the request waits. It has no project.
        await store.loadFile(URL(fileURLWithPath: "/damsel-tests/bin/hello"))
        XCTAssertNil(store.project)
        XCTAssertNil(store.references)

        await client.release()
        let lateShown = await late.value
        XCTAssertFalse(lateShown)
        XCTAssertNil(store.references)
    }

    // MARK: - Commands

    func testCommandsAreInTheNavigateMenu() {
        let show = DamselCommandRegistry.descriptor(for: .showReferences)
        XCTAssertEqual(DamselCommandID.showReferences.rawValue, "navigation.references_to")
        XCTAssertEqual(show.title, "References to Selected Address")
        XCTAssertEqual(show.menuPath, ["Navigate"])
        // X lists the references in the listing itself. A menu item with
        // a plain X would take the key from the text fields.
        XCTAssertNil(show.shortcut)
        // Cmd-X is Cut, and no command takes the key.
        XCTAssertFalse(DamselCommandRegistry.all.contains { $0.shortcut?.keyEquivalent == "x" })

        let next = DamselCommandRegistry.descriptor(for: .nextReference)
        XCTAssertEqual(DamselCommandID.nextReference.rawValue, "navigation.next_reference")
        XCTAssertEqual(next.title, "Next Reference")
        XCTAssertEqual(next.menuPath, ["Navigate"])
        XCTAssertEqual(next.shortcut, DamselCommandShortcut("g", modifiers: [.command, .control]))
        XCTAssertEqual(next.shortcut?.displayText, "Ctrl-Cmd-G")

        let previous = DamselCommandRegistry.descriptor(for: .previousReference)
        XCTAssertEqual(DamselCommandID.previousReference.rawValue, "navigation.previous_reference")
        XCTAssertEqual(previous.title, "Previous Reference")
        XCTAssertEqual(previous.menuPath, ["Navigate"])
        XCTAssertEqual(previous.shortcut, DamselCommandShortcut("g", modifiers: [.command, .control, .shift]))
        XCTAssertEqual(previous.shortcut?.displayText, "Ctrl-Shift-Cmd-G")
    }

    @MainActor
    func testCommandsNeedAnOpenProjectAndASelection() async throws {
        let commands: [DamselCommandID] = [.showReferences, .nextReference, .previousReference]

        // Nothing is loaded.
        let empty = WorkbenchStore(client: nil)
        for command in commands {
            XCTAssertEqual(
                empty.commandAvailability(for: command),
                .disabled(Self.needsProject),
                command.rawValue
            )
        }
        let shownNothing = await empty.showReferencesToSelection()
        let askedNothing = await empty.showReferences(to: Self.helper)
        let steppedNowhere = await empty.selectReference(.next)
        XCTAssertFalse(shownNothing)
        XCTAssertFalse(askedNothing)
        XCTAssertFalse(steppedNowhere)
        XCTAssertNil(empty.references)
        XCTAssertNil(empty.bannerMessage)

        // A project is open and its first row is selected.
        let servers = XrefServers()
        let (store, client) = try await openedStore(servers)
        XCTAssertEqual(store.commandAvailability(for: .showReferences), .enabled)

        // No row is selected while the filter hides them all.
        store.instructionFilterText = "no such row"
        XCTAssertNil(store.selectedInstruction)
        XCTAssertEqual(
            store.commandAvailability(for: .showReferences),
            .disabled("Select an instruction first.")
        )
        let shownWithoutSelection = await store.showReferencesToSelection()
        XCTAssertFalse(shownWithoutSelection)
        XCTAssertNil(store.references)
        let requestsWithoutSelection = await client.xrefRequests
        XCTAssertEqual(requestsWithoutSelection, [])
        store.clearInstructionFilter()
        XCTAssertEqual(store.commandAvailability(for: .showReferences), .enabled)

        // A binary that is opened after the project has no project.
        _ = await store.showReferencesToSelection()
        XCTAssertEqual(store.commandAvailability(for: .nextReference), .enabled)
        await store.loadFile(URL(fileURLWithPath: "/damsel-tests/bin/hello"))
        XCTAssertNil(store.project)
        XCTAssertNil(store.references)
        XCTAssertEqual(store.referenceRows, [])
        for command in commands {
            XCTAssertEqual(
                store.commandAvailability(for: command),
                .disabled(Self.needsProject),
                command.rawValue
            )
        }
        let requestsBefore = await client.xrefRequests
        let shownWithoutProject = await store.showReferencesToSelection()
        let requestsAfter = await client.xrefRequests
        XCTAssertFalse(shownWithoutProject)
        XCTAssertEqual(requestsAfter, requestsBefore)
    }

    func testPaletteFindsTheCommands() {
        let alwaysEnabled: (DamselCommandID) -> DamselCommandAvailability = { _ in .enabled }
        func found(_ query: String) -> [DamselCommandID] {
            DamselCommandPalette.results(matching: query, availability: alwaysEnabled).map(\.id)
        }

        // The title that starts with the word comes first, then the
        // others in the order of their titles.
        XCTAssertEqual(found("reference"), [.showReferences, .nextReference, .previousReference])
        XCTAssertEqual(found("references"), [.showReferences])
        XCTAssertEqual(found("references to"), [.showReferences])
        XCTAssertEqual(found("next reference"), [.nextReference])
        XCTAssertEqual(found("previous reference"), [.previousReference])

        // Return on the words of a command runs it.
        for (query, command) in [
            ("references", DamselCommandID.showReferences),
            ("next reference", .nextReference),
            ("previous reference", .previousReference),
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

        // A command that cannot run is listed with its reason.
        let disabled = DamselCommandPalette.results(matching: "references") { _ in
            .disabled(Self.needsProject)
        }
        XCTAssertEqual(disabled.first?.availability, .disabled(Self.needsProject))
        XCTAssertNil(
            DamselCommandPalette.defaultExecutableResult(matching: "references") { _ in
                .disabled(Self.needsProject)
            }
        )
    }

    // MARK: - Fixtures

    /// A store with the project at `path` open, and the stand-in client
    /// of that project. Its first server is not started, as at the launch
    /// of the app.
    @MainActor
    private func openedStore(
        _ servers: XrefServers,
        project path: String = xrefProjectPath
    ) async throws -> (WorkbenchStore, XrefClient) {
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
        configuration.protocolClasses = [XrefURLProtocol.self]
        return URLSession(configuration: configuration)
    }
}

// MARK: - Sample answers

/// The ids of the sample projects: the full paths of their folders.
private let xrefProjectPath = "/damsel-tests/projects/sample.damsel"
private let otherXrefProjectPath = "/damsel-tests/projects/other.damsel"

/// `GET /api/projects/{id}/xrefs?to=0x100000460`: a call, and two
/// branches, in the order the server found them.
private let xrefListJSON = #"""
{
  "xrefs": [
    {"from": "0x1000004c0", "kind": "call", "to": "function:0x100000460"},
    {"from": "0x1000004a4", "kind": "branch", "to": "function:0x100000460"},
    {"from": "0x100000468", "kind": "branch", "to": "function:0x100000460"}
  ],
  "count": 3
}
"""#

/// The answer, with status 400, to a request without a usable address.
private let xrefRefusedTargetJSON =
    #"{"code":"invalid_args","message":"missing or invalid `to` address","details":null}"#

/// The answer, with status 404, to an id that names no analysed project.
private let xrefUnknownProjectJSON =
    #"{"code":"project_not_found","message":"no analysed project with this id","details":null}"#

/// The references to `_helper` of the sample project, in the order of
/// `xrefListJSON`.
private func sampleXrefsToHelper() -> [ProjectXref] {
    [
        ProjectXref(from: 0x1000004c0, kind: "call", to: "function:0x100000460"),
        ProjectXref(from: 0x1000004a4, kind: "branch", to: "function:0x100000460"),
        ProjectXref(from: 0x100000468, kind: "branch", to: "function:0x100000460"),
    ]
}

/// The functions of the sample project, with the names of its symbols.
private func sampleXrefFunctions() -> [ProjectFunction] {
    [
        ProjectFunction(address: 0x100000000, name: "__mh_execute_header"),
        ProjectFunction(address: 0x100000460, name: "_helper"),
        ProjectFunction(address: 0x1000004a0, name: nil),
        ProjectFunction(address: 0x1000004b8, name: "_main"),
    ]
}

private func sampleXrefImage() -> ImageUploadResponse {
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
private func xrefRefusal(_ status: Int, _ code: String, _ message: String) -> DamselClientError {
    .httpStatus(status, DamselAPIErrorResponse(code: code, message: message, details: nil))
}

// MARK: - Stand-ins

/// Waits until `condition` holds, for about two seconds at most.
private func xrefWaitUntil(_ condition: @MainActor () async -> Bool) async -> Bool {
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
private final class XrefServers {
    private let functions: [ProjectFunction]
    private(set) var servers: [XrefServer] = []
    private var clients: [String: XrefClient] = [:]

    init(functions: [ProjectFunction] = sampleXrefFunctions()) {
        self.functions = functions
    }

    func makeServer() -> XrefServer {
        let url = URL(string: "http://127.0.0.1:\(33_000 + servers.count)/")!
        let server = XrefServer(url: url)
        servers.append(server)
        return server
    }

    func makeClient(for url: URL) -> XrefClient {
        var bound: String?
        if let server = servers.first(where: { $0.url == url }), let last = server.startedProjects.last {
            bound = last
        }
        let client = XrefClient(projectId: bound, functions: functions)
        clients[bound ?? ""] = client
        return client
    }

    /// The client of the server that was started with the folder `path`.
    func client(ofProject path: String) -> XrefClient? {
        clients[path]
    }
}

/// A server that starts at once and keeps the project of each start.
private final class XrefServer: DamselServerStarting, @unchecked Sendable {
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
/// The xrefs route answers the references to `_helper` in the order the
/// real server found them, and an empty list for any other address. A
/// request for one address can be made to wait until it is released, for
/// about five seconds at most. A refusal that was set is thrown in place
/// of the answer. Every request is kept. The decode of one address can
/// be made to fail, or to wait until it is released.
private actor XrefClient: WorkbenchAPIClient {
    private let projectId: String?
    private let functions: [ProjectFunction]
    private var refusedDecode: UInt64?
    private var heldDecode: UInt64?
    private var decodeWaiting = 0
    private var heldTarget: UInt64?
    private var waiting = 0
    private var refusal: DamselClientError?
    private(set) var xrefRequests: [UInt64] = []
    private(set) var functionRequests: [ProjectFunctionsQuery] = []

    init(projectId: String?, functions: [ProjectFunction]) {
        self.projectId = projectId
        self.functions = functions
    }

    /// Makes the decode of the address `address` fail.
    func refuseDecode(at address: UInt64) {
        refusedDecode = address
    }

    /// Makes the decode of the address `address` wait until
    /// `releaseDecode` is called, for about five seconds at most.
    func holdDecode(at address: UInt64) {
        heldDecode = address
    }

    func releaseDecode() {
        heldDecode = nil
    }

    var isDecodeWaiting: Bool {
        decodeWaiting > 0
    }

    /// Makes the requests for the references to `target` wait.
    func hold(to target: UInt64) {
        heldTarget = target
    }

    func release() {
        heldTarget = nil
    }

    var isWaiting: Bool {
        waiting > 0
    }

    /// Refuses the xrefs requests with `error`, or answers them again
    /// for nil.
    func refuse(_ error: DamselClientError?) {
        refusal = error
    }

    private func checkProject(_ id: String) throws {
        guard id == projectId else {
            throw xrefRefusal(404, "project_not_found", "no analysed project with this id")
        }
    }

    // MARK: Image routes

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        sampleXrefImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        let rows: [UInt64]
        if payload.target.kind == .address,
           let address = AddressValue(text: payload.target.value)?.rawValue {
            if address == refusedDecode {
                throw xrefRefusal(400, "decode_failed", "no code at the address")
            }
            if address == heldDecode {
                decodeWaiting += 1
                defer { decodeWaiting -= 1 }
                var turns = 0
                while heldDecode == address, turns < 5000 {
                    try await Task.sleep(nanoseconds: 1_000_000)
                    turns += 1
                }
            }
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
            project: ProjectSession(id: projectId, name: "sample", sources: [], image: sampleXrefImage())
        )
    }

    func projectFunctions(projectId: String, query: ProjectFunctionsQuery) async throws -> [ProjectFunction] {
        functionRequests.append(query)
        try checkProject(projectId)
        var answer = functions
        if let from = query.from {
            // The window starts at the function that holds `from`.
            let first = functions.map(\.address).filter { $0 <= from }.max() ?? from
            answer = answer.filter { $0.address >= first }
        }
        if let name = query.name {
            answer = answer.filter { $0.name?.contains(name) == true }
        }
        return Array(answer.prefix(query.limit))
    }

    func projectXrefs(projectId: String, to address: UInt64) async throws -> [ProjectXref] {
        xrefRequests.append(address)
        if heldTarget == address {
            waiting += 1
            defer { waiting -= 1 }
            var turns = 0
            while heldTarget == address, turns < 5000 {
                try await Task.sleep(nanoseconds: 1_000_000)
                turns += 1
            }
        }
        try checkProject(projectId)
        if let refusal {
            throw refusal
        }
        return address == 0x100000460 ? sampleXrefsToHelper() : []
    }
}

/// One request as the stand-in URL protocol saw it.
private struct CapturedXrefRequest {
    let method: String
    let url: String
    let token: String?
}

private final class XrefURLProtocol: URLProtocol {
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

import Foundation
import XCTest
@testable import DamselAppCore

/// The Sections navigator of an image (issue 553): the answer of the
/// sections route, the request of the client, the rules of the list, and
/// the store flow against a stand-in server.
final class SectionsNavigatorTests: XCTestCase {
    private static let refusedMessage = "the image could not be read"

    override func tearDown() {
        SectionsURLProtocol.handler = nil
        super.tearDown()
    }

    // MARK: - Answers of the server

    func testAnswerWithNullsAndBothBackingsDecodes() throws {
        let answer = try JSONDecoder().decode(SectionsResponse.self, from: Data(sectionsAnswerJSON.utf8))

        XCTAssertEqual(
            answer,
            SectionsResponse(
                sections: [
                    SectionEntry(
                        name: "__text",
                        segment: "__TEXT",
                        address: 0x1000005b8,
                        size: 0x128,
                        fileSize: 0x128,
                        fileBacked: .file,
                        note: nil,
                        read: true,
                        write: false,
                        execute: true,
                        entropy: 5.2,
                        sampled: false
                    ),
                    // A size above 2^53 arrives as an exact hex string.
                    SectionEntry(
                        name: "__const",
                        segment: "__DATA_CONST",
                        address: 0x100008000,
                        size: 0x20000000000001,
                        fileSize: 0x20000000000001,
                        fileBacked: .file,
                        note: "read-only once dyld has bound it",
                        read: true,
                        write: false,
                        execute: false,
                        entropy: 7.5,
                        sampled: true
                    ),
                    // An ELF section has no segment, and the image may not
                    // say its permissions.
                    SectionEntry(
                        name: ".bss",
                        segment: nil,
                        address: 0xffff_ffff_ffff_0000,
                        size: 0xffff,
                        fileSize: 0,
                        fileBacked: .zeroFill,
                        note: nil,
                        read: nil,
                        write: nil,
                        execute: nil,
                        entropy: nil,
                        sampled: false
                    ),
                    SectionEntry(
                        name: ".odd",
                        segment: nil,
                        address: 0x2000,
                        size: 0x10,
                        fileSize: 0,
                        fileBacked: .unreadable,
                        note: nil,
                        read: true,
                        write: nil,
                        execute: false,
                        entropy: nil,
                        sampled: false
                    ),
                ],
                file: SectionsFileSummary(size: 0xc4b8, entropy: 3.1, sampled: false)
            )
        )
        XCTAssertEqual(answer.sections[1].size, 9_007_199_254_740_993, "2^53 + 1 stays exact")
        XCTAssertNil(answer.sections[2].segment)
        XCTAssertNil(answer.sections[2].read)
        XCTAssertNil(answer.sections[2].entropy)
        XCTAssertEqual(answer.sections[2].fileBacked, .zeroFill)
        XCTAssertEqual(answer.sections[3].fileBacked, .unreadable)
    }

    func testEmptyFileHasNoEntropy() throws {
        let json = #"{"sections":[],"file":{"size":"0x0","entropy":null,"sampled":false}}"#
        let answer = try JSONDecoder().decode(SectionsResponse.self, from: Data(json.utf8))

        XCTAssertEqual(answer.sections, [])
        XCTAssertEqual(answer.file, SectionsFileSummary(size: 0, entropy: nil, sampled: false))
    }

    func testEntryWithOnlyTheRequiredFieldsDecodes() throws {
        let json = #"""
        {"name":"x","address":"0x1","size":"0x2","fileSize":"0x3","fileBacked":"file"}
        """#
        let entry = try JSONDecoder().decode(SectionEntry.self, from: Data(json.utf8))

        XCTAssertEqual(entry, SectionEntry(name: "x", address: 1, size: 2, fileSize: 3))
        XCTAssertFalse(entry.sampled)
    }

    func testUnknownBackingIsRefused() {
        let json = #"""
        {"name":"x","address":"0x1","size":"0x2","fileSize":"0x3","fileBacked":"mapped"}
        """#
        XCTAssertThrowsError(try JSONDecoder().decode(SectionEntry.self, from: Data(json.utf8)))
    }

    // MARK: - Request of the client

    func testClientAsksTheSectionsRoute() async throws {
        var captured: [CapturedSectionsRequest] = []
        SectionsURLProtocol.handler = { request in
            let url = try XCTUnwrap(request.url)
            captured.append(
                CapturedSectionsRequest(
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
            return (try XCTUnwrap(response), Data(sectionsAnswerJSON.utf8))
        }
        let printedLine = "UI available at http://127.0.0.1:31337/#token=0a1b2c3d\n"
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(DamselServerProcess.parseReadyURL(from: printedLine)),
            session: Self.stubbedSession()
        )

        let answer = try await client.imageSections(imageId: "7")

        XCTAssertEqual(answer.sections.count, 4)
        XCTAssertEqual(answer.file.size, 0xc4b8)
        XCTAssertEqual(captured.map(\.method), ["GET"])
        XCTAssertEqual(captured.map(\.url), ["http://127.0.0.1:31337/api/images/7/sections"])
        XCTAssertEqual(captured.map(\.token), ["0a1b2c3d"])
    }

    func testClientReportsTheMessageOfARefusal() async throws {
        SectionsURLProtocol.handler = { request in
            let response = HTTPURLResponse(
                url: try XCTUnwrap(request.url),
                statusCode: 500,
                httpVersion: nil,
                headerFields: ["Content-Type": "application/json"]
            )
            return (
                try XCTUnwrap(response),
                Data(
                    (#"{"code":"store_error","message":""#
                        + Self.refusedMessage
                        + #"","details":null}"#).utf8
                )
            )
        }
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(URL(string: "http://127.0.0.1:31337/")),
            session: Self.stubbedSession()
        )

        do {
            _ = try await client.imageSections(imageId: "1")
            XCTFail("A refused request must throw.")
        } catch {
            XCTAssertEqual(error.localizedDescription, "store_error: " + Self.refusedMessage)
        }
    }

    /// A client that has no sections route refuses, so the fakes of the
    /// other tests need no change.
    func testClientWithoutTheRouteRefuses() async {
        let client = MinimalSectionsClient()
        do {
            _ = try await client.imageSections(imageId: "1")
            XCTFail("A client without the route must throw.")
        } catch {
            XCTAssertEqual(error as? DamselClientError, .invalidResponse)
        }
    }

    // MARK: - Rules of the list

    func testNavigatorHasASectionsChoiceAfterImports() {
        XCTAssertEqual(
            ProjectNavigator.allCases.map(\.title),
            ["Functions", "Strings", "Search", "Coverage", "Bytes", "Imports", "Sections"]
        )
        XCTAssertEqual(ProjectNavigator.sections.rawValue, "sections")
        XCTAssertEqual(ProjectNavigator.sections.title, "Sections")
        XCTAssertEqual(ProjectNavigator.allCases.last, .sections)
    }

    func testDisplayNameJoinsSegmentAndName() {
        XCTAssertEqual(
            SectionsList.displayName(for: SectionEntry(name: "__text", segment: "__TEXT", address: 0, size: 0, fileSize: 0)),
            "__TEXT,__text"
        )
        XCTAssertEqual(
            SectionsList.displayName(for: SectionEntry(name: ".text", segment: nil, address: 0, size: 0, fileSize: 0)),
            ".text"
        )
        XCTAssertEqual(
            SectionsList.displayName(for: SectionEntry(name: ".text", segment: "", address: 0, size: 0, fileSize: 0)),
            ".text"
        )
    }

    func testFlagsTextShowsEachPermissionOrAQuestionMark() {
        XCTAssertEqual(SectionsList.flagsText(read: true, write: false, execute: true), "r-x")
        XCTAssertEqual(SectionsList.flagsText(read: true, write: true, execute: false), "rw-")
        XCTAssertEqual(SectionsList.flagsText(read: false, write: false, execute: false), "---")
        XCTAssertEqual(SectionsList.flagsText(read: true, write: true, execute: true), "rwx")
        XCTAssertEqual(SectionsList.flagsText(read: nil, write: nil, execute: nil), "???")
        XCTAssertEqual(SectionsList.flagsText(read: true, write: nil, execute: false), "r?-")
        XCTAssertEqual(SectionsList.flagsText(for: sampleSections[0]), "r-x")
        XCTAssertEqual(SectionsList.flagsText(for: SectionEntry(name: "x", address: 0, size: 0, fileSize: 0)), "???")
    }

    func testSizeTextIsHumanReadable() {
        XCTAssertEqual(SectionsList.sizeText(0), "0 B")
        XCTAssertEqual(SectionsList.sizeText(1), "1 B")
        XCTAssertEqual(SectionsList.sizeText(296), "296 B")
        XCTAssertEqual(SectionsList.sizeText(1023), "1023 B")
        XCTAssertEqual(SectionsList.sizeText(1024), "1.0 KiB")
        XCTAssertEqual(SectionsList.sizeText(1536), "1.5 KiB")
        XCTAssertEqual(SectionsList.sizeText(12595), "12.3 KiB")
        XCTAssertEqual(SectionsList.sizeText(1_048_576), "1.0 MiB")
        // 1023.999 KiB rounds up to the next unit, not to 1024.0 KiB.
        XCTAssertEqual(SectionsList.sizeText(1_048_575), "1.0 MiB")
        XCTAssertEqual(SectionsList.sizeText(5 * 1024 * 1024 * 1024), "5.0 GiB")
        XCTAssertEqual(SectionsList.sizeText(0x20000000000001), "8.0 PiB")
        XCTAssertEqual(SectionsList.sizeText(UInt64.max), "16.0 EiB")
    }

    func testRangeTextEndsBeforeTheEndAddress() {
        let hex: (UInt64) -> String = { "0x" + String($0, radix: 16) }
        let text = SectionEntry(name: "__text", segment: "__TEXT", address: 0x1000005b8, size: 0x128, fileSize: 0x128)
        XCTAssertEqual(SectionsList.rangeText(for: text, format: hex), "0x1000005b8-0x1000006e0")

        let empty = SectionEntry(name: "__e", segment: "__DATA", address: 0x1000005b8, size: 0, fileSize: 0)
        XCTAssertEqual(SectionsList.rangeText(for: empty, format: hex), "0x1000005b8 (empty)")

        let high = SectionEntry(name: ".h", address: 0xffff_ffff_ffff_fff0, size: 0x20, fileSize: 0)
        XCTAssertEqual(SectionsList.rangeText(for: high, format: hex), "0xfffffffffffffff0-0xffffffffffffffff")
    }

    func testSizesTextSaysWhatTheFileHolds() {
        XCTAssertEqual(
            SectionsList.sizesText(for: sampleSections[0]),
            "112 B in memory · 112 B in file"
        )
        XCTAssertEqual(
            SectionsList.sizesText(for: sampleSections[3]),
            "8.0 KiB in memory · zero-fill"
        )
        let unreadable = SectionEntry(
            name: ".odd",
            address: 0x2000,
            size: 0x2000,
            fileSize: 0,
            fileBacked: .unreadable
        )
        XCTAssertEqual(SectionsList.sizesText(for: unreadable), "8.0 KiB in memory · unreadable")
    }

    func testHelpTextHasExactSizesAndTheNote() {
        let hex: (UInt64) -> String = { "0x" + String($0, radix: 16) }
        let legend = "r read, w write, x execute, ? the image does not say"
        let plain = SectionEntry(
            name: "__text",
            segment: "__TEXT",
            address: 0x1000005b8,
            size: 0x128,
            fileSize: 0x120,
            read: true,
            write: false,
            execute: true
        )
        XCTAssertEqual(
            SectionsList.helpText(for: plain, format: hex),
            "Jump to 0x1000005b8\nSize in memory: 0x128\nSize in file: 0x120\nPermissions: r-x (\(legend))"
        )

        let noted = SectionEntry(
            name: "__const",
            segment: "__DATA_CONST",
            address: 0x100008000,
            size: 0x20,
            fileSize: 0x20,
            note: "read-only once dyld has bound it",
            read: true,
            write: false,
            execute: false
        )
        XCTAssertEqual(
            SectionsList.helpText(for: noted, format: hex),
            "Jump to 0x100008000\nSize in memory: 0x20\nSize in file: 0x20\nPermissions: r-- (\(legend))"
                + "\nNote: read-only once dyld has bound it"
        )
    }

    func testEntropyBandsAreAbove7Point2() {
        XCTAssertEqual(SectionsList.highEntropyBits, 7.2)
        XCTAssertEqual(SectionsList.entropyBand(nil), .absent)
        XCTAssertEqual(SectionsList.entropyBand(0), .normal)
        XCTAssertEqual(SectionsList.entropyBand(5.2), .normal)
        XCTAssertEqual(SectionsList.entropyBand(7.2), .normal)
        XCTAssertEqual(SectionsList.entropyBand(7.21), .high)
        XCTAssertEqual(SectionsList.entropyBand(8), .high)
    }

    func testEntropyBarFillsAnEighthPerBit() {
        XCTAssertEqual(SectionsList.entropyFraction(nil), 0)
        XCTAssertEqual(SectionsList.entropyFraction(0), 0)
        XCTAssertEqual(SectionsList.entropyFraction(4), 0.5)
        XCTAssertEqual(SectionsList.entropyFraction(8), 1)
        XCTAssertEqual(SectionsList.entropyFraction(9), 1)
        XCTAssertEqual(SectionsList.entropyFraction(-1), 0)
    }

    func testEntropyTextGivesTheNumberOrWhyThereIsNone() {
        XCTAssertEqual(SectionsList.entropyText(bits: 5.2, sampled: false, backing: .file), "5.20 bits/byte")
        XCTAssertEqual(SectionsList.entropyText(bits: 3.1, sampled: false, backing: .file), "3.10 bits/byte")
        XCTAssertEqual(
            SectionsList.entropyText(bits: 7.5, sampled: true, backing: .file),
            "7.50 bits/byte (sampled)"
        )
        XCTAssertEqual(SectionsList.entropyText(bits: nil, sampled: false, backing: .file), "no file bytes")
        XCTAssertEqual(SectionsList.entropyText(bits: nil, sampled: false, backing: .zeroFill), "no file bytes")
        XCTAssertEqual(SectionsList.entropyText(bits: nil, sampled: false, backing: .unreadable), "unreadable")
    }

    func testEntropyLineMarksAHighValue() {
        XCTAssertEqual(SectionsList.entropyLine(bits: 5.2, sampled: false, backing: .file), "5.20 bits/byte")
        XCTAssertEqual(SectionsList.entropyLine(bits: 7.2, sampled: false, backing: .file), "7.20 bits/byte")
        XCTAssertEqual(
            SectionsList.entropyLine(bits: 7.5, sampled: false, backing: .file),
            "7.50 bits/byte · likely compressed or encrypted"
        )
        XCTAssertEqual(
            SectionsList.entropyLine(bits: 7.9, sampled: true, backing: .file),
            "7.90 bits/byte (sampled) · likely compressed or encrypted"
        )
        XCTAssertEqual(SectionsList.entropyLine(bits: nil, sampled: false, backing: .unreadable), "unreadable")
        XCTAssertEqual(SectionsList.entropyLine(for: sampleSections[0]), "5.20 bits/byte")
        XCTAssertEqual(SectionsList.entropyLine(for: sampleSections[3]), "no file bytes")
    }

    func testHeaderTextGivesTheSizeAndEntropyOfTheFile() {
        XCTAssertNil(SectionsList.headerText(file: nil))
        XCTAssertEqual(
            SectionsList.headerText(file: SectionsFileSummary(size: 0xc4b8, entropy: 3.1, sampled: false)),
            "File: 49.2 KiB · 3.10 bits/byte"
        )
        XCTAssertEqual(
            SectionsList.headerText(file: SectionsFileSummary(size: 0x2000_0000, entropy: 7.9, sampled: true)),
            "File: 512.0 MiB · 7.90 bits/byte (sampled) · likely compressed or encrypted"
        )
        XCTAssertEqual(
            SectionsList.headerText(file: SectionsFileSummary(size: 0, entropy: nil, sampled: false)),
            "File: 0 B · no file bytes"
        )
    }

    func testCountStatusAndButtonTexts() {
        var state = SectionsState()
        XCTAssertEqual(SectionsList.countText(state), "")
        state.file = SectionsFileSummary(size: 1)
        XCTAssertEqual(SectionsList.countText(state), "0")
        state.sections = sampleSections
        XCTAssertEqual(SectionsList.countText(state), "4")

        XCTAssertEqual(SectionsList.statusText(load: .idle, rowsShown: 0), "Loading sections...")
        XCTAssertNil(SectionsList.statusText(load: .idle, rowsShown: 2))
        XCTAssertEqual(SectionsList.statusText(load: .loading, rowsShown: 0), "Loading sections...")
        XCTAssertNil(SectionsList.statusText(load: .loading, rowsShown: 2))
        XCTAssertEqual(SectionsList.statusText(load: .loaded, rowsShown: 0), "No sections.")
        XCTAssertNil(SectionsList.statusText(load: .loaded, rowsShown: 2))
        XCTAssertEqual(SectionsList.statusText(load: .failed("refused"), rowsShown: 2), "refused")

        XCTAssertEqual(SectionsList.buttonTitle(for: .idle), "Refresh")
        XCTAssertEqual(SectionsList.buttonTitle(for: .loading), "Refresh")
        XCTAssertEqual(SectionsList.buttonTitle(for: .loaded), "Refresh")
        XCTAssertEqual(SectionsList.buttonTitle(for: .failed("refused")), "Retry")
        XCTAssertEqual(SectionsList.noServerMessage, "The Damsel server is not running.")
        XCTAssertEqual(SectionsList.noImageMessage, "No binary is loaded.")
    }

    // MARK: - Store flow

    @MainActor
    func testSectionsAreAskedOnceWhenTheListShows() async throws {
        let servers = SectionsServers()
        let (store, client) = try await openedStore(servers)
        XCTAssertEqual(store.sectionsState, SectionsState())
        let before = await client.requests
        XCTAssertEqual(before, [], "nothing is asked before the list shows")

        store.projectNavigator = .sections
        await store.loadSectionsIfNeeded()

        XCTAssertEqual(store.sectionsState.load, .loaded)
        XCTAssertEqual(store.sectionsState.sections, sampleSections)
        XCTAssertEqual(store.sectionsState.file, sampleSectionsFile)
        let requests = await client.requests
        XCTAssertEqual(requests, ["1"])
        XCTAssertNil(store.bannerMessage)

        await store.loadSectionsIfNeeded()
        let after = await client.requests
        XCTAssertEqual(after, ["1"], "a list that was asked for is not asked again")
    }

    @MainActor
    func testRefreshAsksAgain() async throws {
        let servers = SectionsServers()
        let (store, client) = try await openedStore(servers)
        await store.loadSectionsIfNeeded()
        let changed = SectionsResponse(
            sections: [sampleSections[0]],
            file: SectionsFileSummary(size: 0x100, entropy: nil, sampled: false)
        )
        await client.use(changed)

        await store.loadSections()

        XCTAssertEqual(store.sectionsState.load, .loaded)
        XCTAssertEqual(store.sectionsState.sections, [sampleSections[0]])
        XCTAssertEqual(store.sectionsState.file, changed.file)
        let requests = await client.requests
        XCTAssertEqual(requests, ["1", "1"])
    }

    @MainActor
    func testRefusalShowsTheServerMessageAndRetryAsksAgain() async throws {
        let servers = SectionsServers()
        let (store, client) = try await openedStore(servers)
        await client.refuse(sectionsRefusal(500, "store_error", Self.refusedMessage))

        await store.loadSectionsIfNeeded()

        XCTAssertEqual(store.sectionsState.load, .failed("store_error: " + Self.refusedMessage))
        XCTAssertEqual(store.sectionsState.sections, [])
        XCTAssertNil(store.sectionsState.file)
        XCTAssertNil(store.bannerMessage, "the navigator says it")
        XCTAssertEqual(SectionsList.buttonTitle(for: store.sectionsState.load), "Retry")

        // A refused list is not asked again by showing it.
        await store.loadSectionsIfNeeded()
        let afterShow = await client.requests
        XCTAssertEqual(afterShow.count, 1)

        await client.refuse(nil)
        await store.loadSections()
        XCTAssertEqual(store.sectionsState.load, .loaded)
        XCTAssertEqual(store.sectionsState.sections, sampleSections)

        // A refused refresh keeps the rows that were listed.
        await client.refuse(sectionsRefusal(500, "store_error", Self.refusedMessage))
        await store.loadSections()
        XCTAssertEqual(store.sectionsState.load, .failed("store_error: " + Self.refusedMessage))
        XCTAssertEqual(store.sectionsState.sections, sampleSections)
        XCTAssertEqual(store.sectionsState.file, sampleSectionsFile)
    }

    @MainActor
    func testAnswerOfAnOlderRequestIsDropped() async throws {
        let servers = SectionsServers()
        let (store, client) = try await openedStore(servers)
        let older = SectionsResponse(sections: [sampleSections[3]], file: SectionsFileSummary(size: 1))
        await client.use(older)
        await client.holdNext()
        let running = Task { await store.loadSections() }
        let held = await sectionsWaitUntil { await client.isWaiting }
        XCTAssertTrue(held)
        XCTAssertEqual(store.sectionsState.load, .loading)

        // A newer request is answered first.
        await client.use(SectionsResponse(sections: sampleSections, file: sampleSectionsFile))
        await store.loadSections()
        XCTAssertEqual(store.sectionsState.sections, sampleSections)

        await client.release()
        await running.value

        XCTAssertEqual(store.sectionsState.sections, sampleSections, "the older answer is dropped")
        XCTAssertEqual(store.sectionsState.file, sampleSectionsFile)
        XCTAssertEqual(store.sectionsState.load, .loaded)
        let requests = await client.requests
        XCTAssertEqual(requests, ["1", "1"])
    }

    @MainActor
    func testAnswerAfterTheImageWasOpenedAgainIsDropped() async throws {
        let servers = SectionsServers()
        let (store, _) = try await openedStore(servers)
        store.projectNavigator = .sections
        await store.loadSectionsIfNeeded()
        XCTAssertEqual(store.sectionsState.load, .loaded)

        await store.openProject(URL(fileURLWithPath: sectionsProjectPath))

        XCTAssertEqual(store.sectionsState, SectionsState())
        XCTAssertEqual(store.projectNavigator, .sections, "the navigator stays")

        // A request that is on its way when the image changes is dropped.
        let reopened = try XCTUnwrap(servers.client(ofProject: sectionsProjectPath))
        await reopened.holdNext()
        let running = Task { await store.loadSections() }
        let waiting = await sectionsWaitUntil { await reopened.isWaiting }
        XCTAssertTrue(waiting)
        await store.openProject(URL(fileURLWithPath: sectionsProjectPath))
        await reopened.release()
        await running.value

        XCTAssertEqual(store.sectionsState, SectionsState(), "the answer for the image that was shown is dropped")
    }

    @MainActor
    func testWithoutAnImageNothingIsAsked() async {
        let client = MinimalSectionsClient()
        let store = WorkbenchStore(client: client)

        await store.loadSectionsIfNeeded()
        XCTAssertEqual(store.sectionsState, SectionsState())

        await store.loadSections()
        XCTAssertEqual(store.sectionsState.load, .failed("No binary is loaded."))
        XCTAssertEqual(store.sectionsState.sections, [])
        XCTAssertNil(store.sectionsState.file)
    }

    // MARK: - Jump

    /// A click on a section goes to its start on the jump path, and Back
    /// returns.
    @MainActor
    func testJumpToASectionAndBackReturns() async throws {
        let servers = SectionsServers()
        let (store, _) = try await openedStore(servers)
        await store.loadSectionsIfNeeded()
        let entry = store.sectionsState.sections[1]
        XCTAssertEqual(entry.address, 0x1000004d0)
        XCTAssertEqual(store.selectedInstruction?.address, 0x100000460)
        XCTAssertEqual(store.backAddressRoutes, [])

        let opened = await store.openSection(entry)

        XCTAssertTrue(opened)
        XCTAssertEqual(store.selectedInstruction?.address, 0x1000004d0)
        XCTAssertEqual(store.backAddressRoutes, [0x100000460])

        await store.navigateBack()
        XCTAssertEqual(store.selectedInstruction?.address, 0x100000460)
        XCTAssertEqual(store.forwardAddressRoutes, [0x1000004d0])
        XCTAssertEqual(store.sectionsState.sections, sampleSections, "Back keeps the rows")
        XCTAssertEqual(store.sectionsState.load, .loaded)
    }

    /// A section with no size is still opened at its address.
    @MainActor
    func testSectionWithNoSizeIsOpenedAtItsAddress() async throws {
        let servers = SectionsServers()
        let (store, _) = try await openedStore(servers)
        await store.loadSectionsIfNeeded()
        let entry = store.sectionsState.sections[2]
        XCTAssertEqual(entry.name, "__empty")
        XCTAssertEqual(entry.size, 0)

        let opened = await store.openSection(entry)

        XCTAssertTrue(opened)
        XCTAssertEqual(store.selectedInstruction?.address, 0x100000478)
        XCTAssertEqual(store.backAddressRoutes, [0x100000460])
        XCTAssertNil(store.bannerMessage)
    }

    /// Only a section whose bytes are in the file can be opened: a
    /// zero-fill or unreadable section has nothing to decode.
    func testOnlyFileBackedSectionsCanBeOpened() {
        let canOpen = sampleSections.map { SectionsList.canOpen($0) }
        XCTAssertEqual(sampleSections.map(\.fileBacked), [.file, .file, .file, .zeroFill])
        XCTAssertEqual(canOpen, [true, true, true, false])
    }

    /// A click on a zero-fill section does not jump and says nothing.
    @MainActor
    func testZeroFillSectionIsNotOpened() async throws {
        let servers = SectionsServers()
        let (store, _) = try await openedStore(servers)
        await store.loadSectionsIfNeeded()
        let entry = try XCTUnwrap(store.sectionsState.sections.first { $0.name == "__bss" })

        let opened = await store.openSection(entry)

        XCTAssertFalse(opened)
        XCTAssertEqual(store.selectedInstruction?.address, 0x100000460)
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertNil(store.bannerMessage)
    }

    // MARK: - Fixtures

    /// A store with the project at `path` open, and the stand-in client
    /// of that project. Its first server is not started, as at the launch
    /// of the app.
    @MainActor
    private func openedStore(
        _ servers: SectionsServers,
        project path: String = sectionsProjectPath
    ) async throws -> (WorkbenchStore, SectionsClient) {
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
        configuration.protocolClasses = [SectionsURLProtocol.self]
        return URLSession(configuration: configuration)
    }
}

// MARK: - Sample answers

private let sectionsProjectPath = "/damsel-tests/projects/sample.damsel"

/// An answer with a Mach-O section, one above 2^53 with a note and a
/// sampled entropy, an ELF zero-fill section that says no permission, and
/// one that is unreadable.
private let sectionsAnswerJSON = #"""
{
  "sections": [
    {"name": "__text", "segment": "__TEXT", "address": "0x1000005b8", "size": "0x128",
     "fileSize": "0x128", "fileBacked": "file", "note": null,
     "read": true, "write": false, "execute": true, "entropy": 5.2, "sampled": false},
    {"name": "__const", "segment": "__DATA_CONST", "address": "0x100008000",
     "size": "0x20000000000001", "fileSize": "0x20000000000001", "fileBacked": "file",
     "note": "read-only once dyld has bound it",
     "read": true, "write": false, "execute": false, "entropy": 7.5, "sampled": true},
    {"name": ".bss", "segment": null, "address": "0xffffffffffff0000", "size": "0xffff",
     "fileSize": "0x0", "fileBacked": "zero-fill", "note": null,
     "read": null, "write": null, "execute": null, "entropy": null, "sampled": false},
    {"name": ".odd", "segment": null, "address": "0x2000", "size": "0x10",
     "fileSize": "0x0", "fileBacked": "unreadable", "note": null,
     "read": true, "write": null, "execute": false, "entropy": null, "sampled": false}
  ],
  "file": {"size": "0xc4b8", "entropy": 3.1, "sampled": false}
}
"""#

/// The sections of the stand-in image. The addresses are in its section,
/// so a jump to one decodes. The third has no size.
private let sampleSections: [SectionEntry] = [
    SectionEntry(
        name: "__text",
        segment: "__TEXT",
        address: 0x100000460,
        size: 0x70,
        fileSize: 0x70,
        fileBacked: .file,
        read: true,
        write: false,
        execute: true,
        entropy: 5.2
    ),
    SectionEntry(
        name: "__stubs",
        segment: "__TEXT",
        address: 0x1000004d0,
        size: 0x18,
        fileSize: 0x18,
        fileBacked: .file,
        read: true,
        write: false,
        execute: true,
        entropy: 2.5
    ),
    SectionEntry(
        name: "__empty",
        segment: "__DATA",
        address: 0x100000478,
        size: 0,
        fileSize: 0,
        fileBacked: .file,
        read: true,
        write: true,
        execute: false,
        entropy: nil
    ),
    SectionEntry(
        name: "__bss",
        segment: "__DATA",
        address: 0x100004000,
        size: 0x2000,
        fileSize: 0,
        fileBacked: .zeroFill,
        read: true,
        write: true,
        execute: false,
        entropy: nil
    ),
]

private let sampleSectionsFile = SectionsFileSummary(size: 0x4000, entropy: 3.1, sampled: false)

private func sampleSectionsImage() -> ImageUploadResponse {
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
private func sectionsRefusal(_ status: Int, _ code: String, _ message: String) -> DamselClientError {
    .httpStatus(status, DamselAPIErrorResponse(code: code, message: message, details: nil))
}

/// Waits until `condition` holds, for about two seconds at most.
private func sectionsWaitUntil(_ condition: @MainActor () async -> Bool) async -> Bool {
    for _ in 0..<2000 {
        if await condition() {
            return true
        }
        try? await Task.sleep(nanoseconds: 1_000_000)
    }
    return await condition()
}

// MARK: - Stand-ins

/// Makes the servers and the clients of a store and keeps them. The
/// client of a server answers for the project that server was started
/// with.
private final class SectionsServers {
    private(set) var servers: [SectionsServer] = []
    private var clients: [String: SectionsClient] = [:]

    func makeServer() -> SectionsServer {
        let url = URL(string: "http://127.0.0.1:\(41_000 + servers.count)/")!
        let server = SectionsServer(url: url)
        servers.append(server)
        return server
    }

    func makeClient(for url: URL) -> SectionsClient {
        var bound: String?
        if let server = servers.first(where: { $0.url == url }), let last = server.startedProjects.last {
            bound = last
        }
        let client = SectionsClient(projectId: bound)
        clients[bound ?? ""] = client
        return client
    }

    /// The client of the server that was started with the folder `path`.
    func client(ofProject path: String) -> SectionsClient? {
        clients[path]
    }
}

/// A server that starts at once and keeps the project of each start.
private final class SectionsServer: DamselServerStarting, @unchecked Sendable {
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

/// Answers as the server of one project does. The next request can be
/// made to wait until it is released, and answers with what `use` set at
/// the time it was asked. A refusal that was set is thrown in place of the
/// answer. The image of every request is kept.
private actor SectionsClient: WorkbenchAPIClient {
    private let projectId: String?
    private var answer = SectionsResponse(sections: sampleSections, file: sampleSectionsFile)
    private var holdsNext = false
    private var waiters: [CheckedContinuation<Void, Never>] = []
    private var refusal: DamselClientError?
    private(set) var requests: [String] = []

    init(projectId: String?) {
        self.projectId = projectId
    }

    /// Answers the next requests with `response`.
    func use(_ response: SectionsResponse) {
        answer = response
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
        sampleSectionsImage()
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

    func imageSections(imageId: String) async throws -> SectionsResponse {
        requests.append(imageId)
        let response = answer
        await waitIfHeld()
        if let refusal {
            throw refusal
        }
        return response
    }

    // MARK: Project routes

    func serverSession() async throws -> SessionResponse {
        guard let projectId else {
            return SessionResponse(project: nil)
        }
        return SessionResponse(
            project: ProjectSession(id: projectId, name: "sample", sources: [], image: sampleSectionsImage())
        )
    }

    func projectFunctions(projectId: String, query: ProjectFunctionsQuery) async throws -> [ProjectFunction] {
        []
    }
}

/// A client with the routes every client has and nothing more.
private final class MinimalSectionsClient: WorkbenchAPIClient {
    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        sampleSectionsImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        throw DamselClientError.invalidResponse
    }
}

/// One request as the stand-in URL protocol saw it.
private struct CapturedSectionsRequest {
    let method: String
    let url: String
    let token: String?
}

private final class SectionsURLProtocol: URLProtocol {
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

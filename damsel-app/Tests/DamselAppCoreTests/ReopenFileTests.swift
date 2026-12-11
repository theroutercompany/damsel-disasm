import Foundation
import XCTest
@testable import DamselAppCore

/// A file that changed on disk (#519): every request for an image that
/// was opened by path answers `409 file_changed`, the banner says so and
/// offers to open the file again, and Reload File does the same from the
/// File menu and the command palette.
final class ReopenFileTests: XCTestCase {
    private static let file = URL(fileURLWithPath: "/tmp/some-binary")

    // MARK: - The banner

    @MainActor
    func testDecodeRefusedBecauseTheFileChangedOffersReopen() async throws {
        let client = ChangedFileClient()
        let store = WorkbenchStore(client: client)
        await store.loadFile(Self.file)
        XCTAssertNil(store.bannerMessage)
        XCTAssertFalse(store.bannerOffersReopen)

        await client.setChanged(true)
        _ = try await store.runDisassembly()

        XCTAssertEqual(store.bannerMessage, "The file changed on disk.")
        XCTAssertTrue(store.bannerOffersReopen)
    }

    @MainActor
    func testSurfaceRefusedBecauseTheFileChangedOffersReopen() async throws {
        let client = ChangedFileClient()
        let store = WorkbenchStore(client: client)
        await store.loadFile(Self.file)

        await client.setChanged(true)
        await store.loadHex()

        XCTAssertEqual(store.bannerMessage, "The file changed on disk.")
        XCTAssertTrue(store.bannerOffersReopen)
    }

    /// Only the answer `file_changed` of an image that was opened from a
    /// file offers it.
    @MainActor
    func testOtherRefusalsDoNotOfferReopen() async throws {
        let others: [DamselClientError] = [
            .httpStatus(409, DamselAPIErrorResponse(code: "conflict", message: "busy", details: nil)),
            .httpStatus(404, DamselAPIErrorResponse(code: "image_not_found", message: "no image", details: nil)),
            .httpStatus(500, nil),
        ]
        for failure in others {
            let client = ChangedFileClient()
            let store = WorkbenchStore(client: client)
            await store.loadFile(Self.file)

            await client.setDecodeError(failure)
            _ = try await store.runDisassembly()

            XCTAssertEqual(store.bannerMessage, failure.localizedDescription, "\(failure)")
            XCTAssertFalse(store.bannerOffersReopen, "\(failure)")
        }
    }

    @MainActor
    func testDismissingOrReplacingTheBannerWithdrawsTheOffer() async throws {
        let client = ChangedFileClient()
        let store = WorkbenchStore(client: client)
        await store.loadFile(Self.file)
        await client.setChanged(true)
        _ = try await store.runDisassembly()
        XCTAssertTrue(store.bannerOffersReopen)

        store.clearBanner()
        XCTAssertNil(store.bannerMessage)
        XCTAssertFalse(store.bannerOffersReopen)

        _ = try await store.runDisassembly()
        XCTAssertTrue(store.bannerOffersReopen)
        store.showBanner("Something else.")
        XCTAssertEqual(store.bannerMessage, "Something else.")
        XCTAssertFalse(store.bannerOffersReopen)
    }

    // MARK: - Reopen

    @MainActor
    func testReopenOpensTheSameFileAgainAndClearsTheBanner() async throws {
        let client = ChangedFileClient()
        let store = WorkbenchStore(client: client)
        await store.loadFile(Self.file)
        await client.setChanged(true)
        _ = try await store.runDisassembly()
        XCTAssertTrue(store.bannerOffersReopen)

        // The rebuilt file is served by the new image.
        await client.setChanged(false)
        let reopened = await store.reopenFile()

        let opened = await client.openedPaths
        XCTAssertTrue(reopened)
        XCTAssertEqual(opened, [Self.file.path, Self.file.path])
        XCTAssertEqual(store.loadedImage?.imageId, "image-2")
        XCTAssertEqual(store.selectedFileURL, Self.file)
        XCTAssertNotNil(store.disassembly)
        XCTAssertNil(store.bannerMessage)
        XCTAssertFalse(store.bannerOffersReopen)
    }

    /// The address that was decoded is decoded again in the new image.
    @MainActor
    func testReopenKeepsTheRouteThatStillMaps() async throws {
        let client = ChangedFileClient()
        let store = WorkbenchStore(client: client)
        await store.loadFile(Self.file)
        store.targetKind = .address
        store.addressText = "0x1000004b8"
        _ = try await store.runDisassembly()
        let before = await client.decodedTargets
        let route = try XCTUnwrap(before.last)
        XCTAssertEqual(route.kind, .address)

        await client.setChanged(true)
        _ = try await store.runDisassembly()
        await client.setChanged(false)
        let reopened = await store.reopenFile()

        let after = await client.decodedTargets
        XCTAssertTrue(reopened)
        // The open decodes the first section, then the route comes back.
        XCTAssertEqual(after.suffix(2).map(\.kind), [.section, .address])
        XCTAssertEqual(after.last, route)
        XCTAssertEqual(store.targetKind, .address)
        XCTAssertNil(store.bannerMessage)
    }

    /// An address that the new file does not decode leaves the first
    /// listing of the open, without a banner.
    @MainActor
    func testReopenFallsBackToTheFirstListingWhenTheRouteDoesNotMap() async throws {
        let client = ChangedFileClient()
        let store = WorkbenchStore(client: client)
        await store.loadFile(Self.file)
        store.targetKind = .address
        store.addressText = "0x1000004b8"
        _ = try await store.runDisassembly()

        await client.setChanged(true)
        _ = try await store.runDisassembly()
        await client.setChanged(false)
        await client.setRefusesAddresses(true)
        let reopened = await store.reopenFile()

        XCTAssertTrue(reopened)
        XCTAssertEqual(store.loadedImage?.imageId, "image-2")
        XCTAssertNotNil(store.disassembly)
        XCTAssertNil(store.bannerMessage)
        XCTAssertFalse(store.bannerOffersReopen)
        XCTAssertNotEqual(store.statusText, "Decode failed")
    }

    /// A file that is gone shows the error of the open.
    @MainActor
    func testReopenOfAFileThatIsGoneShowsTheOpenError() async throws {
        let client = ChangedFileClient()
        let store = WorkbenchStore(client: client)
        await store.loadFile(Self.file)
        await client.setChanged(true)
        _ = try await store.runDisassembly()

        await client.setOpenError(.httpStatus(
            404,
            DamselAPIErrorResponse(code: "file_not_found", message: "no file at this path", details: nil)
        ))
        let reopened = await store.reopenFile()

        XCTAssertFalse(reopened)
        XCTAssertEqual(store.bannerMessage, "file_not_found: no file at this path")
        XCTAssertFalse(store.bannerOffersReopen)
        XCTAssertEqual(store.statusText, "Load failed")
    }

    @MainActor
    func testReopenWithoutAFileDoesNothing() async throws {
        let client = ChangedFileClient()
        let store = WorkbenchStore(client: client)

        let reopened = await store.reopenFile()

        let opened = await client.openedPaths
        XCTAssertFalse(reopened)
        XCTAssertEqual(opened, [])
        XCTAssertNil(store.bannerMessage)
    }

    // MARK: - Reload File

    func testReloadFileIsRegisteredInTheFileMenuWithoutAShortcut() {
        let reload = DamselCommandRegistry.descriptor(for: .reloadFile)
        XCTAssertEqual(reload.id.rawValue, "app.reload_file")
        XCTAssertEqual(reload.title, "Reload File")
        XCTAssertEqual(reload.menuPath, ["File"])
        XCTAssertNil(reload.shortcut)
    }

    @MainActor
    func testReloadFileNeedsALocalFileAndNoRunningOperation() async throws {
        let client = ChangedFileClient()
        let store = WorkbenchStore(client: client)
        XCTAssertEqual(store.commandAvailability(for: .reloadFile).isEnabled, false)
        XCTAssertEqual(store.commandAvailability(for: .reloadFile).disabledReason, "Load a local binary first.")

        await store.loadFile(Self.file)
        XCTAssertEqual(store.commandAvailability(for: .reloadFile), .enabled)
    }

    /// The word "open" still finds the two Open commands only, and the
    /// new command is found by its own words.
    func testReloadFileLeavesThePaletteQueriesOfTheOpenCommands() {
        let alwaysEnabled: (DamselCommandID) -> DamselCommandAvailability = { _ in .enabled }
        func found(_ query: String) -> [DamselCommandID] {
            DamselCommandPalette.results(matching: query, availability: alwaysEnabled).map(\.id)
        }

        XCTAssertEqual(found("open"), [.openBinary, .openProject])
        XCTAssertEqual(found("project"), [.openProject])
        XCTAssertEqual(found("reload"), [.reloadFile])
        XCTAssertEqual(found("reload file"), [.reloadFile])
        XCTAssertEqual(
            DamselCommandPalette.results(matching: "", availability: alwaysEnabled).prefix(2).map(\.id),
            [.openBinary, .openProject]
        )

        let entries = DamselCommandPalette.entries(
            matching: "reload",
            recentRoutes: [],
            sections: [],
            instructions: [],
            analysis: nil,
            availability: alwaysEnabled
        )
        XCTAssertEqual(entries.map(\.id), ["command:app.reload_file"])
        XCTAssertEqual(DamselCommandPalette.defaultEntry(matching: "reload", in: entries)?.commandID, .reloadFile)
    }
}

/// A client that opens a file by its path as a new image each time, and
/// answers every request for an image with `409 file_changed` while the
/// file counts as changed.
private actor ChangedFileClient: WorkbenchAPIClient {
    private(set) var openedPaths: [String] = []
    private(set) var decodedTargets: [DisasmTarget] = []
    private var changed = false
    private var openError: DamselClientError?
    private var decodeError: DamselClientError?
    private var refusesAddresses = false

    func setChanged(_ value: Bool) {
        changed = value
    }

    func setOpenError(_ error: DamselClientError?) {
        openError = error
    }

    func setDecodeError(_ error: DamselClientError?) {
        decodeError = error
    }

    func setRefusesAddresses(_ value: Bool) {
        refusesAddresses = value
    }

    private static let fileChanged = DamselClientError.httpStatus(
        409,
        DamselAPIErrorResponse(
            code: "file_changed",
            message: "the file changed on disk, or is gone, since it was opened; open it again",
            details: nil
        )
    )

    func openImageByPath(fileURL: URL) async throws -> ImageUploadResponse {
        openedPaths.append(fileURL.path)
        if let openError {
            throw openError
        }
        return Self.image(imageId: "image-\(openedPaths.count)")
    }

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        Self.image(imageId: "uploaded")
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func hex(imageId: String, address: String?, length: Int) async throws -> HexResponse {
        throw Self.fileChanged
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        if changed {
            throw Self.fileChanged
        }
        if let decodeError {
            throw decodeError
        }
        if refusesAddresses, payload.target.kind == .address {
            throw DamselClientError.httpStatus(
                400,
                DamselAPIErrorResponse(code: "invalid_args", message: "address is outside the image", details: nil)
            )
        }
        decodedTargets.append(payload.target)
        let json = """
        {
          "target": "__TEXT:__text",
          "start_address": 4294968496,
          "end_address": 4294968500,
          "instruction_count": 1,
          "stop_reason": "limit",
          "instructions": [
            {
              "address": 4294968496,
              "opcode": 2432696320,
              "mnemonic": "ret",
              "rendered": "ret",
              "references": []
            }
          ]
        }
        """
        return try JSONDecoder().decode(DisassemblyResponse.self, from: Data(json.utf8))
    }

    private static func image(imageId: String) -> ImageUploadResponse {
        ImageUploadResponse(
            imageId: imageId,
            fileName: "fixture",
            architecture: "arm64",
            entryPoint: 0x1000004b0,
            sections: [
                SectionSummary(
                    name: "__TEXT:__text",
                    shortName: "__text",
                    segmentName: "__TEXT",
                    address: 0x1000004b0,
                    size: 256,
                    executable: true
                ),
            ],
            defaultSection: "__TEXT:__text"
        )
    }
}

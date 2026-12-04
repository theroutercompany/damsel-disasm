import Foundation
import XCTest
@testable import DamselAppCore

/// How the app loads a file and keeps its listing in view: the local
/// upload size check (MAC-D08), the scroll position (MAC-D11), jumps
/// inside the listing (MAC-D22) and file checks off the main actor
/// (MAC-D24).
final class MacListingTests: XCTestCase {
    private static let mebibyte: UInt64 = 1024 * 1024

    /// MAC-D08: the server refuses an upload above 128 MiB, so the app
    /// must refuse the file before it reads and sends it.
    @MainActor
    func testOversizeFileRejectedLocally() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }

        // A Mach-O magic followed by a hole: the file has the size without
        // the disk blocks.
        let fileURL = directory.appendingPathComponent("oversize-binary")
        try Data([0xCF, 0xFA, 0xED, 0xFE]).write(to: fileURL)
        try resize(fileURL, to: 129 * Self.mebibyte)

        let client = ListingClient()
        let store = WorkbenchStore(client: client, validatesLocalFiles: true)

        await store.loadFile(fileURL)

        XCTAssertEqual(store.statusText, "Load failed")
        XCTAssertEqual(
            store.bannerMessage,
            "Selected file is too large for the 128 MiB upload limit: oversize-binary"
        )
        XCTAssertNil(store.loadedImage)
        var uploads = await client.uploadCount
        XCTAssertEqual(uploads, 0, "an oversize file must not reach the client")

        // The server's limit covers the whole request, so a file of
        // exactly 128 MiB cannot fit with its multipart framing.
        try resize(fileURL, to: 128 * Self.mebibyte)
        store.clearBanner()
        await store.loadFile(fileURL)
        uploads = await client.uploadCount
        XCTAssertEqual(uploads, 0)
        XCTAssertEqual(
            store.bannerMessage,
            "Selected file is too large for the 128 MiB upload limit: oversize-binary"
        )

        // A file that fits is still sent.
        try resize(fileURL, to: 127 * Self.mebibyte)
        store.clearBanner()
        await store.loadFile(fileURL)
        uploads = await client.uploadCount
        XCTAssertEqual(uploads, 1)
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(store.loadedImage?.imageId, "fixture")
    }

    /// MAC-D22: a jump to a row the listing already shows selects that row.
    /// It sends no request and keeps the rows before the target.
    @MainActor
    func testInListingJumpSelectsLocally() async throws {
        let client = ListingClient()
        let store = WorkbenchStore(client: client, loadedImage: listingSampleImage())
        try await store.runDisassembly()
        XCTAssertEqual(store.visibleInstructions.map(\.address), [0x1000004b0, 0x1000004b4, 0x1000004b8])
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000004b0)
        let reveals = store.selectionRevealRequest

        await store.jump(to: 0x1000004b8)
        XCTAssertEqual(store.selectionRevealRequest, reveals + 1, "the table must show the row")

        var requests = await client.disassemblyRequests
        XCTAssertEqual(requests.count, 1, "a listed address needs no decode")
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000004b8)
        XCTAssertEqual(store.disassembly?.target, "__TEXT:__text", "the listing stays")
        XCTAssertEqual(store.disassembly?.instructionCount, 3)
        XCTAssertEqual(store.targetKind, .section, "the controls still match the listing")
        XCTAssertFalse(store.disassemblyNeedsRefresh)
        XCTAssertEqual(store.backAddressRoutes, [0x1000004b0])
        XCTAssertEqual(store.recentAddressRoutes, [0x1000004b8, 0x1000004b0])

        // A filter that hides the target row is cleared, so the row shows.
        store.instructionFilterText = "ldr"
        XCTAssertEqual(store.visibleInstructions.map(\.address), [0x1000004b8])
        await store.jump(to: 0x1000004b4)
        requests = await client.disassemblyRequests
        XCTAssertEqual(requests.count, 1)
        XCTAssertEqual(store.instructionFilterText, "")
        XCTAssertEqual(store.selectedInstruction?.address, 0x1000004b4)
        XCTAssertEqual(store.backAddressRoutes, [0x1000004b8, 0x1000004b0])

        // An address outside the listing is decoded as before.
        await store.jump(to: 0x100000600)
        requests = await client.disassemblyRequests
        XCTAssertEqual(requests.count, 2)
        XCTAssertEqual(requests.last?.target.kind, .address)
        XCTAssertEqual(requests.last?.target.value, "0x100000600")
        XCTAssertEqual(store.disassembly?.target, "0x100000600")
        XCTAssertEqual(store.backAddressRoutes, [0x1000004b4, 0x1000004b8, 0x1000004b0])
    }

    /// A jump to a listed address made while a decode runs must not be
    /// overtaken by that decode: the newest navigation wins.
    @MainActor
    func testInListingJumpDuringDecodeWins() async throws {
        let client = ListingClient(holding: ["0x100000600"])
        let store = WorkbenchStore(client: client, loadedImage: listingSampleImage())
        try await store.runDisassembly()

        let slowJump = Task { await store.jump(to: 0x100000600) }
        while await !client.isHolding("0x100000600") {
            await Task.yield()
        }
        await store.jump(to: 0x1000004b8)
        await client.release("0x100000600")
        await slowJump.value

        XCTAssertEqual(store.disassembly?.target, "0x1000004b8", "the older decode must not land")
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000004b8)
        XCTAssertEqual(store.targetKind, .address)
        XCTAssertEqual(store.addressText, AddressValue(0x1000004b8).requestString)
        XCTAssertFalse(store.disassemblyNeedsRefresh, "controls must match the listing")
    }

    /// MAC-D11: the store publishes for many reasons. Only a new selection
    /// or new rows may scroll the table to the selected row.
    func testShouldScrollOnlyOnSelectionChange() {
        XCTAssertFalse(
            InstructionTableScroll.shouldScrollToSelection(
                previousSelection: 0x1000004b0,
                selection: 0x1000004b0,
                rowsChanged: false
            ),
            "an unrelated update must leave the scroll position alone"
        )
        XCTAssertTrue(
            InstructionTableScroll.shouldScrollToSelection(
                previousSelection: 0x1000004b0,
                selection: 0x1000004b4,
                rowsChanged: false
            )
        )
        XCTAssertTrue(
            InstructionTableScroll.shouldScrollToSelection(
                previousSelection: nil,
                selection: 0x1000004b0,
                rowsChanged: false
            )
        )
        XCTAssertTrue(
            InstructionTableScroll.shouldScrollToSelection(
                previousSelection: 0x1000004b0,
                selection: 0x1000004b0,
                rowsChanged: true
            ),
            "new rows show the selection again"
        )
        XCTAssertFalse(
            InstructionTableScroll.shouldScrollToSelection(
                previousSelection: 0x1000004b0,
                selection: nil,
                rowsChanged: true
            ),
            "there is no row to scroll to"
        )
        XCTAssertTrue(
            InstructionTableScroll.shouldScrollToSelection(
                previousSelection: 0x1000004b0,
                selection: 0x1000004b0,
                rowsChanged: false,
                revealRequested: true
            ),
            "a jump to the selected row brings it back into view"
        )
    }

    /// MAC-D24: this test is synchronous and not on the main actor. It
    /// compiles only while the file checks are free of the main actor, so
    /// the store can run them on another thread.
    func testValidatorIsNonisolated() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }

        XCTAssertEqual(
            LocalFileValidator.message(for: directory.appendingPathComponent("missing-binary")),
            "Selected file does not exist: missing-binary"
        )
        XCTAssertEqual(
            LocalFileValidator.message(for: directory),
            "Choose a Mach-O or ELF file, not a folder: \(directory.lastPathComponent)"
        )

        let emptyFile = directory.appendingPathComponent("empty-binary")
        try Data().write(to: emptyFile)
        XCTAssertEqual(LocalFileValidator.message(for: emptyFile), "Selected file is empty: empty-binary")

        let textFile = directory.appendingPathComponent("notes.txt")
        try Data("not a Mach-O".utf8).write(to: textFile)
        XCTAssertEqual(
            LocalFileValidator.message(for: textFile),
            "Selected file is not a Mach-O, universal or ELF64 binary: notes.txt"
        )

        let binary = directory.appendingPathComponent("fixture-binary")
        try Data([0xCF, 0xFA, 0xED, 0xFE]).write(to: binary)
        XCTAssertNil(LocalFileValidator.message(for: binary))
        // The server limit covers the whole request, so the file limit
        // leaves room for the multipart framing.
        XCTAssertEqual(LocalFileValidator.maxUploadBytes, 128 * 1024 * 1024)
        XCTAssertEqual(LocalFileValidator.maxFileBytes, 128 * 1024 * 1024 - 64 * 1024)
    }

    private func resize(_ fileURL: URL, to size: UInt64) throws {
        let handle = try FileHandle(forWritingTo: fileURL)
        defer { try? handle.close() }
        try handle.truncate(atOffset: size)
    }
}

private func listingSampleImage() -> ImageUploadResponse {
    ImageUploadResponse(
        imageId: "fixture",
        fileName: "semantic-switch",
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

/// Answers a section request with three instructions and an address
/// request with one `ret` at that address. An upload never reads the
/// file. The payloads go through the real `JSONDecoder`.
private actor ListingClient: WorkbenchAPIClient {
    private(set) var uploadCount = 0
    private(set) var disassemblyRequests: [DisasmAPIRequest] = []
    /// Targets whose decode waits until `release`.
    private var held: Set<String>
    private var waiting: Set<String> = []

    init(holding targets: Set<String> = []) {
        held = targets
    }

    func isHolding(_ target: String) -> Bool {
        waiting.contains(target)
    }

    func release(_ target: String) {
        held.remove(target)
    }

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        uploadCount += 1
        return listingSampleImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        disassemblyRequests.append(payload)
        let target = payload.target.value
        if held.contains(target) {
            waiting.insert(target)
            while held.contains(target) {
                try await Task.sleep(nanoseconds: 1_000_000)
            }
            waiting.remove(target)
        }
        let json: String
        if payload.target.kind == .address,
           let address = AddressValue(text: payload.target.value)?.rawValue {
            json = """
            {
              "target": "\(payload.target.value)",
              "start_address": \(address),
              "end_address": \(address + 4),
              "instruction_count": 1,
              "stop_reason": "limit",
              "instructions": [
                {
                  "address": \(address),
                  "opcode": 3596551104,
                  "mnemonic": "ret",
                  "rendered": "ret",
                  "references": []
                }
              ]
            }
            """
        } else {
            json = """
            {
              "target": "\(payload.target.value)",
              "start_address": 4294968496,
              "end_address": 4294968508,
              "instruction_count": 3,
              "stop_reason": "limit",
              "instructions": [
                {
                  "address": 4294968496,
                  "opcode": 3573751839,
                  "mnemonic": "nop",
                  "rendered": "nop",
                  "references": []
                },
                {
                  "address": 4294968500,
                  "opcode": 2852127712,
                  "mnemonic": "mov",
                  "rendered": "mov x0, x1",
                  "references": []
                },
                {
                  "address": 4294968504,
                  "opcode": 1476395040,
                  "mnemonic": "ldr",
                  "rendered": "ldr x0, 0x100004010",
                  "references": [{"type": "data", "target": 4294983696}]
                }
              ]
            }
            """
        }
        return try JSONDecoder().decode(DisassemblyResponse.self, from: Data(json.utf8))
    }
}

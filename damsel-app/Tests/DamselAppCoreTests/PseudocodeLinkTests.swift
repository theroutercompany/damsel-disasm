import Foundation
import XCTest
@testable import DamselAppCore

/// The listing beside the pseudocode, with the selection linked both
/// ways (MAC-F07).
final class PseudocodeLinkTests: XCTestCase {
    // MARK: - Instruction to lines

    func testSelectedAddressMarksEachLineThatNamesIt() {
        let lines = linkSampleLines()

        XCTAssertEqual(PseudocodeLink.highlightedLines(for: 0x1000004b4, in: lines), [1])
        XCTAssertEqual(PseudocodeLink.highlightedLines(for: 0x1000004b8, in: lines), [2])
        XCTAssertEqual(
            PseudocodeLink.highlightedLines(for: 0x1000004bc, in: lines),
            [2, 3],
            "an address in two lines marks both"
        )
        XCTAssertEqual(PseudocodeLink.highlightedLines(for: 0x100000600, in: lines), [4])
    }

    func testNoLineIsMarkedWhenNoneNamesTheAddress() {
        let lines = linkSampleLines()

        XCTAssertEqual(PseudocodeLink.highlightedLines(for: 0x1000004b0, in: lines), [])
        XCTAssertEqual(PseudocodeLink.highlightedLines(for: nil, in: lines), [], "no selection")
        XCTAssertEqual(PseudocodeLink.highlightedLines(for: 0x1000004b4, in: []), [])
        // A line without addresses matches no address, also not zero.
        XCTAssertEqual(PseudocodeLink.highlightedLines(for: 0, in: lines), [])
    }

    func testAddressesCompareAsNumbers() {
        let lines = [
            PseudocodeLine(text: "a();", addresses: ["0x1000004B4"]),
            PseudocodeLine(text: "b();", addresses: [" 0X1000004b4 "]),
            PseudocodeLine(text: "c();", addresses: ["1000004b4"]),
            PseudocodeLine(text: "d();", addresses: ["not an address", ""]),
        ]

        XCTAssertEqual(PseudocodeLink.highlightedLines(for: 0x1000004b4, in: lines), [0, 1, 2])
        XCTAssertEqual(PseudocodeLink.address("0x10"), 16)
        XCTAssertEqual(PseudocodeLink.address("10"), 16)
        XCTAssertNil(PseudocodeLink.address("0x"))
        XCTAssertNil(PseudocodeLink.address(""))
        XCTAssertNil(PseudocodeLink.address("main"))
    }

    // MARK: - Line to instruction

    func testFirstSourceAddressOfALine() {
        let lines = linkSampleLines()

        XCTAssertNil(PseudocodeLink.firstSourceAddress(of: lines[0]), "a line without addresses")
        XCTAssertEqual(PseudocodeLink.firstSourceAddress(of: lines[1]), 0x1000004b4)
        XCTAssertEqual(PseudocodeLink.firstSourceAddress(of: lines[2]), 0x1000004b8, "the first of two")
        XCTAssertEqual(
            PseudocodeLink.firstSourceAddress(of: PseudocodeLine(text: "x", addresses: ["?", "0x1000004bc"])),
            0x1000004bc,
            "the first address that can be read"
        )
        XCTAssertNil(PseudocodeLink.firstSourceAddress(of: PseudocodeLine(text: "x", addresses: ["?"])))
    }

    func testInstructionRowForAnAddress() throws {
        let rows = try linkSampleRows()

        XCTAssertEqual(PseudocodeLink.instructionRow(for: 0x1000004b0, in: rows), 0)
        XCTAssertEqual(PseudocodeLink.instructionRow(for: 0x1000004bc, in: rows), 3)
        XCTAssertEqual(PseudocodeLink.instructionRow(for: 0x1000004c0, in: rows), 4)
        XCTAssertNil(PseudocodeLink.instructionRow(for: 0x100000600, in: rows), "outside the listing")
        XCTAssertNil(PseudocodeLink.instructionRow(for: 0x1000004b2, in: rows), "inside an instruction")
        XCTAssertNil(PseudocodeLink.instructionRow(for: 0x1000004b0, in: []))
    }

    // MARK: - The store

    /// A click on a line selects the instruction at its first address and
    /// asks the table to show it. It sends no request, keeps the surface
    /// and is not a Back entry.
    @MainActor
    func testClickOnALineSelectsItsFirstInstruction() async throws {
        let client = LinkClient()
        let store = WorkbenchStore(client: client, loadedImage: linkSampleImage())
        try await store.runDisassembly()
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000004b0)
        let lines = linkSampleLines()
        let reveals = store.selectionRevealRequest

        let selected = await store.selectPseudocodeLine(lines[2])

        XCTAssertTrue(selected)
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000004b8)
        XCTAssertEqual(store.selectionRevealRequest, reveals + 1, "the table must show the row")
        XCTAssertEqual(store.backAddressRoutes, [], "a click on a line of the same listing is not a Back entry")
        XCTAssertEqual(store.surfaceMode, .disassembly)
        let requests = await client.disassemblyRequests
        XCTAssertEqual(requests.count, 1, "a listed address needs no decode")
    }

    @MainActor
    func testClickOnALineWithoutAddressesChangesNothing() async throws {
        let client = LinkClient()
        let store = WorkbenchStore(client: client, loadedImage: linkSampleImage())
        try await store.runDisassembly()
        let reveals = store.selectionRevealRequest

        let selected = await store.selectPseudocodeLine(linkSampleLines()[0])

        XCTAssertFalse(selected)
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000004b0)
        XCTAssertEqual(store.selectionRevealRequest, reveals)
        let requests = await client.disassemblyRequests
        XCTAssertEqual(requests.count, 1)
    }

    /// A filter that hides the instruction is cleared, so the row shows.
    @MainActor
    func testClickOnALineClearsAFilterThatHidesTheInstruction() async throws {
        let store = WorkbenchStore(client: LinkClient(), loadedImage: linkSampleImage())
        try await store.runDisassembly()
        store.instructionFilterText = "mov"
        XCTAssertEqual(store.visibleInstructions.map(\.address), [0x1000004b4, 0x1000004bc])

        let selected = await store.selectPseudocodeLine(linkSampleLines()[2])

        XCTAssertTrue(selected)
        XCTAssertEqual(store.instructionFilterText, "")
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000004b8)
        XCTAssertEqual(store.backAddressRoutes, [])
    }

    /// An address outside the listing takes the jump path: it is decoded
    /// and the place the jump left becomes the Back entry.
    @MainActor
    func testClickOnALineOutsideTheListingJumps() async throws {
        let client = LinkClient()
        let store = WorkbenchStore(client: client, loadedImage: linkSampleImage())
        try await store.runDisassembly()

        let selected = await store.selectPseudocodeLine(linkSampleLines()[4])

        XCTAssertTrue(selected)
        let requests = await client.disassemblyRequests
        XCTAssertEqual(requests.count, 2)
        XCTAssertEqual(requests.last?.target.kind, .address)
        XCTAssertEqual(requests.last?.target.value, "0x100000600")
        XCTAssertEqual(store.backAddressRoutes, [0x1000004b0])
        XCTAssertEqual(store.surfaceMode, .disassembly)
    }

    /// The selected instruction marks the lines that name its address.
    @MainActor
    func testSelectedInstructionMarksItsLines() async throws {
        let store = WorkbenchStore(client: LinkClient(), loadedImage: linkSampleImage())
        try await store.runDisassembly()
        let rows = try XCTUnwrap(store.disassembly).instructions
        XCTAssertEqual(store.highlightedPseudocodeLines, [], "no pseudocode yet")

        await store.loadPseudocode()
        XCTAssertEqual(store.pseudocode?.lines.count, 7)
        XCTAssertEqual(store.highlightedPseudocodeLines, [], "no line names the first instruction")

        store.selectInstruction(rows[3])
        XCTAssertEqual(store.highlightedPseudocodeLines, [2, 3])

        store.selectInstruction(rows[1])
        XCTAssertEqual(store.highlightedPseudocodeLines, [1])

        store.selectInstruction(rows[0])
        XCTAssertEqual(store.highlightedPseudocodeLines, [])
    }

    // MARK: - The split

    @MainActor
    func testSplitIsOffAtFirstAndPersists() {
        let (defaults, suiteName) = makeDefaults()
        defer { defaults.removePersistentDomain(forName: suiteName) }

        let first = WorkbenchStore(client: LinkClient(), loadedImage: linkSampleImage(), defaults: defaults)
        XCTAssertFalse(first.showsPseudocodeBesideListing)
        first.togglePseudocodeSplit()
        XCTAssertTrue(first.showsPseudocodeBesideListing)

        let second = WorkbenchStore(client: LinkClient(), loadedImage: linkSampleImage(), defaults: defaults)
        XCTAssertTrue(second.showsPseudocodeBesideListing)
        second.togglePseudocodeSplit()

        let third = WorkbenchStore(client: LinkClient(), loadedImage: linkSampleImage(), defaults: defaults)
        XCTAssertFalse(third.showsPseudocodeBesideListing)
    }

    /// The split belongs to the Disassembly surface: turning it on shows
    /// that surface, turning it off leaves the surface alone.
    @MainActor
    func testTurningTheSplitOnShowsTheDisassemblySurface() {
        let store = WorkbenchStore(client: LinkClient(), loadedImage: linkSampleImage())
        XCTAssertFalse(store.isPseudocodeSplitVisible)

        store.showSurface(.hex)
        store.togglePseudocodeSplit()
        XCTAssertTrue(store.showsPseudocodeBesideListing)
        XCTAssertEqual(store.surfaceMode, .disassembly)
        XCTAssertTrue(store.isPseudocodeSplitVisible)

        store.showSurface(.graph)
        XCTAssertFalse(store.isPseudocodeSplitVisible, "another surface hides the split")
        store.togglePseudocodeSplit()
        XCTAssertFalse(store.showsPseudocodeBesideListing)
        XCTAssertEqual(store.surfaceMode, .graph)
    }

    /// The split decompiles once when it shows without pseudocode. A
    /// change of the selection sends no request.
    @MainActor
    func testSplitLoadsPseudocodeOnceWhenShown() async throws {
        let client = LinkClient()
        let store = WorkbenchStore(client: client, loadedImage: linkSampleImage())
        try await store.runDisassembly()
        let rows = try XCTUnwrap(store.disassembly).instructions

        await store.loadPseudocodeForSplitIfNeeded()
        var decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.count, 0, "the split is off")

        store.togglePseudocodeSplit()
        await store.loadPseudocodeForSplitIfNeeded()
        decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.count, 1)
        XCTAssertEqual(decompiles.last?.target.value, "0x1000004b0")
        XCTAssertEqual(store.pseudocode?.lines.count, 7)

        store.selectInstruction(rows[3])
        await store.loadPseudocodeForSplitIfNeeded()
        decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.count, 1, "pseudocode is loaded already")
    }

    /// Another listing brings its own pseudocode. A hidden split sends
    /// no request.
    @MainActor
    func testSplitReloadsPseudocodeForAnotherListing() async throws {
        let client = LinkClient()
        let store = WorkbenchStore(client: client, loadedImage: linkSampleImage())
        try await store.runDisassembly()
        store.togglePseudocodeSplit()
        await store.loadPseudocodeForSplitIfNeeded()

        await store.jump(to: 0x100000600)
        XCTAssertEqual(store.disassembly?.target, "0x100000600")
        await store.reloadPseudocodeForSplit()
        var decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.count, 2)
        XCTAssertEqual(decompiles.last?.target.kind, .address)
        XCTAssertEqual(decompiles.last?.target.value, "0x100000600")

        store.togglePseudocodeSplit()
        await store.reloadPseudocodeForSplit()
        decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.count, 2, "the split is hidden")
    }

    /// Without a function target the split shows its empty state and
    /// raises no message.
    @MainActor
    func testSplitWithoutATargetSendsNoRequest() async {
        let client = LinkClient()
        let store = WorkbenchStore(client: client, loadedImage: linkSampleImage())
        store.togglePseudocodeSplit()

        await store.loadPseudocodeForSplitIfNeeded()

        let decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.count, 0)
        XCTAssertNil(store.bannerMessage)
        XCTAssertNil(store.pseudocode)
    }

    // MARK: - The command

    @MainActor
    func testSplitCommand() {
        let descriptor = DamselCommandRegistry.descriptor(for: .togglePseudocodeSplit)
        XCTAssertEqual(descriptor.title, "Pseudocode Beside Disassembly")
        XCTAssertEqual(descriptor.menuPath, ["View"])
        XCTAssertEqual(descriptor.shortcut, DamselCommandShortcut("2", modifiers: [.command, .option]))
        XCTAssertEqual(descriptor.shortcut?.displayText, "Opt-Cmd-2")
        XCTAssertNil(WorkbenchStore.surfaceMode(for: .togglePseudocodeSplit), "it is not a surface")

        // No image is loaded: the command is available like the surfaces.
        let store = WorkbenchStore(client: LinkClient())
        XCTAssertEqual(store.commandAvailability(for: .togglePseudocodeSplit), .enabled)
    }

    /// The palette finds the command by its words, and the short test
    /// queries of the other commands do not find it.
    func testSplitCommandInThePalette() {
        let alwaysEnabled: (DamselCommandID) -> DamselCommandAvailability = { _ in .enabled }

        XCTAssertEqual(
            DamselCommandPalette.results(matching: "beside", availability: alwaysEnabled).map(\.id),
            [.togglePseudocodeSplit]
        )
        XCTAssertTrue(
            DamselCommandPalette.results(matching: "split", availability: alwaysEnabled)
                .map(\.id)
                .contains(.togglePseudocodeSplit)
        )
        for query in ["diag", "app show", "copy", "back", "route", "in", "loop"] {
            XCTAssertFalse(
                DamselCommandPalette.results(matching: query, availability: alwaysEnabled)
                    .map(\.id)
                    .contains(.togglePseudocodeSplit),
                query
            )
        }
    }

    // MARK: - Fixtures

    private func makeDefaults() -> (UserDefaults, String) {
        let suiteName = "damsel.tests.pseudocode-link.\(UUID().uuidString)"
        guard let defaults = UserDefaults(suiteName: suiteName) else {
            preconditionFailure("A test defaults database must open")
        }
        return (defaults, suiteName)
    }

    private func linkSampleRows() throws -> [InstructionRow] {
        try JSONDecoder().decode([InstructionRow].self, from: Data(linkSampleInstructionsJSON.utf8))
    }
}

/// Seven lines. Lines 0 and 6 have no address, lines 2 and 3 share
/// 0x1000004bc, line 4 names an address outside the sample listing.
private func linkSampleLines() -> [PseudocodeLine] {
    [
        PseudocodeLine(text: "fn _main() {", addresses: []),
        PseudocodeLine(text: "    x0 = x1;", addresses: ["0x1000004b4"]),
        PseudocodeLine(text: "    x0 = *0x100004010;", addresses: ["0x1000004b8", "0x1000004bc"]),
        PseudocodeLine(text: "    x2 = x3;", addresses: ["0x1000004bc"]),
        PseudocodeLine(text: "    _far();", addresses: ["0x100000600"]),
        PseudocodeLine(text: "    return;", addresses: ["0x1000004c0"]),
        PseudocodeLine(text: "}", addresses: []),
    ]
}

/// Five rows at 0x1000004b0, 0x1000004b4, 0x1000004b8, 0x1000004bc and
/// 0x1000004c0. `mov` is in rows 1 and 3.
private let linkSampleInstructionsJSON = """
[
  {
    "address": 4294968496, "opcode": 3573751839, "mnemonic": "nop",
    "rendered": "nop", "references": []
  },
  {
    "address": 4294968500, "opcode": 2852127712, "mnemonic": "mov",
    "rendered": "mov x0, x1", "references": []
  },
  {
    "address": 4294968504, "opcode": 1476395040, "mnemonic": "ldr",
    "rendered": "ldr x0, 0x100004010",
    "references": [{"type": "data", "target": 4294983696}]
  },
  {
    "address": 4294968508, "opcode": 2852324322, "mnemonic": "mov",
    "rendered": "mov x2, x3", "references": []
  },
  {
    "address": 4294968512, "opcode": 3596551104, "mnemonic": "ret",
    "rendered": "ret", "references": []
  }
]
"""

private func linkSampleImage() -> ImageUploadResponse {
    ImageUploadResponse(
        imageId: "fixture",
        fileName: "link-sample",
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

/// Answers every decode with the five sample rows and every decompile
/// with the seven sample lines, and keeps the requests.
private actor LinkClient: WorkbenchAPIClient {
    private(set) var disassemblyRequests: [DisasmAPIRequest] = []
    private(set) var decompileRequests: [DisasmAPIRequest] = []

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        linkSampleImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        disassemblyRequests.append(payload)
        let json = """
        {
          "target": "\(payload.target.value)",
          "start_address": 4294968496,
          "end_address": 4294968516,
          "instruction_count": 5,
          "stop_reason": "limit",
          "instructions": \(linkSampleInstructionsJSON)
        }
        """
        return try JSONDecoder().decode(DisassemblyResponse.self, from: Data(json.utf8))
    }

    func decompile(imageId: String, request payload: DisasmAPIRequest) async throws -> PseudocodeResponse {
        decompileRequests.append(payload)
        return PseudocodeResponse(function: "_main", unknownCount: 0, lines: linkSampleLines())
    }
}

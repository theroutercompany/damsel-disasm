import XCTest
@testable import DamselAppCore

/// Navigation in the instruction listing: follow a target (MAC-F04), the
/// Back and Forward stacks (MAC-F05), surface commands (MAC-F06) and
/// Show in Hex (MAC-F28).
final class MacNavigationTests: XCTestCase {
    private static let listingStart: UInt64 = 0x1000004b0
    private static let branchTarget: UInt64 = 0x1000004b8
    private static let callTarget: UInt64 = 0x100000600
    private static let dataTarget: UInt64 = 0x100004010

    @MainActor
    func testFollowTarget() async throws {
        let client = NavigationClient()
        let store = WorkbenchStore(client: client, loadedImage: navigationSampleImage())
        try await store.runDisassembly()

        let rows = store.visibleInstructions
        XCTAssertEqual(rows.count, 4)
        XCTAssertEqual(rows[0].followTargetAddress, Self.branchTarget)
        XCTAssertEqual(rows[1].followTargetAddress, Self.callTarget)
        XCTAssertEqual(rows[2].followTargetAddress, Self.dataTarget)
        XCTAssertNil(rows[3].followTargetAddress, "ret has no target")

        // A target inside the listing is selected without a request.
        let followedBranch = await store.followTarget(of: rows[0])
        XCTAssertTrue(followedBranch)
        XCTAssertEqual(store.selectedInstructionAddress, Self.branchTarget)
        XCTAssertEqual(store.backAddressRoutes, [Self.listingStart])
        var requests = await client.disassemblyRequests
        XCTAssertEqual(requests.count, 1, "an in-listing target needs no decode")

        // An instruction without a target changes nothing.
        let followedReturn = await store.followTarget(of: rows[3])
        XCTAssertFalse(followedReturn)
        XCTAssertEqual(store.selectedInstructionAddress, Self.branchTarget)
        XCTAssertEqual(store.backAddressRoutes, [Self.listingStart])

        // A target outside the listing is decoded, and the followed
        // instruction becomes the Back entry.
        let followedCall = await store.followTarget(of: rows[1])
        XCTAssertTrue(followedCall)
        requests = await client.disassemblyRequests
        XCTAssertEqual(requests.count, 2)
        XCTAssertEqual(requests.last?.target.kind, .address)
        XCTAssertEqual(requests.last?.target.value, "0x100000600")
        XCTAssertEqual(store.disassembly?.target, "0x100000600")
        XCTAssertEqual(store.selectedInstructionAddress, Self.callTarget)
        XCTAssertEqual(store.backAddressRoutes, [0x1000004b4, Self.listingStart])

        await store.navigateBack()
        requests = await client.disassemblyRequests
        XCTAssertEqual(requests.last?.target.value, "0x1000004b4")
        XCTAssertEqual(store.backAddressRoutes, [Self.listingStart])
        XCTAssertEqual(store.forwardAddressRoutes, [Self.callTarget])
    }

    @MainActor
    func testFollowTargetClearsFilterThatHidesTheTarget() async throws {
        let client = NavigationClient()
        let store = WorkbenchStore(client: client, loadedImage: navigationSampleImage())
        try await store.runDisassembly()

        store.instructionFilterText = "branch"
        let visible = store.visibleInstructions
        XCTAssertEqual(visible.map(\.address), [Self.listingStart])

        let followed = await store.followTarget(of: visible[0])
        XCTAssertTrue(followed)
        XCTAssertEqual(store.instructionFilterText, "", "the target row must be visible")
        XCTAssertEqual(store.selectedInstructionAddress, Self.branchTarget)
        XCTAssertEqual(store.selectedInstruction?.address, Self.branchTarget)
    }

    @MainActor
    func testFollowTargetCommandAvailability() async throws {
        let client = NavigationClient()
        let store = WorkbenchStore(client: client, loadedImage: navigationSampleImage())
        XCTAssertEqual(
            store.commandAvailability(for: .followTarget),
            .disabled("Select an instruction first.")
        )

        try await store.runDisassembly()
        XCTAssertEqual(store.commandAvailability(for: .followTarget), .enabled)

        let rows = store.visibleInstructions
        XCTAssertTrue(store.selectInstruction(rows[3]))
        XCTAssertEqual(
            store.commandAvailability(for: .followTarget),
            .disabled("The selected instruction has no branch, call or data target.")
        )

        XCTAssertTrue(store.selectInstruction(rows[0]))
        let followed = await store.followSelectedTarget()
        XCTAssertTrue(followed)
        XCTAssertEqual(store.selectedInstructionAddress, Self.branchTarget)

        let descriptor = DamselCommandRegistry.descriptor(for: .followTarget)
        XCTAssertEqual(descriptor.title, "Follow Target")
        XCTAssertEqual(descriptor.menuPath, ["Navigate"])
        XCTAssertNil(descriptor.shortcut, "plain Return belongs to the listing, not to a menu item")
    }

    @MainActor
    func testStackMenuModel() async throws {
        let client = NavigationClient()
        let store = WorkbenchStore(client: client, loadedImage: navigationSampleImage())
        try await store.runDisassembly()
        XCTAssertEqual(store.backStackEntries, [])
        XCTAssertEqual(store.forwardStackEntries, [])

        let first: UInt64 = 0x100000600
        let second: UInt64 = 0x100000700
        let third: UInt64 = 0x100000800
        await store.jump(to: first)
        await store.jump(to: second)
        await store.jump(to: third)

        // Nearest entry first, each with its address as the title.
        XCTAssertEqual(
            store.backStackEntries,
            [
                NavigationStackEntry(index: 0, address: second, title: "0x100000700"),
                NavigationStackEntry(index: 1, address: first, title: "0x100000600"),
                NavigationStackEntry(index: 2, address: Self.listingStart, title: "0x1000004b0"),
            ]
        )
        XCTAssertEqual(store.forwardStackEntries, [])

        // An index outside the stack does nothing.
        var requests = await client.disassemblyRequests
        let requestCount = requests.count
        await store.navigateBack(toStackIndex: 9)
        await store.navigateForward(toStackIndex: 0)
        requests = await client.disassemblyRequests
        XCTAssertEqual(requests.count, requestCount)
        XCTAssertEqual(store.backAddressRoutes, [second, first, Self.listingStart])

        // Choosing the third Back entry moves there in one decode. The
        // skipped entries and the old position become Forward entries,
        // nearest first.
        await store.navigateBack(toStackIndex: 2)
        requests = await client.disassemblyRequests
        XCTAssertEqual(requests.count, requestCount + 1)
        XCTAssertEqual(requests.last?.target.value, "0x1000004b0")
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertEqual(store.forwardAddressRoutes, [first, second, third])
        XCTAssertEqual(store.forwardStackEntries.map(\.address), [first, second, third])
        XCTAssertEqual(store.forwardStackEntries.map(\.index), [0, 1, 2])

        await store.navigateForward(toStackIndex: 1)
        requests = await client.disassemblyRequests
        XCTAssertEqual(requests.count, requestCount + 2)
        XCTAssertEqual(requests.last?.target.value, "0x100000700")
        XCTAssertEqual(store.backAddressRoutes, [first, Self.listingStart])
        XCTAssertEqual(store.forwardAddressRoutes, [third])
    }

    func testNavigationGestures() {
        // Mouse buttons 4 and 5 report button numbers 3 and 4.
        XCTAssertEqual(NavigationGesture.direction(forMouseButton: 3), .back)
        XCTAssertEqual(NavigationGesture.direction(forMouseButton: 4), .forward)
        XCTAssertNil(NavigationGesture.direction(forMouseButton: 0))
        XCTAssertNil(NavigationGesture.direction(forMouseButton: 1))
        XCTAssertNil(NavigationGesture.direction(forMouseButton: 2))
        XCTAssertNil(NavigationGesture.direction(forMouseButton: 5))

        // A swipe event reports a positive horizontal delta for Back.
        XCTAssertEqual(NavigationGesture.direction(forSwipeDeltaX: 1), .back)
        XCTAssertEqual(NavigationGesture.direction(forSwipeDeltaX: -1), .forward)
        XCTAssertNil(NavigationGesture.direction(forSwipeDeltaX: 0))
    }

    @MainActor
    func testSurfaceShortcuts() {
        let expected: [(DamselCommandID, String, String, WorkbenchStore.SurfaceMode)] = [
            (.showDisassembly, "Show Disassembly", "1", .disassembly),
            (.showPseudocode, "Show Pseudocode", "2", .pseudocode),
            (.showGraph, "Show Graph", "3", .graph),
            (.showHex, "Show Hex", "4", .hex),
        ]
        // No image is loaded: the surface commands are always available.
        let store = WorkbenchStore(client: NavigationClient())

        for (commandID, title, key, mode) in expected {
            let descriptor = DamselCommandRegistry.descriptor(for: commandID)
            XCTAssertEqual(descriptor.title, title)
            XCTAssertEqual(descriptor.menuPath, ["View"])
            XCTAssertEqual(descriptor.shortcut, DamselCommandShortcut(key))
            XCTAssertEqual(WorkbenchStore.surfaceMode(for: commandID), mode)
            XCTAssertEqual(store.commandAvailability(for: commandID), .enabled)

            store.showSurface(mode)
            XCTAssertEqual(store.surfaceMode, mode)
        }
        XCTAssertNil(WorkbenchStore.surfaceMode(for: .openBinary))
        XCTAssertNil(WorkbenchStore.surfaceMode(for: .showInHex))

        // Every surface has exactly one command.
        let mapped = DamselCommandID.allCases.compactMap { WorkbenchStore.surfaceMode(for: $0) }
        XCTAssertEqual(mapped.count, WorkbenchStore.SurfaceMode.allCases.count)
        XCTAssertEqual(Set(mapped), Set(WorkbenchStore.SurfaceMode.allCases))
    }

    @MainActor
    func testShowInHex() async throws {
        let client = NavigationClient()
        let store = WorkbenchStore(client: client, loadedImage: navigationSampleImage())
        XCTAssertEqual(
            store.commandAvailability(for: .showInHex),
            .disabled("Select an instruction first.")
        )

        try await store.runDisassembly()
        XCTAssertEqual(store.commandAvailability(for: .showInHex), .enabled)
        XCTAssertNil(store.hexHighlight)
        let rows = store.visibleInstructions

        // The instruction's bytes run up to the next instruction.
        await store.showInHex(rows[1])
        XCTAssertEqual(store.surfaceMode, .hex)
        XCTAssertEqual(store.hexAddressText, "0x1000004b4")
        var hexRequests = await client.hexRequests
        XCTAssertEqual(hexRequests.count, 1)
        XCTAssertEqual(hexRequests.last?.address, "0x1000004b4")
        XCTAssertEqual(store.hexHighlight, 0x1000004b4..<0x1000004b8)
        guard let firstRow = store.hexData?.rows.first else {
            return XCTFail("Expected hex rows.")
        }
        XCTAssertEqual(store.hexHighlightIndexes(in: firstRow), 0..<4)

        // The marked bytes are found in any row that holds them.
        let rowHoldingBytes = try hexRow(at: "0x1000004b0")
        let rowAfter = try hexRow(at: "0x1000004c0")
        let rowBefore = try hexRow(at: "0x1000004a0")
        XCTAssertEqual(store.hexHighlightIndexes(in: rowHoldingBytes), 4..<8)
        XCTAssertNil(store.hexHighlightIndexes(in: rowAfter))
        XCTAssertNil(store.hexHighlightIndexes(in: rowBefore))

        // The last arm64 instruction of a listing is four bytes long.
        await store.showInHex(rows[3])
        XCTAssertEqual(store.hexHighlight, 0x1000004bc..<0x1000004c0)

        // The selected instruction is the one the command shows.
        store.showSurface(.disassembly)
        XCTAssertTrue(store.selectInstruction(rows[0]))
        await store.showSelectedInstructionInHex()
        XCTAssertEqual(store.surfaceMode, .hex)
        XCTAssertEqual(store.hexHighlight, 0x1000004b0..<0x1000004b4)

        // A reference target opens at its address. Its length is not
        // known, so no byte is marked.
        store.showSurface(.disassembly)
        let shownTarget = await store.showTargetInHex(of: rows[2])
        XCTAssertTrue(shownTarget)
        XCTAssertEqual(store.surfaceMode, .hex)
        XCTAssertEqual(store.hexAddressText, "0x100004010")
        hexRequests = await client.hexRequests
        XCTAssertEqual(hexRequests.last?.address, "0x100004010")
        XCTAssertNil(store.hexHighlight)

        let shownMissingTarget = await store.showTargetInHex(of: rows[3])
        XCTAssertFalse(shownMissingTarget)

        let descriptor = DamselCommandRegistry.descriptor(for: .showInHex)
        XCTAssertEqual(descriptor.title, "Show in Hex")
        XCTAssertEqual(descriptor.menuPath, ["Navigate"])
        XCTAssertEqual(descriptor.shortcut, DamselCommandShortcut("h", modifiers: [.command, .shift]))
    }

    private func hexRow(at address: String) throws -> HexRow {
        let bytes = Array(repeating: "\"00\"", count: 16).joined(separator: ",")
        let json = """
        {"address": "\(address)", "hex": [\(bytes)], "ascii": "................"}
        """
        return try JSONDecoder().decode(HexRow.self, from: Data(json.utf8))
    }
}

private func navigationSampleImage() -> ImageUploadResponse {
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

/// Answers a section request with four instructions (branch, call, data
/// load, return) and an address request with one `ret` at that address.
/// The payloads have the shape of the server's JSON and go through the
/// real `JSONDecoder`.
private actor NavigationClient: WorkbenchAPIClient {
    private(set) var disassemblyRequests: [DisasmAPIRequest] = []
    private(set) var hexRequests: [(address: String?, length: Int)] = []

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        navigationSampleImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        disassemblyRequests.append(payload)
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
              "end_address": 4294968512,
              "instruction_count": 4,
              "stop_reason": "limit",
              "instructions": [
                {
                  "address": 4294968496,
                  "opcode": 335544322,
                  "mnemonic": "b",
                  "rendered": "b 0x1000004b8",
                  "references": [{"type": "branch", "target": 4294968504}]
                },
                {
                  "address": 4294968500,
                  "opcode": 2483028051,
                  "mnemonic": "bl",
                  "rendered": "bl 0x100000600",
                  "references": [{"type": "call", "target": 4294968832}]
                },
                {
                  "address": 4294968504,
                  "opcode": 1476423104,
                  "mnemonic": "ldr",
                  "rendered": "ldr x0, 0x100004010",
                  "references": [
                    {"type": "indirect_call", "via": "x8"},
                    {"type": "page", "target": 4294983680},
                    {"type": "data", "target": 4294983696}
                  ]
                },
                {
                  "address": 4294968508,
                  "opcode": 3596551104,
                  "mnemonic": "ret",
                  "rendered": "ret",
                  "references": []
                }
              ]
            }
            """
        }
        return try JSONDecoder().decode(DisassemblyResponse.self, from: Data(json.utf8))
    }

    func hex(imageId: String, address: String?, length: Int) async throws -> HexResponse {
        hexRequests.append((address, length))
        let start = address ?? "0x1000004b0"
        let bytes = Array(repeating: "\"1f\"", count: 16).joined(separator: ",")
        let json = """
        {
          "address": "\(start)",
          "section": "__TEXT:__text",
          "length": 16,
          "rows": [
            {"address": "\(start)", "hex": [\(bytes)], "ascii": "................"}
          ]
        }
        """
        return try JSONDecoder().decode(HexResponse.self, from: Data(json.utf8))
    }
}

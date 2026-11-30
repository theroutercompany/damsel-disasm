import XCTest
@testable import DamselAppCore

/// MAC-D26: after a jump that does not complete, the address controls
/// match the listing on screen.
final class JumpStateTests: XCTestCase {
    @MainActor
    func testCancelledJumpRestoresControls() async throws {
        let client = HoldingJumpClient(holding: ["0x100000500"])
        let store = WorkbenchStore(client: client, loadedImage: jumpSampleImage())
        try await store.runDisassembly()
        XCTAssertFalse(store.disassemblyNeedsRefresh)

        let jump = Task { await store.jump(to: 0x100000500) }
        while await !client.isHolding("0x100000500") {
            await Task.yield()
        }
        XCTAssertEqual(store.targetKind, .address, "the jump owns the controls while it runs")

        store.cancelCurrentOperation()
        await client.release("0x100000500")
        await jump.value

        XCTAssertEqual(store.statusText, "Canceled")
        XCTAssertEqual(store.targetKind, .section)
        XCTAssertEqual(store.selectedSection, "__TEXT:__text")
        XCTAssertEqual(store.addressText, "")
        XCTAssertEqual(store.disassembly?.target, "__TEXT:__text")
        XCTAssertFalse(store.disassemblyNeedsRefresh, "controls must match the listing")
        XCTAssertEqual(store.backAddressRoutes, [], "a cancelled jump records no history")
    }

    @MainActor
    func testSupersededJumpKeepsControlsInSync() async throws {
        let client = HoldingJumpClient(holding: ["0x100000500"])
        let store = WorkbenchStore(client: client, loadedImage: jumpSampleImage())
        try await store.runDisassembly()

        let slowJump = Task { await store.jump(to: 0x100000500) }
        while await !client.isHolding("0x100000500") {
            await Task.yield()
        }
        await store.jump(to: 0x100000600)
        await client.release("0x100000500")
        await slowJump.value

        XCTAssertEqual(store.targetKind, .address)
        XCTAssertEqual(store.addressText, AddressValue(0x100000600).requestString)
        XCTAssertEqual(store.disassembly?.target, "0x100000600")
        XCTAssertFalse(store.disassemblyNeedsRefresh, "controls must match the listing")
    }
}

private func jumpSampleImage() -> ImageUploadResponse {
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

/// Answers disassembly requests with a listing named after the requested
/// target. A target in `holding` waits until `release`.
private actor HoldingJumpClient: WorkbenchAPIClient {
    private var held: Set<String>
    private var waiting: Set<String> = []

    init(holding targets: Set<String>) {
        held = targets
    }

    func isHolding(_ target: String) -> Bool {
        waiting.contains(target)
    }

    func release(_ target: String) {
        held.remove(target)
    }

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        jumpSampleImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        let target = payload.target.value
        if held.contains(target) {
            waiting.insert(target)
            while held.contains(target) {
                try await Task.sleep(nanoseconds: 1_000_000)
            }
            waiting.remove(target)
        }
        let json = """
        {
          "target": "\(target)",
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
}

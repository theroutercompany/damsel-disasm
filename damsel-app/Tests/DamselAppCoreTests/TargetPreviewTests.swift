import Foundation
import XCTest
@testable import DamselAppCore

/// The preview of a jump target in the Inspector (MAC-F17): its request,
/// its cache, and that it leaves selection and navigation alone.
final class TargetPreviewTests: XCTestCase {
    private static let target: UInt64 = 0x1_0000_05e0

    func testRequestDecodesEightInstructionsAtTheAddress() {
        let request = TargetPreviews.request(for: Self.target)

        XCTAssertEqual(TargetPreviews.instructionLimit, 8)
        XCTAssertEqual(request.target.kind, .address)
        XCTAssertEqual(request.target.value, "0x1000005e0")
        XCTAssertEqual(request.window, DisasmWindow(limit: "0x8"))
        XCTAssertEqual(
            request.options,
            DisasmOptions(includeAnnotations: false, includeValueFlow: false, includeAnalysis: false)
        )
    }

    @MainActor
    func testPreviewIsCachedPerTargetAndLeavesNavigationAlone() async throws {
        let client = PreviewClient()
        let store = WorkbenchStore(client: client, loadedImage: previewSampleImage())
        try await store.runDisassembly()
        XCTAssertEqual(store.selectedInstructionAddress, 0x1_0000_04b0)
        let recents = store.recentAddressRoutes
        let reveals = store.selectionRevealRequest

        let first = await store.targetPreview(for: Self.target)

        // The client answers with ten rows. The preview keeps eight.
        XCTAssertEqual(first?.address, Self.target)
        XCTAssertEqual(first?.instructions.count, 8)
        XCTAssertEqual(first?.instructions.first?.address, Self.target)
        XCTAssertEqual(first?.instructions.last?.address, Self.target + 28)
        var requests = await client.disassemblyRequests
        XCTAssertEqual(requests.count, 2)
        XCTAssertEqual(requests.last, TargetPreviews.request(for: Self.target))

        // A second hover on the same target sends no request.
        let second = await store.targetPreview(for: Self.target)
        XCTAssertEqual(second, first)
        requests = await client.disassemblyRequests
        XCTAssertEqual(requests.count, 2)

        // Another target has its own entry.
        let other = await store.targetPreview(for: 0x1_0000_0700)
        XCTAssertEqual(other?.instructions.first?.address, 0x1_0000_0700)
        requests = await client.disassemblyRequests
        XCTAssertEqual(requests.count, 3)

        // The listing, the selection, the controls and the history stay.
        XCTAssertEqual(store.disassembly?.target, "__TEXT:__text")
        XCTAssertEqual(store.selectedInstructionAddress, 0x1_0000_04b0)
        XCTAssertEqual(store.selectionRevealRequest, reveals)
        XCTAssertEqual(store.targetKind, .section)
        XCTAssertEqual(store.addressText, "")
        XCTAssertFalse(store.disassemblyNeedsRefresh)
        XCTAssertEqual(store.recentAddressRoutes, recents)
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertEqual(store.forwardAddressRoutes, [])
        XCTAssertFalse(store.isBusy)
        XCTAssertNil(store.bannerMessage)
    }

    /// Two hovers on one target while its request runs share that request.
    @MainActor
    func testHoversDuringOneRequestShareIt() async {
        let client = PreviewClient(holding: ["0x1000005e0"])
        let store = WorkbenchStore(client: client, loadedImage: previewSampleImage())

        let first = Task { await store.targetPreview(for: Self.target) }
        while await !client.isHolding("0x1000005e0") {
            await Task.yield()
        }
        let second = Task { await store.targetPreview(for: Self.target) }
        for _ in 0..<20 {
            await Task.yield()
        }
        await client.release("0x1000005e0")
        let firstPreview = await first.value
        let secondPreview = await second.value

        XCTAssertNotNil(firstPreview)
        XCTAssertEqual(firstPreview, secondPreview)
        let requests = await client.disassemblyRequests
        XCTAssertEqual(requests.count, 1)
    }

    @MainActor
    func testLoadingABinaryClearsTheCache() async {
        let client = PreviewClient()
        let store = WorkbenchStore(client: client, loadedImage: previewSampleImage())
        let request = TargetPreviews.request(for: Self.target)

        _ = await store.targetPreview(for: Self.target)
        var requests = await client.disassemblyRequests
        XCTAssertEqual(requests.filter { $0 == request }.count, 1)

        // The client never reads the file.
        await store.loadFile(URL(fileURLWithPath: "/nonexistent/other-binary"))
        XCTAssertEqual(store.loadedImage?.imageId, "preview-fixture")

        let preview = await store.targetPreview(for: Self.target)
        XCTAssertEqual(preview?.instructions.count, 8)
        requests = await client.disassemblyRequests
        XCTAssertEqual(requests.filter { $0 == request }.count, 2, "the old binary's preview must not be shown")
    }

    @MainActor
    func testNoPreviewWithoutABinary() async {
        let client = PreviewClient()
        let store = WorkbenchStore(client: client)

        let preview = await store.targetPreview(for: Self.target)

        XCTAssertNil(preview)
        let requests = await client.disassemblyRequests
        XCTAssertEqual(requests.count, 0)
    }

    /// A failed request is not kept, so a later hover asks again.
    @MainActor
    func testFailedFetchIsNotCached() async throws {
        let cache = TargetPreviewCache()
        let calls = CallCounter()
        let response = try previewResponse(target: "0x10", address: 0x10, count: 2)

        let failed = await cache.preview(for: 0x10) {
            calls.value += 1
            throw DamselClientError.invalidResponse
        }
        XCTAssertNil(failed)
        XCTAssertNil(cache.cachedPreview(for: 0x10))

        let loaded = await cache.preview(for: 0x10) {
            calls.value += 1
            return response
        }
        XCTAssertEqual(loaded?.instructions.map(\.address), [0x10, 0x14])
        XCTAssertEqual(cache.cachedPreview(for: 0x10), loaded)

        let again = await cache.preview(for: 0x10) {
            calls.value += 1
            return response
        }
        XCTAssertEqual(again, loaded)
        XCTAssertEqual(calls.value, 2)

        cache.reset()
        XCTAssertNil(cache.cachedPreview(for: 0x10))
    }

    func testSymbolOfATargetComesFromTheListing() throws {
        let listing = try previewSectionResponse()

        XCTAssertEqual(TargetPreviews.symbol(for: Self.target, in: listing), "_helper")
        XCTAssertNil(TargetPreviews.symbol(for: 0x1_0000_0700, in: listing))
        XCTAssertNil(TargetPreviews.symbol(for: Self.target, in: nil))
    }
}

@MainActor
private final class CallCounter {
    var value = 0
}

private func previewSampleImage() -> ImageUploadResponse {
    ImageUploadResponse(
        imageId: "preview-fixture",
        fileName: "preview-sample",
        architecture: "arm64",
        entryPoint: 0x1_0000_04b0,
        sections: [
            SectionSummary(
                name: "__TEXT:__text",
                shortName: "__text",
                segmentName: "__TEXT",
                address: 0x1_0000_04b0,
                size: 1024,
                executable: true
            ),
        ],
        defaultSection: "__TEXT:__text"
    )
}

/// `count` rows of `nop`, four bytes apart, from `address`.
private func previewResponse(target: String, address: UInt64, count: Int) throws -> DisassemblyResponse {
    let rows = (0..<count).map { index -> String in
        """
        {"address": \(address + UInt64(index) * 4), "opcode": 3573751839, "mnemonic": "nop", "rendered": "nop", "references": []}
        """
    }
    let json = """
    {
      "target": "\(target)",
      "start_address": \(address),
      "end_address": \(address + UInt64(count) * 4),
      "instruction_count": \(count),
      "stop_reason": "limit",
      "instructions": [\(rows.joined(separator: ","))]
    }
    """
    return try JSONDecoder().decode(DisassemblyResponse.self, from: Data(json.utf8))
}

/// Two rows at 0x1000004b0. The first calls `_helper` at 0x1000005e0.
private func previewSectionResponse() throws -> DisassemblyResponse {
    let json = """
    {
      "target": "__TEXT:__text",
      "start_address": 4294968496,
      "end_address": 4294968504,
      "instruction_count": 2,
      "stop_reason": "limit",
      "instructions": [
        {
          "address": 4294968496,
          "opcode": 2483028044,
          "mnemonic": "bl",
          "rendered": "bl 0x1000005e0",
          "references": [{"type": "call", "target": 4294968800, "symbol": "_helper"}]
        },
        {
          "address": 4294968500,
          "opcode": 3596551104,
          "mnemonic": "ret",
          "rendered": "ret",
          "references": []
        }
      ]
    }
    """
    return try JSONDecoder().decode(DisassemblyResponse.self, from: Data(json.utf8))
}

/// Answers an address request with ten rows from that address, more than
/// a preview asks for, and any other request with the two-row section.
/// The payloads go through the real `JSONDecoder`.
private actor PreviewClient: WorkbenchAPIClient {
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
        previewSampleImage()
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
        if payload.target.kind == .address, let address = AddressValue(text: target)?.rawValue {
            return try previewResponse(target: target, address: address, count: 10)
        }
        return try previewSectionResponse()
    }
}

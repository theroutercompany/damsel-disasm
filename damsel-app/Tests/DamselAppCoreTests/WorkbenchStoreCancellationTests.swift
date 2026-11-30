import Foundation
import XCTest
@testable import DamselAppCore

/// MAC-D04: Cancel ends the running request instead of only hiding its
/// result.
final class WorkbenchStoreCancellationTests: XCTestCase {
    @MainActor
    func testCancelCancelsTask() async throws {
        let client = RecordingCancellationClient()
        let store = WorkbenchStore(client: client, loadedImage: cancellationSampleImage())

        let run = Task { try await store.runDisassembly() }
        while await !client.disassembleStarted {
            await Task.yield()
        }
        XCTAssertTrue(store.isBusy)

        store.cancelCurrentOperation()
        let observed = await waitUntil { await client.disassembleCancelled }
        // End the request in any case, so a failing run does not wait for
        // the client's long sleep.
        run.cancel()
        _ = try? await run.value

        XCTAssertTrue(observed, "Cancel must cancel the request's task")
        XCTAssertFalse(store.isBusy)
        XCTAssertEqual(store.statusText, "Canceled")
        XCTAssertNil(store.bannerMessage, "a cancelled request is not an error")
    }
}

/// Polls `condition` for at most two seconds.
private func waitUntil(_ condition: () async -> Bool) async -> Bool {
    for _ in 0..<2000 {
        if await condition() {
            return true
        }
        try? await Task.sleep(nanoseconds: 1_000_000)
    }
    return await condition()
}

private func cancellationSampleImage() -> ImageUploadResponse {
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

/// A client whose requests never finish on their own. Each one records
/// whether its task was cancelled.
private actor RecordingCancellationClient: WorkbenchAPIClient {
    private(set) var disassembleStarted = false
    private(set) var disassembleCancelled = false

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        cancellationSampleImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        disassembleStarted = true
        do {
            try await Task.sleep(nanoseconds: 60_000_000_000)
        } catch {
            disassembleCancelled = true
            throw error
        }
        throw CancellationError()
    }
}

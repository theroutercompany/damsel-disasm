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

    @MainActor
    func testCancelCancelsUpload() async throws {
        let client = RecordingCancellationClient()
        let store = WorkbenchStore(client: client)

        let load = Task { await store.loadFile(URL(fileURLWithPath: "/tmp/sample-binary")) }
        while await !client.uploadStarted {
            await Task.yield()
        }

        store.cancelCurrentOperation()
        let observed = await waitUntil { await client.uploadCancelled }
        load.cancel()
        await load.value

        XCTAssertTrue(observed, "Cancel must cancel the upload's task")
        XCTAssertNil(store.loadedImage)
        XCTAssertEqual(store.statusText, "Canceled")
        XCTAssertNil(store.bannerMessage)
    }

    /// MAC-F23: the store publishes the running operation's progress, and
    /// the model renders upload bytes and elapsed time.
    @MainActor
    func testProgressModel() async throws {
        let client = RecordingCancellationClient()
        let store = WorkbenchStore(client: client)
        XCTAssertNil(store.operationProgress)

        let load = Task { await store.loadFile(URL(fileURLWithPath: "/tmp/sample-binary")) }
        // The client reports 2.5 of 80 MB and then waits.
        let reported = await waitUntil { store.operationProgress?.bytesSent == 2_500_000 }
        XCTAssertTrue(reported, "upload progress must reach the store")

        let progress = try XCTUnwrap(store.operationProgress)
        XCTAssertEqual(progress.title, "Uploading sample-binary")
        XCTAssertEqual(progress.totalBytes, 80_000_000)
        let later = progress.startedAt.addingTimeInterval(7)
        XCTAssertEqual(progress.compactText(now: later), "2.5 of 80.0 MB · 0:07")
        XCTAssertEqual(progress.detailText(now: later), "Uploading sample-binary · 2.5 of 80.0 MB · 0:07")

        store.cancelCurrentOperation()
        XCTAssertNil(store.operationProgress, "progress ends with the operation")
        load.cancel()
        await load.value
        XCTAssertNil(store.operationProgress)
    }

    func testProgressTextFormats() {
        let start = Date(timeIntervalSince1970: 1_000)
        let decode = OperationProgress(title: "Decoding main", startedAt: start)
        XCTAssertNil(decode.bytesText)
        XCTAssertEqual(decode.compactText(now: start), "0:00")
        XCTAssertEqual(decode.elapsedText(now: start.addingTimeInterval(-5)), "0:00")
        XCTAssertEqual(decode.elapsedText(now: start.addingTimeInterval(125)), "2:05")
        XCTAssertEqual(decode.elapsedText(now: start.addingTimeInterval(3_725)), "1:02:05")

        func bytes(_ sent: Int64, _ total: Int64) -> String? {
            OperationProgress(title: "", startedAt: start, bytesSent: sent, totalBytes: total).bytesText
        }
        XCTAssertEqual(bytes(12, 900), "12 of 900 bytes")
        XCTAssertEqual(bytes(1_500, 20_000), "1.5 of 20.0 kB")
        XCTAssertEqual(bytes(500_000_000, 2_000_000_000), "0.5 of 2.0 GB")
        XCTAssertEqual(bytes(90, 80), "80 of 80 bytes", "sent never shows above the total")
        XCTAssertNil(bytes(0, 0))
    }

    /// MAC-D04: a long decode must not fail on the 60 s default timeout.
    func testClientSessionAllowsLongRequests() {
        XCTAssertGreaterThanOrEqual(
            DamselAPIClient.defaultSession.configuration.timeoutIntervalForRequest,
            10 * 60
        )
    }
}

/// Polls `condition` for at most two seconds.
@MainActor
private func waitUntil(_ condition: @MainActor () async -> Bool) async -> Bool {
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
    private(set) var uploadStarted = false
    private(set) var uploadCancelled = false

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        try await uploadImage(fileURL: fileURL, onProgress: { _, _ in })
    }

    func uploadImage(
        fileURL: URL,
        onProgress: @escaping UploadProgressHandler
    ) async throws -> ImageUploadResponse {
        uploadStarted = true
        onProgress(2_500_000, 80_000_000)
        do {
            try await Task.sleep(nanoseconds: 60_000_000_000)
        } catch {
            uploadCancelled = true
            throw error
        }
        throw CancellationError()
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

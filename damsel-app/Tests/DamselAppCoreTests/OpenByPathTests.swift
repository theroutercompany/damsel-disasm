import Foundation
import XCTest
@testable import DamselAppCore

/// Opening a local file by its path (#482): the request of the client, the
/// choice of the store, the fallback to the upload for a server without the
/// route, and the errors the route answers.
final class OpenByPathTests: XCTestCase {
    private static let mebibyte: UInt64 = 1024 * 1024

    override func tearDown() {
        OpenPathURLProtocol.handler = nil
        super.tearDown()
    }

    // MARK: - The request

    /// The route takes a POST of `{"path": ...}` as JSON, with the session
    /// token of the server, and answers like an upload plus the path.
    func testRequestPostsThePathAsJSON() async throws {
        var captured: URLRequest?
        var capturedBody: Data?
        OpenPathURLProtocol.handler = { request in
            captured = request
            capturedBody = Self.body(of: request)
            return (Self.response(for: request, status: 200), Data(Self.uploadAnswer.utf8))
        }
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(URL(string: "http://127.0.0.1:31337/#token=0a1b2c3d")),
            session: Self.stubbedSession()
        )

        let image = try await client.openImageByPath(fileURL: URL(fileURLWithPath: "/Users/someone/My Apps/fixture bin"))

        let request = try XCTUnwrap(captured)
        XCTAssertEqual(request.httpMethod, "POST")
        XCTAssertEqual(request.url?.path, "/api/images/open")
        XCTAssertEqual(request.url?.host, "127.0.0.1")
        XCTAssertEqual(request.value(forHTTPHeaderField: "Content-Type"), "application/json; charset=utf-8")
        XCTAssertEqual(request.value(forHTTPHeaderField: "X-Damsel-Token"), "0a1b2c3d")
        let object = try JSONSerialization.jsonObject(with: try XCTUnwrap(capturedBody)) as? [String: String]
        XCTAssertEqual(object, ["path": "/Users/someone/My Apps/fixture bin"])
        XCTAssertEqual(image.imageId, "7", "the extra `path` field of the answer is ignored")
        XCTAssertEqual(image.fileName, "fixture bin")
        XCTAssertEqual(image.sections.count, 1)
    }

    /// The server's code and message reach the caller as for any route.
    func testRequestSurfacesTheServerError() async throws {
        OpenPathURLProtocol.handler = { request in
            let body = #"{"code":"file_not_found","message":"no file at this path"}"#
            return (Self.response(for: request, status: 404), Data(body.utf8))
        }
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(URL(string: "http://127.0.0.1:31337/")),
            session: Self.stubbedSession()
        )

        do {
            _ = try await client.openImageByPath(fileURL: URL(fileURLWithPath: "/tmp/gone"))
            XCTFail("Expected the server's refusal to throw.")
        } catch let error as DamselClientError {
            XCTAssertEqual(error, Self.notFound)
            XCTAssertEqual(error.errorDescription, "file_not_found: no file at this path")
        }
    }

    /// A server without the route answers 404 with no error body (or one
    /// that is not `file_not_found`), or 405. A server that cannot read a
    /// file the app can answers 400 `file_unreadable`. Those are the only
    /// answers that fall back to the upload.
    func testRouteMissingIsToldFromFileNotFound() {
        func error(_ status: Int, code: String? = nil) -> DamselClientError {
            .httpStatus(status, code.map { DamselAPIErrorResponse(code: $0, message: "m", details: nil) })
        }
        XCTAssertTrue(error(404).fallsBackToUpload)
        XCTAssertTrue(error(405).fallsBackToUpload)
        XCTAssertTrue(error(404, code: "not_found").fallsBackToUpload)
        XCTAssertTrue(error(405, code: "method_not_allowed").fallsBackToUpload)
        XCTAssertTrue(error(400, code: "file_unreadable").fallsBackToUpload)

        XCTAssertFalse(error(404, code: "file_not_found").fallsBackToUpload)
        XCTAssertFalse(error(400, code: "file_not_regular").fallsBackToUpload)
        XCTAssertFalse(error(400, code: "empty_file").fallsBackToUpload)
        XCTAssertFalse(error(409, code: "file_changed").fallsBackToUpload)
        XCTAssertFalse(error(413, code: "file_too_large").fallsBackToUpload)
        XCTAssertFalse(error(401).fallsBackToUpload)
        XCTAssertFalse(error(500).fallsBackToUpload)
        XCTAssertFalse(DamselClientError.invalidResponse.fallsBackToUpload)
    }

    // MARK: - The choice

    @MainActor
    func testStoreOpensALocalFileByItsPath() async throws {
        let client = OpenPathClient()
        let store = WorkbenchStore(client: client)

        await store.loadFile(URL(fileURLWithPath: "/tmp/some-binary"))

        let opened = await client.openedPaths
        let uploads = await client.uploadCount
        XCTAssertEqual(opened, ["/tmp/some-binary"])
        XCTAssertEqual(uploads, 0, "a local file is not uploaded")
        XCTAssertEqual(store.loadedImage?.imageId, "opened")
        XCTAssertNil(store.bannerMessage)
    }

    /// A source that is not a local file has no path the server can read,
    /// so it is uploaded and the route is not tried.
    func testSourceThatIsNotAFileIsUploaded() async throws {
        let client = OpenPathClient()
        let remote = try XCTUnwrap(URL(string: "https://example.com/some-binary"))

        let image = try await client.openLocalFile(remote, onProgress: { _, _ in })

        let opened = await client.openedPaths
        let uploads = await client.uploadCount
        XCTAssertEqual(opened, [])
        XCTAssertEqual(uploads, 1)
        XCTAssertEqual(image.imageId, "uploaded")
    }

    // MARK: - The fallback

    @MainActor
    func testStoreFallsBackToTheUploadWhenTheRouteIsMissing() async throws {
        let client = OpenPathClient(openError: .httpStatus(404, nil))
        let store = WorkbenchStore(client: client)

        await store.loadFile(URL(fileURLWithPath: "/tmp/some-binary"))

        let opened = await client.openedPaths
        let uploads = await client.uploadCount
        XCTAssertEqual(opened, ["/tmp/some-binary"], "the route is tried first")
        XCTAssertEqual(uploads, 1)
        XCTAssertEqual(store.loadedImage?.imageId, "uploaded")
        XCTAssertNil(store.bannerMessage)
    }

    /// The server cannot read a file the app can (a privacy-protected
    /// folder): the app uploads it instead of showing the refusal.
    @MainActor
    func testStoreFallsBackToTheUploadWhenTheServerCannotReadTheFile() async throws {
        let failure = DamselAPIErrorResponse(
            code: "file_unreadable",
            message: "the file cannot be read: Operation not permitted",
            details: nil
        )
        let client = OpenPathClient(openError: .httpStatus(400, failure))
        let store = WorkbenchStore(client: client)

        await store.loadFile(URL(fileURLWithPath: "/tmp/some-binary"))

        let opened = await client.openedPaths
        let uploads = await client.uploadCount
        XCTAssertEqual(opened, ["/tmp/some-binary"])
        XCTAssertEqual(uploads, 1)
        XCTAssertEqual(store.loadedImage?.imageId, "uploaded")
        XCTAssertNil(store.bannerMessage)
    }

    @MainActor
    func testStoreFallsBackToTheUploadOnMethodNotAllowed() async throws {
        let client = OpenPathClient(openError: .httpStatus(405, nil))
        let store = WorkbenchStore(client: client)

        await store.loadFile(URL(fileURLWithPath: "/tmp/some-binary"))

        let uploads = await client.uploadCount
        XCTAssertEqual(uploads, 1)
        XCTAssertEqual(store.loadedImage?.imageId, "uploaded")
        XCTAssertNil(store.bannerMessage)
    }

    // MARK: - The errors

    /// 404 with `file_not_found` is the route answering, not a missing
    /// route: the file is not uploaded, the server's message is shown.
    @MainActor
    func testFileNotFoundSurfacesWithoutFallback() async throws {
        let client = OpenPathClient(openError: Self.notFound)
        let store = WorkbenchStore(client: client)

        await store.loadFile(URL(fileURLWithPath: "/tmp/some-binary"))

        let uploads = await client.uploadCount
        XCTAssertEqual(uploads, 0)
        XCTAssertNil(store.loadedImage)
        XCTAssertEqual(store.statusText, "Load failed")
        XCTAssertEqual(store.bannerMessage, "file_not_found: no file at this path")
    }

    @MainActor
    func testOtherServerErrorsSurfaceWithoutFallback() async throws {
        let cases: [(Int, String, String)] = [
            (400, "file_not_regular", "this path is not a regular file"),
            (400, "empty_file", "the file is empty"),
            (409, "file_changed", "the file changed on disk"),
            (413, "file_too_large", "the file is larger than the 1 GiB the server opens"),
        ]
        for (status, code, message) in cases {
            let failure = DamselAPIErrorResponse(code: code, message: message, details: nil)
            let client = OpenPathClient(openError: .httpStatus(status, failure))
            let store = WorkbenchStore(client: client)

            await store.loadFile(URL(fileURLWithPath: "/tmp/some-binary"))

            let uploads = await client.uploadCount
            XCTAssertEqual(uploads, 0, code)
            XCTAssertNil(store.loadedImage, code)
            XCTAssertEqual(store.statusText, "Load failed", code)
            XCTAssertEqual(store.bannerMessage, "\(code): \(message)", code)
        }
    }

    // MARK: - The size limit

    /// The 128 MiB limit belongs to the upload. A file above it opens by
    /// path, so the local check does not refuse it.
    @MainActor
    func testFileAboveTheUploadLimitOpensByPath() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let fileURL = try Self.writeSparseMachO(named: "big-binary", in: directory, size: 129 * Self.mebibyte)

        let client = OpenPathClient()
        let store = WorkbenchStore(client: client, validatesLocalFiles: true)

        await store.loadFile(fileURL)

        let opened = await client.openedPaths
        let uploads = await client.uploadCount
        XCTAssertEqual(opened, [fileURL.path])
        XCTAssertEqual(uploads, 0)
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(store.loadedImage?.imageId, "opened")
    }

    /// With no route to open by, the upload is all there is, and the
    /// limit still applies to it.
    @MainActor
    func testFileAboveTheUploadLimitIsNotUploadedAfterFallback() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let fileURL = try Self.writeSparseMachO(named: "big-binary", in: directory, size: 129 * Self.mebibyte)

        let client = OpenPathClient(openError: .httpStatus(404, nil))
        let store = WorkbenchStore(client: client, validatesLocalFiles: true)

        await store.loadFile(fileURL)

        let uploads = await client.uploadCount
        XCTAssertEqual(uploads, 0)
        XCTAssertEqual(store.statusText, "Load failed")
        XCTAssertEqual(
            store.bannerMessage,
            "Selected file is too large for the 128 MiB upload limit: big-binary"
        )
    }

    /// The open-time checks stay: a file that is not a binary never
    /// reaches the server.
    @MainActor
    func testOpenTimeChecksStillRun() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let notes = directory.appendingPathComponent("notes.txt")
        try Data("hello".utf8).write(to: notes)

        let client = OpenPathClient()
        let store = WorkbenchStore(client: client, validatesLocalFiles: true)

        await store.loadFile(notes)

        let opened = await client.openedPaths
        let uploads = await client.uploadCount
        XCTAssertEqual(opened, [])
        XCTAssertEqual(uploads, 0)
        XCTAssertEqual(
            store.bannerMessage,
            "Selected file is not a Mach-O, universal or ELF64 binary: notes.txt"
        )
    }

    // MARK: - Support

    private static let notFound = DamselClientError.httpStatus(
        404,
        DamselAPIErrorResponse(code: "file_not_found", message: "no file at this path", details: nil)
    )

    private static let uploadAnswer = """
    {
      "imageId": "7",
      "fileName": "fixture bin",
      "architecture": "arm64",
      "entryPoint": 4294968496,
      "sections": [
        {
          "name": "__TEXT:__text",
          "shortName": "__text",
          "segmentName": "__TEXT",
          "address": 4294968496,
          "size": 256,
          "executable": true
        }
      ],
      "defaultSection": "__TEXT:__text",
      "path": "/Users/someone/My Apps/fixture bin"
    }
    """

    private static func writeSparseMachO(named name: String, in directory: URL, size: UInt64) throws -> URL {
        let fileURL = directory.appendingPathComponent(name)
        try Data([0xCF, 0xFA, 0xED, 0xFE]).write(to: fileURL)
        let handle = try FileHandle(forWritingTo: fileURL)
        defer { try? handle.close() }
        try handle.truncate(atOffset: size)
        return fileURL
    }

    private static func stubbedSession() -> URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [OpenPathURLProtocol.self]
        return URLSession(configuration: configuration)
    }

    private static func response(for request: URLRequest, status: Int) -> HTTPURLResponse {
        HTTPURLResponse(
            url: request.url!,
            statusCode: status,
            httpVersion: nil,
            headerFields: ["Content-Type": "application/json"]
        )!
    }

    /// The body of a request. The URL loading system hands the body of a
    /// session request to a protocol as a stream.
    private static func body(of request: URLRequest) -> Data? {
        if let body = request.httpBody {
            return body
        }
        guard let stream = request.httpBodyStream else {
            return nil
        }
        stream.open()
        defer { stream.close() }
        var body = Data()
        var buffer = [UInt8](repeating: 0, count: 4096)
        while stream.hasBytesAvailable {
            let count = stream.read(&buffer, maxLength: buffer.count)
            guard count > 0 else {
                break
            }
            body.append(contentsOf: buffer[0..<count])
        }
        return body
    }
}

/// A client that answers the open route with an image, or with `openError`,
/// and the upload with another image, so that a test sees which one ran.
private actor OpenPathClient: WorkbenchAPIClient {
    private let openError: DamselClientError?
    private(set) var openedPaths: [String] = []
    private(set) var uploadCount = 0

    init(openError: DamselClientError? = nil) {
        self.openError = openError
    }

    func openImageByPath(fileURL: URL) async throws -> ImageUploadResponse {
        openedPaths.append(fileURL.path)
        if let openError {
            throw openError
        }
        return Self.image(imageId: "opened")
    }

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        uploadCount += 1
        return Self.image(imageId: "uploaded")
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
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

private final class OpenPathURLProtocol: URLProtocol {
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

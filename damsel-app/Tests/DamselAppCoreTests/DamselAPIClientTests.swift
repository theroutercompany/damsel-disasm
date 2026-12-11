import Foundation
import XCTest
@testable import DamselAppCore

final class DamselAPIClientTests: XCTestCase {
    override func tearDown() {
        CapturingURLProtocol.handler = nil
        super.tearDown()
    }

    func testImageIDIsPercentEncodedInSymbolSuggestionPath() async throws {
        var capturedURL: URL?
        CapturingURLProtocol.handler = { request in
            capturedURL = request.url
            let response = HTTPURLResponse(
                url: try XCTUnwrap(request.url),
                statusCode: 200,
                httpVersion: nil,
                headerFields: ["Content-Type": "application/json"]
            )
            return (
                try XCTUnwrap(response),
                Data(#"{"symbols":["_objc_msgSend"]}"#.utf8)
            )
        }
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(URL(string: "http://127.0.0.1:31337/")),
            session: Self.stubbedSession()
        )

        let symbols = try await client.symbolSuggestions(
            imageId: "dyld/cache?objc#main%v1",
            query: "objc/message",
            limit: 3
        )

        XCTAssertEqual(symbols, ["_objc_msgSend"])
        XCTAssertTrue(
            capturedURL?.absoluteString.contains("/api/images/dyld%2Fcache%3Fobjc%23main%25v1/symbols?") == true,
            capturedURL?.absoluteString ?? "missing URL"
        )
    }

    func testEmptyImageIDFailsBeforeSendingRequest() async throws {
        CapturingURLProtocol.handler = { _ in
            XCTFail("Empty image ids should fail before a network request is created.")
            throw DamselClientError.invalidURL("unexpected request")
        }
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(URL(string: "http://127.0.0.1:31337/")),
            session: Self.stubbedSession()
        )

        do {
            _ = try await client.symbolSuggestions(imageId: "", query: "objc", limit: 3)
            XCTFail("Expected empty image id to throw.")
        } catch DamselClientError.invalidURL("image id") {
            // Expected path.
        }
    }

    func testSessionTokenFromServerURLIsSentOnEveryRequest() async throws {
        var capturedRequests: [URLRequest] = []
        CapturingURLProtocol.handler = { request in
            capturedRequests.append(request)
            let response = HTTPURLResponse(
                url: try XCTUnwrap(request.url),
                statusCode: 200,
                httpVersion: nil,
                headerFields: ["Content-Type": "application/json"]
            )
            return (try XCTUnwrap(response), Data(#"{"symbols":[]}"#.utf8))
        }
        let printedLine = "UI available at http://127.0.0.1:31337/#token=0a1b2c3d\n"
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(DamselServerProcess.parseReadyURL(from: printedLine)),
            session: Self.stubbedSession()
        )

        _ = try await client.symbolSuggestions(imageId: "1", query: "main", limit: 3)
        _ = try await client.symbolSuggestions(imageId: "2", query: "main", limit: 3)

        XCTAssertEqual(capturedRequests.count, 2)
        for request in capturedRequests {
            XCTAssertEqual(request.value(forHTTPHeaderField: "X-Damsel-Token"), "0a1b2c3d")
            XCTAssertFalse(request.url?.absoluteString.contains("0a1b2c3d") ?? true)
        }
    }

    /// End to end: the app's server launcher and client against a really
    /// started `damsel-cli ui` (needs a prior `cargo build`).
    func testLaunchedServerAcceptsClientAndRefusesAnonymousRequests() async throws {
        let server = DamselServerProcess()
        let url: URL
        do {
            url = try await server.start()
        } catch DamselServerError.executableNotFound {
            throw XCTSkip("Build damsel-cli first (cargo build -p damsel-cli).")
        }
        defer { server.stop() }

        let fixture = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("fixtures/bin/arm64-symbolized")
        let upload = try await DamselAPIClient(baseURL: url).uploadImage(fileURL: fixture)
        XCTAssertEqual(upload.imageId, "1")

        let opened = try await DamselAPIClient(baseURL: url).openImageByPath(fileURL: fixture)
        XCTAssertEqual(opened.fileName, "arm64-symbolized")

        let anonymous = try XCTUnwrap(URL(string: "api/images/1/symbols?q=main", relativeTo: url))
        let (_, response) = try await URLSession.shared.data(from: anonymous)
        XCTAssertEqual((response as? HTTPURLResponse)?.statusCode, 401)
    }

    func testReadyStateTextHidesSessionToken() throws {
        let url = try XCTUnwrap(URL(string: "http://127.0.0.1:31337/#token=0a1b2c3d"))
        XCTAssertEqual(ServerState.ready(url).displayText, "Ready at http://127.0.0.1:31337/")
    }

    private static func stubbedSession() -> URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [CapturingURLProtocol.self]
        return URLSession(configuration: configuration)
    }
}

private final class CapturingURLProtocol: URLProtocol {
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

import Foundation

/// Reports an upload's progress: bytes sent so far, then the total.
typealias UploadProgressHandler = @Sendable (Int64, Int64) -> Void

protocol WorkbenchAPIClient: AnyObject {
    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse
    func uploadImage(fileURL: URL, onProgress: @escaping UploadProgressHandler) async throws -> ImageUploadResponse
    /// Opens a local file by its path (`POST /api/images/open`, #482): the
    /// server reads the file itself, so nothing is sent but the path.
    func openImageByPath(fileURL: URL) async throws -> ImageUploadResponse
    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String]
    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse
    func decompile(imageId: String, request payload: DisasmAPIRequest) async throws -> PseudocodeResponse
    func cfg(imageId: String, request payload: DisasmAPIRequest) async throws -> CfgResponse
    func hex(imageId: String, address: String?, length: Int) async throws -> HexResponse
    /// What the server was started with: the project it is bound to.
    func serverSession() async throws -> SessionResponse
    /// The functions of a project that `query` asks for, in address order.
    func projectFunctions(projectId: String, query: ProjectFunctionsQuery) async throws -> [ProjectFunction]
    /// The renames, comments and tags of a project.
    func projectAnnotations(projectId: String) async throws -> [ProjectAnnotation]
    /// Adds one annotation and answers what the server stored. A rename
    /// takes the place of the rename the function had.
    func addProjectAnnotation(
        projectId: String,
        request payload: ProjectAnnotationRequest
    ) async throws -> ProjectAnnotation
    /// Removes one annotation that the actor of the server wrote. The
    /// server refuses when that actor wrote no such annotation.
    func removeProjectAnnotation(projectId: String, request payload: ProjectAnnotationRequest) async throws
    /// Takes back the newest annotation of the actor of the server and
    /// answers it, nil when there is nothing to take back.
    func undoProjectAnnotation(projectId: String) async throws -> ProjectAnnotation?
    /// The references to `address` that a project knows, in the order
    /// of the server.
    func projectXrefs(projectId: String, to address: UInt64) async throws -> [ProjectXref]
    /// One page of the strings of a project, in address order (MAC-F27).
    func projectStrings(projectId: String, query: ProjectStringsQuery) async throws -> ProjectStringsResponse
    /// One page of the callers or the callees of a function (issue 402).
    func projectCallgraph(projectId: String, query: ProjectCallsQuery) async throws -> ProjectCallsResponse
    /// Where an expression is: the address of a name, an address, or either
    /// with an offset, and the function, segment and section that hold it
    /// (issue 432).
    func projectResolve(projectId: String, expr: String) async throws -> ProjectResolution
    /// What the analysis found in the function that starts at `function`
    /// (issue 518).
    func projectSummary(projectId: String, function: UInt64) async throws -> ProjectFunctionSummary
    /// The names of a project that a text matches, best first (issue 489).
    func projectSearch(projectId: String, query: ProjectSearchQuery) async throws -> ProjectSearchResponse
    /// The sections of a project with what the analysis recovered in each (issue 531).
    func projectCoverage(projectId: String) async throws -> ProjectCoverageResponse
    /// One section cut into `buckets` buckets (issue 531).
    func projectCoverageBuckets(
        projectId: String,
        section: String,
        buckets: Int
    ) async throws -> ProjectCoverageSectionResponse
    /// One page of the places where a byte pattern occurs in the mapped
    /// bytes of an image (issue 537). `after` starts the page after an
    /// address, `section` limits the search to one section.
    func findBytes(
        imageId: String,
        pattern: String,
        section: String?,
        after: UInt64?,
        limit: Int
    ) async throws -> FindBytesResponse
    /// One page of the imports of an image whose name contains `query`
    /// (issue 542), by name; `offset` and `limit` cut the page.
    func imageImports(
        imageId: String,
        query: String?,
        offset: Int,
        limit: Int
    ) async throws -> ImportsResponse
    /// The sections of an image, with the size and the entropy of its file
    /// (issue 553). The server measures once per image.
    func imageSections(imageId: String) async throws -> SectionsResponse
}

extension WorkbenchAPIClient {
    /// A client that cannot report progress uploads without it.
    func uploadImage(fileURL: URL, onProgress: @escaping UploadProgressHandler) async throws -> ImageUploadResponse {
        try await uploadImage(fileURL: fileURL)
    }

    /// A client that cannot open by path answers as a server without the
    /// route does, so `openLocalFile` falls back to the upload.
    func openImageByPath(fileURL: URL) async throws -> ImageUploadResponse {
        throw DamselClientError.httpStatus(404, nil)
    }

    /// Surface routes (plan feature 20b/c): test doubles and minimal
    /// clients get honest refusals; the real client implements them.
    public func decompile(imageId: String, request payload: DisasmAPIRequest) async throws -> PseudocodeResponse {
        throw DamselClientError.invalidResponse
    }

    public func cfg(imageId: String, request payload: DisasmAPIRequest) async throws -> CfgResponse {
        throw DamselClientError.invalidResponse
    }

    public func hex(imageId: String, address: String?, length: Int) async throws -> HexResponse {
        throw DamselClientError.invalidResponse
    }

    /// Project routes: a client that knows no projects refuses, as for
    /// the surface routes above.
    func serverSession() async throws -> SessionResponse {
        throw DamselClientError.invalidResponse
    }

    func projectFunctions(projectId: String, query: ProjectFunctionsQuery) async throws -> [ProjectFunction] {
        throw DamselClientError.invalidResponse
    }

    func projectAnnotations(projectId: String) async throws -> [ProjectAnnotation] {
        throw DamselClientError.invalidResponse
    }

    func addProjectAnnotation(
        projectId: String,
        request payload: ProjectAnnotationRequest
    ) async throws -> ProjectAnnotation {
        throw DamselClientError.invalidResponse
    }

    func removeProjectAnnotation(projectId: String, request payload: ProjectAnnotationRequest) async throws {
        throw DamselClientError.invalidResponse
    }

    func undoProjectAnnotation(projectId: String) async throws -> ProjectAnnotation? {
        throw DamselClientError.invalidResponse
    }

    func projectXrefs(projectId: String, to address: UInt64) async throws -> [ProjectXref] {
        throw DamselClientError.invalidResponse
    }
}

// MARK: - Strings navigator (MAC-F27)

extension WorkbenchAPIClient {
    /// A client that knows no strings route refuses, as for the project
    /// routes above.
    func projectStrings(projectId: String, query: ProjectStringsQuery) async throws -> ProjectStringsResponse {
        throw DamselClientError.invalidResponse
    }
}

// MARK: - Calls panel (issue 402)

extension WorkbenchAPIClient {
    /// A client that knows no callgraph route refuses, as for the
    /// strings route above.
    func projectCallgraph(projectId: String, query: ProjectCallsQuery) async throws -> ProjectCallsResponse {
        throw DamselClientError.invalidResponse
    }
}

// MARK: - Function summary (issue 518)

extension WorkbenchAPIClient {
    /// A client that knows no summary route refuses, as for the calls
    /// route above.
    func projectSummary(projectId: String, function: UInt64) async throws -> ProjectFunctionSummary {
        throw DamselClientError.invalidResponse
    }
}

// MARK: - Go to a name or an offset (issue 432)

extension WorkbenchAPIClient {
    /// A client that knows no resolve route refuses, as for the calls
    /// route above.
    func projectResolve(projectId: String, expr: String) async throws -> ProjectResolution {
        throw DamselClientError.invalidResponse
    }
}

// MARK: - Open by path (#482)

/// The body of `POST /api/images/open`.
struct OpenImageByPathRequest: Encodable, Equatable {
    let path: String
}

extension DamselClientError {
    /// Whether opening by path failed in a way the upload can still cure:
    /// the server has no open route (405, or 404 with no error body or one
    /// that is not `file_not_found`, the route's own answer for a path with
    /// no file), or it cannot read a file the app can (400 `file_unreadable`).
    var fallsBackToUpload: Bool {
        guard case let .httpStatus(status, error) = self else {
            return false
        }
        switch status {
        case 405:
            return true
        case 404:
            return error?.code != "file_not_found"
        case 400:
            return error?.code == "file_unreadable"
        default:
            return false
        }
    }
}

extension DamselClientError {
    /// Whether the server answered `409 file_changed`: the file of an
    /// image that was opened by its path changed on disk, or is gone.
    var isFileChanged: Bool {
        guard case let .httpStatus(status, error) = self else {
            return false
        }
        return status == 409 && error?.code == "file_changed"
    }
}

extension WorkbenchAPIClient {
    /// Opens `url` by its path when it is a local file, and uploads it
    /// when it is not, when the server has no open route (an older
    /// server), or when the server cannot read the file. Every other error is the caller's. `beforeUpload` runs
    /// before an upload starts and may throw to refuse it.
    func openLocalFile(
        _ url: URL,
        onProgress: @escaping UploadProgressHandler,
        beforeUpload: @Sendable () async throws -> Void = {}
    ) async throws -> ImageUploadResponse {
        if url.isFileURL {
            do {
                return try await openImageByPath(fileURL: url)
            } catch let error as DamselClientError where error.fallsBackToUpload {
                // Fall through to the upload.
            }
        }
        try await beforeUpload()
        return try await uploadImage(fileURL: url, onProgress: onProgress)
    }
}

// MARK: - Search the names of a project (issue 489)

extension WorkbenchAPIClient {
    /// A client that knows no search route refuses, as for the resolve
    /// route above.
    func projectSearch(projectId: String, query: ProjectSearchQuery) async throws -> ProjectSearchResponse {
        throw DamselClientError.invalidResponse
    }
}

public enum DamselClientError: LocalizedError, Equatable, Sendable {
    case invalidResponse
    case httpStatus(Int, DamselAPIErrorResponse?)
    case emptyFile(URL)
    case invalidURL(String)

    public var errorDescription: String? {
        switch self {
        case .invalidResponse:
            return "The Damsel server returned a non-HTTP response."
        case let .httpStatus(status, error):
            if let error {
                return "\(error.code): \(error.message)"
            }
            return "The Damsel server returned HTTP \(status)."
        case let .emptyFile(url):
            return "The selected file is empty: \(url.lastPathComponent)"
        case let .invalidURL(path):
            return "Could not build a server URL for \(path)."
        }
    }
}

public final class DamselAPIClient {
    static let sessionTokenHeader = "X-Damsel-Token"

    /// How long a request may wait for the server without receiving data.
    /// A decode with analysis of a large section answers only when it is
    /// done, which takes far longer than the 60 s default (MAC-D04).
    static let requestTimeout: TimeInterval = 15 * 60

    /// The session for requests to the local server.
    public static let defaultSession: URLSession = {
        let configuration = URLSessionConfiguration.default
        configuration.timeoutIntervalForRequest = requestTimeout
        return URLSession(configuration: configuration)
    }()

    private let baseURL: URL
    private let sessionToken: String?
    private let session: URLSession
    private let decoder = JSONDecoder()
    private let encoder = JSONEncoder()

    /// `baseURL` is the URL that `damsel-cli ui` prints. Its fragment
    /// carries the per-launch session token (`#token=...`), which every
    /// request sends back in a header.
    public init(baseURL: URL, session: URLSession = DamselAPIClient.defaultSession) {
        self.baseURL = baseURL
        self.sessionToken = Self.sessionToken(in: baseURL)
        self.session = session
    }

    static func sessionToken(in url: URL) -> String? {
        guard let fragment = url.fragment, fragment.hasPrefix("token=") else {
            return nil
        }
        let token = String(fragment.dropFirst("token=".count))
        return token.isEmpty ? nil : token
    }

    public func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        try await uploadImage(fileURL: fileURL, onProgress: { _, _ in })
    }

    func uploadImage(
        fileURL: URL,
        onProgress: @escaping UploadProgressHandler
    ) async throws -> ImageUploadResponse {
        let bytes = try await Task.detached(priority: .userInitiated) {
            try Data(contentsOf: fileURL)
        }.value
        guard !bytes.isEmpty else {
            throw DamselClientError.emptyFile(fileURL)
        }

        let boundary = "DamselBoundary-\(UUID().uuidString)"
        let fileName = multipartSafeFileName(fileURL.lastPathComponent)
        var body = Data()
        body.appendUTF8("--\(boundary)\r\n")
        body.appendUTF8("Content-Disposition: form-data; name=\"file\"; filename=\"\(fileName)\"\r\n")
        body.appendUTF8("Content-Type: application/octet-stream\r\n\r\n")
        body.append(bytes)
        body.appendUTF8("\r\n--\(boundary)--\r\n")

        var request = URLRequest(url: try apiURL("api/images"))
        request.httpMethod = "POST"
        request.setValue("multipart/form-data; boundary=\(boundary)", forHTTPHeaderField: "Content-Type")
        if let sessionToken {
            request.setValue(sessionToken, forHTTPHeaderField: Self.sessionTokenHeader)
        }

        let (data, response) = try await session.upload(
            for: request,
            from: body,
            delegate: UploadProgressDelegate(onProgress: onProgress)
        )
        return try decodeResponse(data, response, as: ImageUploadResponse.self)
    }

    /// Posts the path of `fileURL` to the open route. The server is the
    /// one the app started on this machine, so it can read the path.
    public func openImageByPath(fileURL: URL) async throws -> ImageUploadResponse {
        try await postJSON(
            apiURL("api/images/open"),
            body: OpenImageByPathRequest(path: fileURL.path),
            as: ImageUploadResponse.self
        )
    }

    public func decompile(
        imageId: String,
        request payload: DisasmAPIRequest
    ) async throws -> PseudocodeResponse {
        try await postJSON(
            imageURL(imageId: imageId, suffix: "decompile"),
            body: payload,
            as: PseudocodeResponse.self
        )
    }

    public func cfg(
        imageId: String,
        request payload: DisasmAPIRequest
    ) async throws -> CfgResponse {
        try await postJSON(
            imageURL(imageId: imageId, suffix: "cfg"),
            body: payload,
            as: CfgResponse.self
        )
    }

    public func hex(imageId: String, address: String?, length: Int) async throws -> HexResponse {
        var components: [URLQueryItem] = [URLQueryItem(name: "length", value: String(length))]
        if let address, !address.isEmpty {
            components.append(URLQueryItem(name: "address", value: address))
        }
        guard var componentsURL = URLComponents(
            url: try imageURL(imageId: imageId, suffix: "hex"),
            resolvingAgainstBaseURL: false
        ) else {
            throw DamselClientError.invalidURL("hex")
        }
        componentsURL.queryItems = components
        guard let url = componentsURL.url else {
            throw DamselClientError.invalidURL("hex query")
        }
        return try await send(URLRequest(url: url), as: HexResponse.self)
    }

    public func serverSession() async throws -> SessionResponse {
        try await send(URLRequest(url: try apiURL("api/session")), as: SessionResponse.self)
    }

    public func projectFunctions(
        projectId: String,
        query: ProjectFunctionsQuery
    ) async throws -> [ProjectFunction] {
        let url = try apiURL(Self.projectFunctionsPath(projectId: projectId, query: query))
        return try await send(URLRequest(url: url), as: ProjectFunctionsResponse.self).functions
    }

    /// The path and the query of the functions route, relative to the
    /// server URL. The project id is the full path of a directory, so it
    /// is sent as one path segment.
    static func projectFunctionsPath(projectId: String, query: ProjectFunctionsQuery) throws -> String {
        let project = uriComponent(projectId)
        guard !project.isEmpty else {
            throw DamselClientError.invalidURL("project id")
        }
        var items = ["limit=\(query.limit)"]
        if let from = query.from {
            items.append("from=\(AddressValue(from).requestString)")
        }
        if let name = query.name, !name.isEmpty {
            items.append("name=\(uriComponent(name))")
        }
        return "api/projects/\(project)/functions?\(items.joined(separator: "&"))"
    }

    public func projectAnnotations(projectId: String) async throws -> [ProjectAnnotation] {
        let url = try apiURL(Self.projectAnnotationsPath(projectId: projectId))
        return try await send(URLRequest(url: url), as: ProjectAnnotationsResponse.self).annotations
    }

    public func addProjectAnnotation(
        projectId: String,
        request payload: ProjectAnnotationRequest
    ) async throws -> ProjectAnnotation {
        let url = try apiURL(Self.projectAnnotationsPath(projectId: projectId))
        return try await postJSON(url, body: payload, as: ProjectAnnotationAddResponse.self).annotation
    }

    public func removeProjectAnnotation(
        projectId: String,
        request payload: ProjectAnnotationRequest
    ) async throws {
        var request = URLRequest(url: try apiURL(Self.projectAnnotationsPath(projectId: projectId)))
        request.httpMethod = "DELETE"
        request.setValue("application/json; charset=utf-8", forHTTPHeaderField: "Content-Type")
        request.httpBody = try encoder.encode(payload)
        _ = try await send(request, as: ProjectAnnotationRemoveResponse.self)
    }

    public func undoProjectAnnotation(projectId: String) async throws -> ProjectAnnotation? {
        var request = URLRequest(url: try apiURL(Self.projectAnnotationsPath(projectId: projectId, undo: true)))
        request.httpMethod = "POST"
        return try await send(request, as: ProjectAnnotationUndoResponse.self).annotation
    }

    /// The path of the annotations route of a project, or of its undo
    /// route, relative to the server URL. The project id is one path
    /// segment, as on the functions route.
    static func projectAnnotationsPath(projectId: String, undo: Bool = false) throws -> String {
        let project = uriComponent(projectId)
        guard !project.isEmpty else {
            throw DamselClientError.invalidURL("project id")
        }
        return "api/projects/\(project)/annotations" + (undo ? "/undo" : "")
    }

    public func projectXrefs(projectId: String, to address: UInt64) async throws -> [ProjectXref] {
        let url = try apiURL(Self.projectXrefsPath(projectId: projectId, to: address))
        return try await send(URLRequest(url: url), as: ProjectXrefsResponse.self).xrefs
    }

    /// The path and the query of the xrefs route, relative to the server
    /// URL. The project id is one path segment, as on the functions
    /// route. The address is `0x` and hex digits, which the server reads
    /// as hex.
    static func projectXrefsPath(projectId: String, to address: UInt64) throws -> String {
        let project = uriComponent(projectId)
        guard !project.isEmpty else {
            throw DamselClientError.invalidURL("project id")
        }
        return "api/projects/\(project)/xrefs?to=\(AddressValue(address).requestString)"
    }

    public func projectResolve(projectId: String, expr: String) async throws -> ProjectResolution {
        let url = try apiURL(Self.projectResolvePath(projectId: projectId, expr: expr))
        return try await send(URLRequest(url: url), as: ProjectResolution.self)
    }

    /// The path and the query of the resolve route, relative to the server
    /// URL. The project id is one path segment, as on the functions route.
    /// The expression is encoded in full: a `+` becomes `%2B`, so the
    /// server does not read it as a space, and a name can hold spaces and
    /// brackets.
    static func projectResolvePath(projectId: String, expr: String) throws -> String {
        let project = uriComponent(projectId)
        guard !project.isEmpty else {
            throw DamselClientError.invalidURL("project id")
        }
        return "api/projects/\(project)/resolve?expr=\(uriComponent(expr))"
    }

    /// Percent-encodes a value the way `encodeURIComponent` does in the
    /// web UI: everything but ASCII letters, digits and `-_.!~*'()`. A
    /// `/` becomes `%2F`, so a path stays one path segment, and a `+`
    /// becomes `%2B`, so the server does not read it as a space.
    static func uriComponent(_ value: String) -> String {
        value.addingPercentEncoding(withAllowedCharacters: uriComponentAllowed) ?? ""
    }

    private static let uriComponentAllowed = CharacterSet(
        charactersIn: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_.!~*'()"
    )

    private func postJSON<Body: Encodable, Response: Decodable>(
        _ url: URL,
        body: Body,
        as responseType: Response.Type
    ) async throws -> Response {
        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.setValue("application/json; charset=utf-8", forHTTPHeaderField: "Content-Type")
        request.httpBody = try encoder.encode(body)
        return try await send(request, as: Response.self)
    }

    public func symbolSuggestions(imageId: String, query: String, limit: Int = 30) async throws -> [String] {
        guard var components = URLComponents(url: try imageURL(imageId: imageId, suffix: "symbols"), resolvingAgainstBaseURL: false) else {
            throw DamselClientError.invalidURL("symbols")
        }
        components.queryItems = [
            URLQueryItem(name: "q", value: query),
            URLQueryItem(name: "limit", value: String(limit)),
        ]
        guard let url = components.url else {
            throw DamselClientError.invalidURL("symbols")
        }

        let payload = try await send(URLRequest(url: url), as: SymbolSuggestionsResponse.self)
        return payload.symbols
    }

    public func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        var request = URLRequest(url: try imageURL(imageId: imageId, suffix: "disasm"))
        request.httpMethod = "POST"
        request.setValue("application/json; charset=utf-8", forHTTPHeaderField: "Content-Type")
        request.httpBody = try encoder.encode(payload)

        return try await send(request, as: DisassemblyResponse.self)
    }

    private func imageURL(imageId: String, suffix: String) throws -> URL {
        let encodedImageID = try percentEncodedPathSegment(imageId, label: "image id")
        return try apiURL("api/images/\(encodedImageID)/\(suffix)")
    }

    private func percentEncodedPathSegment(_ value: String, label: String) throws -> String {
        var allowed = CharacterSet.urlPathAllowed
        allowed.remove(charactersIn: "/?#%")
        guard let encoded = value.addingPercentEncoding(withAllowedCharacters: allowed),
              !encoded.isEmpty
        else {
            throw DamselClientError.invalidURL(label)
        }
        return encoded
    }

    private func apiURL(_ path: String) throws -> URL {
        guard let url = URL(string: path, relativeTo: baseURL)?.absoluteURL else {
            throw DamselClientError.invalidURL(path)
        }
        return url
    }

    private func send<Response: Decodable>(_ request: URLRequest, as responseType: Response.Type) async throws -> Response {
        var request = request
        if let sessionToken {
            request.setValue(sessionToken, forHTTPHeaderField: Self.sessionTokenHeader)
        }
        let (data, response) = try await session.data(for: request)
        return try decodeResponse(data, response, as: responseType)
    }

    private func decodeResponse<Response: Decodable>(
        _ data: Data,
        _ response: URLResponse,
        as responseType: Response.Type
    ) throws -> Response {
        guard let response = response as? HTTPURLResponse else {
            throw DamselClientError.invalidResponse
        }
        guard (200..<300).contains(response.statusCode) else {
            throw DamselClientError.httpStatus(
                response.statusCode,
                try? decoder.decode(DamselAPIErrorResponse.self, from: data)
            )
        }
        return try decoder.decode(responseType, from: data)
    }

    private func multipartSafeFileName(_ value: String) -> String {
        let sanitized = value
            .replacingOccurrences(of: "\\", with: "_")
            .replacingOccurrences(of: "\"", with: "_")
            .replacingOccurrences(of: "\r", with: "_")
            .replacingOccurrences(of: "\n", with: "_")
        return sanitized.isEmpty ? "uploaded-macho" : sanitized
    }
}

extension DamselAPIClient: WorkbenchAPIClient {}

/// Forwards the body bytes a single upload has sent.
private final class UploadProgressDelegate: NSObject, URLSessionTaskDelegate {
    private let onProgress: UploadProgressHandler

    init(onProgress: @escaping UploadProgressHandler) {
        self.onProgress = onProgress
    }

    func urlSession(
        _ session: URLSession,
        task: URLSessionTask,
        didSendBodyData bytesSent: Int64,
        totalBytesSent: Int64,
        totalBytesExpectedToSend: Int64
    ) {
        onProgress(totalBytesSent, totalBytesExpectedToSend)
    }
}

private extension Data {
    mutating func appendUTF8(_ value: String) {
        append(Data(value.utf8))
    }
}

// MARK: - Strings navigator (MAC-F27)

extension DamselAPIClient {
    public func projectStrings(
        projectId: String,
        query: ProjectStringsQuery
    ) async throws -> ProjectStringsResponse {
        let url = try apiURL(Self.projectStringsPath(projectId: projectId, query: query))
        return try await send(URLRequest(url: url), as: ProjectStringsResponse.self)
    }

    /// The path and the query of the strings route, relative to the
    /// server URL. The project id is one path segment, as on the
    /// functions route. `after` is `0x` and hex digits, which the server
    /// reads as hex.
    static func projectStringsPath(projectId: String, query: ProjectStringsQuery) throws -> String {
        let project = uriComponent(projectId)
        guard !project.isEmpty else {
            throw DamselClientError.invalidURL("project id")
        }
        var items = ["limit=\(query.limit)"]
        if let after = query.after {
            items.append("after=\(AddressValue(after).requestString)")
        }
        if let stringClass = query.stringClass, !stringClass.isEmpty {
            items.append("class=\(uriComponent(stringClass))")
        }
        return "api/projects/\(project)/strings?\(items.joined(separator: "&"))"
    }
}

// MARK: - Calls panel (issue 402)

extension DamselAPIClient {
    public func projectCallgraph(
        projectId: String,
        query: ProjectCallsQuery
    ) async throws -> ProjectCallsResponse {
        let url = try apiURL(Self.projectCallgraphPath(projectId: projectId, query: query))
        return try await send(URLRequest(url: url), as: ProjectCallsResponse.self)
    }

    /// The path and the query of the callgraph route, relative to the
    /// server URL. The function is sent by its start address, because
    /// two functions can have one name. `fn` and `after` are `0x` and
    /// hex digits.
    static func projectCallgraphPath(projectId: String, query: ProjectCallsQuery) throws -> String {
        let project = uriComponent(projectId)
        guard !project.isEmpty else {
            throw DamselClientError.invalidURL("project id")
        }
        var items = [
            "fn=\(AddressValue(query.function).requestString)",
            "dir=\(query.direction.rawValue)",
            "limit=\(query.limit)",
        ]
        if let after = query.after {
            items.append("after=\(AddressValue(after).requestString)")
        }
        return "api/projects/\(project)/callgraph?\(items.joined(separator: "&"))"
    }
}

// MARK: - Function summary (issue 518)

extension DamselAPIClient {
    public func projectSummary(projectId: String, function: UInt64) async throws -> ProjectFunctionSummary {
        let url = try apiURL(Self.projectSummaryPath(projectId: projectId, function: function))
        return try await send(URLRequest(url: url), as: ProjectFunctionSummaryResponse.self).summary
    }

    /// The path of the summary route, relative to the server URL. The
    /// function is sent by its start address, because two functions can
    /// have one name, and the route reads `0x` and hex digits as an
    /// address.
    static func projectSummaryPath(projectId: String, function: UInt64) throws -> String {
        let project = uriComponent(projectId)
        guard !project.isEmpty else {
            throw DamselClientError.invalidURL("project id")
        }
        return "api/projects/\(project)/summary/\(AddressValue(function).requestString)"
    }
}

// MARK: - Search the names of a project (issue 489)

extension DamselAPIClient {
    public func projectSearch(
        projectId: String,
        query: ProjectSearchQuery
    ) async throws -> ProjectSearchResponse {
        let url = try apiURL(Self.projectSearchPath(projectId: projectId, query: query))
        return try await send(URLRequest(url: url), as: ProjectSearchResponse.self)
    }

    /// The path and the query of the search route, relative to the server
    /// URL. The project id is one path segment, as on the functions
    /// route. The text is encoded in full: a space, a `+` and a `/` are
    /// escaped, and a letter that is not ASCII is sent as UTF-8, which the
    /// fuzzy mode requires.
    static func projectSearchPath(projectId: String, query: ProjectSearchQuery) throws -> String {
        let project = uriComponent(projectId)
        guard !project.isEmpty else {
            throw DamselClientError.invalidURL("project id")
        }
        return "api/projects/\(project)/search?mode=fuzzy&q=\(uriComponent(query.text))&limit=\(query.limit)"
    }
}

// MARK: - Coverage navigator (issue 531)

extension WorkbenchAPIClient {
    /// A client that knows no coverage route refuses, as for the project
    /// routes above.
    func projectCoverage(projectId: String) async throws -> ProjectCoverageResponse {
        throw DamselClientError.invalidResponse
    }

    func projectCoverageBuckets(
        projectId: String,
        section: String,
        buckets: Int
    ) async throws -> ProjectCoverageSectionResponse {
        throw DamselClientError.invalidResponse
    }
}

extension DamselAPIClient {
    public func projectCoverage(projectId: String) async throws -> ProjectCoverageResponse {
        let url = try apiURL(Self.projectCoveragePath(projectId: projectId, section: nil, buckets: nil))
        return try await send(URLRequest(url: url), as: ProjectCoverageResponse.self)
    }

    public func projectCoverageBuckets(
        projectId: String,
        section: String,
        buckets: Int
    ) async throws -> ProjectCoverageSectionResponse {
        let url = try apiURL(Self.projectCoveragePath(projectId: projectId, section: section, buckets: buckets))
        return try await send(URLRequest(url: url), as: ProjectCoverageSectionResponse.self)
    }

    /// The path and the query of the coverage route, relative to the
    /// server URL. The project id is one path segment. The name of a
    /// section has a colon in a Mach-O, so it is escaped.
    static func projectCoveragePath(projectId: String, section: String?, buckets: Int?) throws -> String {
        let project = uriComponent(projectId)
        guard !project.isEmpty else {
            throw DamselClientError.invalidURL("project id")
        }
        var items: [String] = []
        if let section {
            items.append("section=\(uriComponent(section))")
        }
        if let buckets {
            items.append("buckets=\(buckets)")
        }
        let path = "api/projects/\(project)/coverage"
        return items.isEmpty ? path : "\(path)?\(items.joined(separator: "&"))"
    }
}

// MARK: - Bytes navigator (issue 537)

extension WorkbenchAPIClient {
    /// A client that knows no find-bytes route refuses, as for the
    /// coverage routes above.
    func findBytes(
        imageId: String,
        pattern: String,
        section: String?,
        after: UInt64?,
        limit: Int
    ) async throws -> FindBytesResponse {
        throw DamselClientError.invalidResponse
    }
}

extension DamselAPIClient {
    public func findBytes(
        imageId: String,
        pattern: String,
        section: String?,
        after: UInt64?,
        limit: Int
    ) async throws -> FindBytesResponse {
        guard var components = URLComponents(
            url: try imageURL(imageId: imageId, suffix: "find-bytes"),
            resolvingAgainstBaseURL: false
        ) else {
            throw DamselClientError.invalidURL("find-bytes")
        }
        components.percentEncodedQuery = Self.findBytesQuery(
            pattern: pattern,
            section: section,
            after: after,
            limit: limit
        )
        guard let url = components.url else {
            throw DamselClientError.invalidURL("find-bytes")
        }
        return try await send(URLRequest(url: url), as: FindBytesResponse.self)
    }

    /// The query of the find-bytes route, percent-encoded. A `?` of the
    /// pattern is escaped and a space is `%20`, so the server reads
    /// them back. An empty `section` is left out, as it names none.
    /// `after` is `0x` and hex digits.
    static func findBytesQuery(pattern: String, section: String?, after: UInt64?, limit: Int) -> String {
        var items = ["pattern=\(uriComponent(pattern))"]
        if let section, !section.isEmpty {
            items.append("section=\(uriComponent(section))")
        }
        if let after {
            items.append("after=\(AddressValue(after).requestString)")
        }
        items.append("limit=\(limit)")
        return items.joined(separator: "&")
    }
}

// MARK: - Imports navigator (issue 542)

extension WorkbenchAPIClient {
    /// A client that knows no imports route refuses, as for the find-bytes
    /// route above.
    func imageImports(
        imageId: String,
        query: String?,
        offset: Int,
        limit: Int
    ) async throws -> ImportsResponse {
        throw DamselClientError.invalidResponse
    }
}

extension DamselAPIClient {
    public func imageImports(
        imageId: String,
        query: String?,
        offset: Int,
        limit: Int
    ) async throws -> ImportsResponse {
        guard var components = URLComponents(
            url: try imageURL(imageId: imageId, suffix: "imports"),
            resolvingAgainstBaseURL: false
        ) else {
            throw DamselClientError.invalidURL("imports")
        }
        components.percentEncodedQuery = Self.importsQuery(query: query, offset: offset, limit: limit)
        guard let url = components.url else {
            throw DamselClientError.invalidURL("imports")
        }
        return try await send(URLRequest(url: url), as: ImportsResponse.self)
    }

    /// The query of the imports route, percent-encoded. An empty `query`
    /// is left out, as it names no filter.
    static func importsQuery(query: String?, offset: Int, limit: Int) -> String {
        var items: [String] = []
        if let query, !query.isEmpty {
            items.append("q=\(uriComponent(query))")
        }
        items.append("offset=\(offset)")
        items.append("limit=\(limit)")
        return items.joined(separator: "&")
    }
}

// MARK: - Sections navigator (issue 553)

extension WorkbenchAPIClient {
    /// A client that knows no sections route refuses, as for the imports
    /// route above.
    func imageSections(imageId: String) async throws -> SectionsResponse {
        throw DamselClientError.invalidResponse
    }
}

extension DamselAPIClient {
    public func imageSections(imageId: String) async throws -> SectionsResponse {
        try await send(
            URLRequest(url: try imageURL(imageId: imageId, suffix: "sections")),
            as: SectionsResponse.self
        )
    }
}

import Foundation

/// The answer of `GET /api/session`: what the server was started with.
/// `project` is nil for a server that was started without a project.
public struct SessionResponse: Decodable, Equatable, Sendable {
    public let project: ProjectSession?
}

/// The analysed project a server is bound to. `id` is the full path of
/// the project directory, and it names the project on the project
/// routes. `image` has the shape of an upload answer: its image id works
/// on the image routes without an upload.
public struct ProjectSession: Decodable, Equatable, Sendable {
    public let id: String
    public let name: String
    public let sources: [ProjectSource]
    public let image: ImageUploadResponse
}

/// One analysed source of a project, for example its Mach-O image.
public struct ProjectSource: Decodable, Equatable, Identifiable, Sendable {
    public let id: Int
    public let kind: String
    public let label: String?
}

/// One function of a project, as `GET /api/projects/{id}/functions`
/// lists it. A function that no symbol names has no name.
public struct ProjectFunction: Decodable, Equatable, Identifiable, Sendable {
    public var id: UInt64 { address }

    public let address: UInt64
    public let name: String?
}

public struct ProjectFunctionsResponse: Decodable, Equatable, Sendable {
    public let functions: [ProjectFunction]
}

/// How far the first page of the Functions list is.
public enum ProjectFunctionsLoad: Equatable, Sendable {
    /// The server was asked and has not answered yet.
    case loading
    /// The list shows the answer of the server.
    case loaded
    /// The server could not be asked, or it refused.
    case failed
}

/// What the functions route is asked for. The server lists functions in
/// address order and stops after `limit` of them.
public struct ProjectFunctionsQuery: Equatable, Sendable {
    /// Only the functions whose name contains this text. The server
    /// compares the text as it is, so upper and lower case differ, and a
    /// function without a name never matches.
    public var name: String?
    /// Only the function that holds this address and the functions that
    /// start after it.
    public var from: UInt64?
    public var limit: Int

    public init(name: String? = nil, from: UInt64? = nil, limit: Int) {
        self.name = name
        self.from = from
        self.limit = limit
    }
}

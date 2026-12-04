import Foundation

/// Which end of its calls the Calls panel lists for a function.
public enum CallDirection: String, CaseIterable, Identifiable, Decodable, Sendable {
    /// The functions that call it.
    case callers
    /// The functions it calls.
    case callees

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .callers:
            return "Callers"
        case .callees:
            return "Callees"
        }
    }
}

public extension CallDirection {
    /// The direction Show Callers or Show Callees lists, nil for any
    /// other command.
    init?(command: DamselCommandID) {
        switch command {
        case .showCallers:
            self = .callers
        case .showCallees:
            self = .callees
        default:
            return nil
        }
    }
}

/// The function a callgraph answer is for. `name` is nil for a function
/// without a name.
public struct ProjectCallFunction: Decodable, Equatable, Sendable {
    public let address: UInt64
    public let name: String?

    public init(address: UInt64, name: String?) {
        self.address = address
        self.name = name
    }
}

/// One function at the other end of the calls of a function, as
/// `GET /api/projects/{id}/callgraph` lists it. `calls` is the number of
/// instructions that make the call, and `sites` the first of them in
/// address order, as exact hex strings on the wire.
public struct ProjectCallEdge: Decodable, Equatable, Identifiable, Sendable {
    public var id: UInt64 { address }

    public let address: UInt64
    public let name: String?
    public let calls: Int
    public let sites: [UInt64]

    public init(address: UInt64, name: String?, calls: Int, sites: [UInt64]) {
        self.address = address
        self.name = name
        self.calls = calls
        self.sites = sites
    }

    private enum CodingKeys: String, CodingKey {
        case address
        case name
        case calls
        case sites
    }

    /// The sites are read one by one, because a list of addresses does
    /// not go through the keyed container of `WireUInt64`.
    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        address = try container.decode(UInt64.self, forKey: .address)
        name = try container.decodeIfPresent(String.self, forKey: .name)
        let wireSites = try container.decodeIfPresent([WireUInt64].self, forKey: .sites) ?? []
        sites = wireSites.map(\.value)
        calls = try container.decodeIfPresent(Int.self, forKey: .calls) ?? sites.count
    }
}

/// The answer of `GET /api/projects/{id}/callgraph`: one page of the
/// edges of a function in one direction, in address order. `total`
/// counts the edges on every page, `next` is the address to pass as
/// `after` for the next page, nil on the last one, and `unresolved`
/// counts the call sites that have no function at the other end.
public struct ProjectCallsResponse: Decodable, Equatable, Sendable {
    public let function: ProjectCallFunction
    public let direction: CallDirection
    public let edges: [ProjectCallEdge]
    public let count: Int
    public let total: Int
    public let next: UInt64?
    public let unresolved: Int

    public init(
        function: ProjectCallFunction,
        direction: CallDirection,
        edges: [ProjectCallEdge],
        count: Int,
        total: Int,
        next: UInt64?,
        unresolved: Int
    ) {
        self.function = function
        self.direction = direction
        self.edges = edges
        self.count = count
        self.total = total
        self.next = next
        self.unresolved = unresolved
    }

    private enum CodingKeys: String, CodingKey {
        case function
        case direction = "dir"
        case edges
        case count
        case total
        case next
        case unresolved
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        function = try container.decode(ProjectCallFunction.self, forKey: .function)
        direction = try container.decode(CallDirection.self, forKey: .direction)
        edges = try container.decode([ProjectCallEdge].self, forKey: .edges)
        count = try container.decodeIfPresent(Int.self, forKey: .count) ?? edges.count
        total = try container.decodeIfPresent(Int.self, forKey: .total) ?? edges.count
        next = try container.decodeIfPresent(UInt64.self, forKey: .next)
        unresolved = try container.decodeIfPresent(Int.self, forKey: .unresolved) ?? 0
    }
}

/// What the callgraph route is asked for: the edges of the function
/// that starts at `function`, in one direction, after the address
/// `after`, `limit` at most.
public struct ProjectCallsQuery: Equatable, Sendable {
    public var function: UInt64
    public var direction: CallDirection
    public var after: UInt64?
    public var limit: Int

    public init(function: UInt64, direction: CallDirection, after: UInt64? = nil, limit: Int) {
        self.function = function
        self.direction = direction
        self.after = after
        self.limit = limit
    }
}

/// How far the list of one direction of the Calls panel is.
public enum ProjectCallsLoad: Equatable, Sendable {
    /// The server was not asked for this function and direction yet.
    case idle
    /// The first page was asked for and has not come yet.
    case loading
    /// The panel shows the answers of the server.
    case loaded
    /// A page could not be asked for, or the server refused it. The
    /// text says why.
    case failed(String)
}

/// One direction of the Calls panel: the pages the server was asked for
/// so far, and how far they are.
public struct ProjectCalls: Equatable, Sendable {
    public var edges: [ProjectCallEdge] = []
    /// How many edges the function has in this direction, on every page.
    /// Nil before the first answer.
    public var total: Int?
    /// The address to ask the next page after, nil on the last page.
    public var next: UInt64?
    /// How many call sites of the answer have no function at the other
    /// end.
    public var unresolved = 0
    public var load: ProjectCallsLoad = .idle
    /// The `after` of the page request that runs, nil while none runs.
    public var loadingMoreAfter: UInt64?
    /// The function the server answered for, nil before the answer.
    public var function: ProjectCallFunction?

    public init() {}
}

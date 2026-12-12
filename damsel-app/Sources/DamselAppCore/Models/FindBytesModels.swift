import Foundation

/// The function that holds a match, as `GET /api/images/{id}/find-bytes`
/// names it (issue 537). `address` is the start of the function, an exact
/// hex string on the wire.
public struct FindBytesFunction: Decodable, Equatable, Sendable {
    public let name: String
    public let address: UInt64

    public init(name: String, address: UInt64) {
        self.name = name
        self.address = address
    }

    private enum CodingKeys: String, CodingKey {
        case name
        case address
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        name = try container.decode(String.self, forKey: .name)
        address = try container.decode(UInt64.self, forKey: .address)
    }
}

/// One place where the pattern occurs. `section` is the section that holds
/// it, `function` the function that covers it, nil where none does.
public struct FindBytesMatch: Decodable, Equatable, Identifiable, Sendable {
    public var id: UInt64 { address }

    public let address: UInt64
    public let section: String
    public let function: FindBytesFunction?

    public init(address: UInt64, section: String, function: FindBytesFunction? = nil) {
        self.address = address
        self.section = section
        self.function = function
    }

    private enum CodingKeys: String, CodingKey {
        case address
        case section
        case function
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        address = try container.decode(UInt64.self, forKey: .address)
        section = try container.decode(String.self, forKey: .section)
        function = try container.decodeIfPresent(FindBytesFunction.self, forKey: .function)
    }
}

/// The answer of `GET /api/images/{id}/find-bytes`: one page of matches in
/// address order. `patternBytes` is the length of the pattern the server
/// read. `truncated` says that the search ended before the end of the
/// image, `stopped` why (`limit`: the page is full, `scan_limit`: the
/// request did as much work as one request may, so a page with few matches
/// is not the whole answer), and `next` is the address to pass as `after`
/// for the rest. `scanned` is the work the server did.
public struct FindBytesResponse: Decodable, Equatable, Sendable {
    public let patternBytes: Int
    public let matches: [FindBytesMatch]
    public let truncated: Bool
    public let next: UInt64?
    public let stopped: String?
    public let scanned: UInt64

    public init(
        patternBytes: Int,
        matches: [FindBytesMatch],
        truncated: Bool = false,
        next: UInt64? = nil,
        stopped: String? = nil,
        scanned: UInt64 = 0
    ) {
        self.patternBytes = patternBytes
        self.matches = matches
        self.truncated = truncated
        self.next = next
        self.stopped = stopped
        self.scanned = scanned
    }

    private enum CodingKeys: String, CodingKey {
        case patternBytes = "pattern_bytes"
        case matches
        case truncated
        case next
        case stopped
        case scanned
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        patternBytes = try container.decode(Int.self, forKey: .patternBytes)
        matches = try container.decode([FindBytesMatch].self, forKey: .matches)
        truncated = try container.decode(Bool.self, forKey: .truncated)
        next = try container.decodeIfPresent(UInt64.self, forKey: .next)
        stopped = try container.decodeIfPresent(String.self, forKey: .stopped)
        scanned = try container.decodeIfPresent(UInt64.self, forKey: .scanned) ?? 0
    }
}

/// How far the Bytes navigator is.
public enum FindBytesLoad: Equatable, Sendable {
    /// The server was not asked yet.
    case idle
    /// A request was made and has not been answered.
    case loading
    /// The navigator shows the answer of the server.
    case loaded
    /// The pattern is no pattern, or the server could not be asked or
    /// refused. The text says why.
    case failed(String)
}

/// What the Bytes navigator shows: the answer of the last search, with the
/// pages that Load More added. `pattern` and `section` are the text and the
/// filter that were searched, which the field may no longer show. `next` is
/// the address to continue after, nil when the search reached the end.
public struct FindBytesState: Equatable, Sendable {
    public var pattern = ""
    public var section = ""
    public var matches: [FindBytesMatch] = []
    public var load: FindBytesLoad = .idle
    public var truncated = false
    public var next: UInt64?
    public var stopped: String?

    public init() {}
}

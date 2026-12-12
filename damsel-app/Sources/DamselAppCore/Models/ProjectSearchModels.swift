import Foundation

/// One name of a project that `GET /api/projects/{id}/search?mode=fuzzy`
/// ranks (issue 489). `kind` is `function`, `symbol` or `import`; the
/// route has no other kind today, and a kind that the app does not know
/// is listed as a name. `address` is an exact hex string on the wire and
/// is there for a function only. The score and the matched ranges of the
/// answer are not read.
public struct ProjectSearchHit: Decodable, Equatable, Sendable {
    public let kind: String?
    public let name: String
    public let address: UInt64?

    public init(kind: String?, name: String, address: UInt64?) {
        self.kind = kind
        self.name = name
        self.address = address
    }

    private enum CodingKeys: String, CodingKey {
        case kind
        case name
        case address
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        kind = try container.decodeIfPresent(String.self, forKey: .kind)
        name = try container.decode(String.self, forKey: .name)
        address = try container.decodeIfPresent(UInt64.self, forKey: .address)
    }
}

/// The answer of the fuzzy search: the hits in the order of the server,
/// best first. `total` counts every match, and `limit` cuts the list.
/// `truncated` says that the project has more names than one search
/// reads.
public struct ProjectSearchResponse: Decodable, Equatable, Sendable {
    public let results: [ProjectSearchHit]
    public let count: Int
    public let total: Int
    public let truncated: Bool

    public init(results: [ProjectSearchHit], count: Int, total: Int, truncated: Bool) {
        self.results = results
        self.count = count
        self.total = total
        self.truncated = truncated
    }

    private enum CodingKeys: String, CodingKey {
        case results
        case count
        case total
        case truncated
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        results = try container.decode([ProjectSearchHit].self, forKey: .results)
        count = try container.decodeIfPresent(Int.self, forKey: .count) ?? results.count
        total = try container.decodeIfPresent(Int.self, forKey: .total) ?? results.count
        truncated = try container.decodeIfPresent(Bool.self, forKey: .truncated) ?? false
    }
}

/// What the search route is asked for: the names the text matches, `limit`
/// at most.
public struct ProjectSearchQuery: Equatable, Sendable {
    public var text: String
    public var limit: Int

    public init(text: String, limit: Int) {
        self.text = text
        self.limit = limit
    }
}

/// How far the Search list is.
public enum ProjectSearchLoad: Equatable, Sendable {
    /// No text was asked for.
    case idle
    /// The text was typed and its answer has not come yet.
    case loading
    /// The list shows the answer of the server.
    case loaded
    /// The server refused the text, or could not be asked. The text says
    /// why.
    case failed(String)
}

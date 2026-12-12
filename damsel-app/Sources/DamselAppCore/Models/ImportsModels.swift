import Foundation

/// One import as `GET /api/images/{id}/imports` lists it (issue 542).
/// Every field but `name` is nil where the image does not say: `library`
/// and the two marks are nil for an ELF, `address` for a name that has no
/// stub or slot of its own. `address` is an exact hex string on the wire.
public struct ImportEntry: Decodable, Equatable, Sendable {
    public let name: String
    public let library: String?
    public let address: UInt64?
    public let isLazy: Bool?
    public let isWeak: Bool?

    public init(
        name: String,
        library: String? = nil,
        address: UInt64? = nil,
        isLazy: Bool? = nil,
        isWeak: Bool? = nil
    ) {
        self.name = name
        self.library = library
        self.address = address
        self.isLazy = isLazy
        self.isWeak = isWeak
    }

    private enum CodingKeys: String, CodingKey {
        case name
        case library
        case address
        case isLazy = "lazy"
        case isWeak = "weak"
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        name = try container.decode(String.self, forKey: .name)
        library = try container.decodeIfPresent(String.self, forKey: .library)
        address = try container.decodeIfPresent(UInt64.self, forKey: .address)
        isLazy = try container.decodeIfPresent(Bool.self, forKey: .isLazy)
        isWeak = try container.decodeIfPresent(Bool.self, forKey: .isWeak)
    }
}

/// The answer of `GET /api/images/{id}/imports`: one page of the imports
/// that match the filter, by name. `total` counts every import that
/// matches, `offset` and `limit` are the page the server cut.
public struct ImportsResponse: Decodable, Equatable, Sendable {
    public let imports: [ImportEntry]
    public let total: Int
    public let offset: Int
    public let limit: Int

    public init(imports: [ImportEntry], total: Int, offset: Int = 0, limit: Int = 100) {
        self.imports = imports
        self.total = total
        self.offset = offset
        self.limit = limit
    }

    private enum CodingKeys: String, CodingKey {
        case imports
        case total
        case offset
        case limit
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        imports = try container.decode([ImportEntry].self, forKey: .imports)
        total = try container.decode(Int.self, forKey: .total)
        offset = try container.decode(Int.self, forKey: .offset)
        limit = try container.decode(Int.self, forKey: .limit)
    }
}

/// How far the Imports navigator is.
public enum ImportsLoad: Equatable, Sendable {
    /// The server was not asked yet.
    case idle
    /// A request was made and has not been answered.
    case loading
    /// The navigator shows the answer of the server.
    case loaded
    /// The server could not be asked or refused. The text says why.
    case failed(String)
}

/// What the Imports navigator shows: the rows of the last filter, with the
/// pages that Load More added. `filter` is the text that was asked for,
/// which the field may no longer show. `total` counts every import that
/// matches it, nil before an answer.
public struct ImportsState: Equatable, Sendable {
    public var filter = ""
    public var imports: [ImportEntry] = []
    public var total: Int?
    public var load: ImportsLoad = .idle

    public init() {}
}

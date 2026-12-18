import Foundation

/// One string of a project, as `GET /api/projects/{id}/strings` lists it
/// (MAC-F27). `address` is an exact hex string on the wire. `text` is
/// read from the image, at most 1024 characters, and nil when the image
/// has no bytes there. `truncated` says the text is shorter than the
/// string. `length` is the length the analysis recorded: bytes of UTF-8,
/// 16-bit units of UTF-16. `encoding` is `utf8` or `utf16le`. `class` is
/// the class of the analysis, for example `format`, and `section` the
/// section that holds the address; both are nil when there is none.
public struct ProjectString: Decodable, Equatable, Identifiable, Sendable {
    public var id: UInt64 { address }

    public let address: UInt64
    public let text: String?
    public let truncated: Bool
    public let length: UInt64
    public let encoding: String
    public let stringClass: String?
    public let section: String?

    public init(
        address: UInt64,
        text: String?,
        truncated: Bool = false,
        length: UInt64 = 0,
        encoding: String = "utf8",
        stringClass: String? = nil,
        section: String? = nil
    ) {
        self.address = address
        self.text = text
        self.truncated = truncated
        self.length = length
        self.encoding = encoding
        self.stringClass = stringClass
        self.section = section
    }

    private enum CodingKeys: String, CodingKey {
        case address
        case kind
        case text
        case truncated
        case length
        case encoding
        case stringClass = "class"
        case section
    }

    /// `kind` names the encoding too; it stands in for a missing
    /// `encoding`.
    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        address = try container.decode(UInt64.self, forKey: .address)
        text = try container.decodeIfPresent(String.self, forKey: .text)
        truncated = try container.decodeIfPresent(Bool.self, forKey: .truncated) ?? false
        length = try container.decodeIfPresent(UInt64.self, forKey: .length) ?? 0
        let kind = try container.decodeIfPresent(String.self, forKey: .kind)
        encoding = try container.decodeIfPresent(String.self, forKey: .encoding) ?? kind ?? "utf8"
        stringClass = try container.decodeIfPresent(String.self, forKey: .stringClass)
        section = try container.decodeIfPresent(String.self, forKey: .section)
    }
}

/// The answer of `GET /api/projects/{id}/strings`: one page of strings in
/// address order, how many the page holds, how many strings of the class
/// the project has on every page, and the address to pass as `after` for
/// the next page, nil on the last one.
public struct ProjectStringsResponse: Decodable, Equatable, Sendable {
    public let strings: [ProjectString]
    public let count: Int
    public let total: Int
    public let next: UInt64?

    public init(strings: [ProjectString], count: Int, total: Int, next: UInt64?) {
        self.strings = strings
        self.count = count
        self.total = total
        self.next = next
    }
}

/// What the strings route is asked for: the strings after `after`, of
/// the class `stringClass` (any class when nil), `limit` at most.
public struct ProjectStringsQuery: Equatable, Sendable {
    public var after: UInt64?
    public var stringClass: String?
    public var limit: Int

    public init(after: UInt64? = nil, stringClass: String? = nil, limit: Int) {
        self.after = after
        self.stringClass = stringClass
        self.limit = limit
    }
}

/// How far the first page of the Strings navigator is.
public enum ProjectStringsLoad: Equatable, Sendable {
    /// The server was not asked yet: the navigator was not shown for
    /// this project.
    case idle
    /// The first page was asked for and has not come yet.
    case loading
    /// The navigator shows the answers of the server.
    case loaded
    /// A page could not be asked for, or the server refused it. The
    /// text says why.
    case failed(String)
}

/// The list at the bottom of the control pane of an open project: its
/// functions, its strings, the search of its names
/// (issue 489), the coverage of its sections (issue 531), the search of
/// a byte pattern (issue 537), the imports of the image (issue 542), or
/// its sections (issue 553).
public enum ProjectNavigator: String, CaseIterable, Identifiable, Sendable {
    case functions
    case strings
    case search
    case coverage
    case bytes
    case imports
    case sections

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .functions:
            return "Functions"
        case .strings:
            return "Strings"
        case .search:
            return "Search"
        case .coverage:
            return "Coverage"
        case .bytes:
            return "Bytes"
        case .imports:
            return "Imports"
        case .sections:
            return "Sections"
        }
    }
}

/// One choice of the class picker of the Strings navigator. `value` is
/// the class the server is asked for, nil for every class.
public struct ProjectStringClassChoice: Equatable, Identifiable, Sendable {
    public let value: String?
    public let title: String

    public var id: String { value ?? "" }

    public init(value: String?, title: String) {
        self.value = value
        self.title = title
    }
}

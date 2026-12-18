import Foundation

/// How the file backs a section, as `GET /api/images/{id}/sections` says
/// (issue 553). `zeroFill` is a section with no bytes in the file by
/// design (`.bss`, `__bss`); `unreadable` is one that has bytes the file
/// cannot give.
public enum SectionBacking: String, Decodable, Equatable, Sendable {
    case file
    case zeroFill = "zero-fill"
    case unreadable
}

/// One section as the sections route lists it. The two sizes are exact hex
/// strings on the wire. `segment` is nil for an ELF, a permission is nil
/// where the image does not say, and `entropy` (bits per byte over the
/// bytes of the file) is nil when the file has none. `sampled` says that
/// only evenly spaced chunks were read for the entropy. `note` explains a
/// permission.
public struct SectionEntry: Decodable, Equatable, Sendable {
    public let name: String
    public let segment: String?
    public let address: UInt64
    public let size: UInt64
    public let fileSize: UInt64
    public let fileBacked: SectionBacking
    public let note: String?
    public let read: Bool?
    public let write: Bool?
    public let execute: Bool?
    public let entropy: Double?
    public let sampled: Bool

    public init(
        name: String,
        segment: String? = nil,
        address: UInt64,
        size: UInt64,
        fileSize: UInt64,
        fileBacked: SectionBacking = .file,
        note: String? = nil,
        read: Bool? = nil,
        write: Bool? = nil,
        execute: Bool? = nil,
        entropy: Double? = nil,
        sampled: Bool = false
    ) {
        self.name = name
        self.segment = segment
        self.address = address
        self.size = size
        self.fileSize = fileSize
        self.fileBacked = fileBacked
        self.note = note
        self.read = read
        self.write = write
        self.execute = execute
        self.entropy = entropy
        self.sampled = sampled
    }

    private enum CodingKeys: String, CodingKey {
        case name
        case segment
        case address
        case size
        case fileSize
        case fileBacked
        case note
        case read
        case write
        case execute
        case entropy
        case sampled
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        name = try container.decode(String.self, forKey: .name)
        segment = try container.decodeIfPresent(String.self, forKey: .segment)
        address = try container.decode(UInt64.self, forKey: .address)
        size = try container.decode(UInt64.self, forKey: .size)
        fileSize = try container.decode(UInt64.self, forKey: .fileSize)
        fileBacked = try container.decode(SectionBacking.self, forKey: .fileBacked)
        note = try container.decodeIfPresent(String.self, forKey: .note)
        read = try container.decodeIfPresent(Bool.self, forKey: .read)
        write = try container.decodeIfPresent(Bool.self, forKey: .write)
        execute = try container.decodeIfPresent(Bool.self, forKey: .execute)
        entropy = try container.decodeIfPresent(Double.self, forKey: .entropy)
        sampled = try container.decodeIfPresent(Bool.self, forKey: .sampled) ?? false
    }
}

/// The whole file in the answer of the sections route: its size (an exact
/// hex string on the wire) and its entropy, nil for an empty file.
public struct SectionsFileSummary: Decodable, Equatable, Sendable {
    public let size: UInt64
    public let entropy: Double?
    public let sampled: Bool

    public init(size: UInt64, entropy: Double? = nil, sampled: Bool = false) {
        self.size = size
        self.entropy = entropy
        self.sampled = sampled
    }

    private enum CodingKeys: String, CodingKey {
        case size
        case entropy
        case sampled
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        size = try container.decode(UInt64.self, forKey: .size)
        entropy = try container.decodeIfPresent(Double.self, forKey: .entropy)
        sampled = try container.decodeIfPresent(Bool.self, forKey: .sampled) ?? false
    }
}

/// The answer of `GET /api/images/{id}/sections`.
public struct SectionsResponse: Decodable, Equatable, Sendable {
    public let sections: [SectionEntry]
    public let file: SectionsFileSummary

    public init(sections: [SectionEntry], file: SectionsFileSummary) {
        self.sections = sections
        self.file = file
    }

    private enum CodingKeys: String, CodingKey {
        case sections
        case file
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        sections = try container.decode([SectionEntry].self, forKey: .sections)
        file = try container.decode(SectionsFileSummary.self, forKey: .file)
    }
}

/// How far the Sections navigator is.
public enum SectionsLoad: Equatable, Sendable {
    /// The server was not asked yet.
    case idle
    /// A request was made and has not been answered.
    case loading
    /// The navigator shows the answer of the server.
    case loaded
    /// The server could not be asked or refused. The text says why.
    case failed(String)
}

/// What the Sections navigator shows: the sections of the image and the
/// summary of its file, nil before an answer.
public struct SectionsState: Equatable, Sendable {
    public var sections: [SectionEntry] = []
    public var file: SectionsFileSummary?
    public var load: SectionsLoad = .idle

    public init() {}
}

import Foundation

/// One section of the image with what the analysis recovered in it, as
/// `GET /api/projects/{id}/coverage` lists it (issue 531). `start` is the
/// first address of the section and `end` the first one after it, as exact
/// hex strings on the wire. `functionBytes` counts the bytes that
/// functions cover, `estimatedBytes` the part of them that is an estimate.
public struct ProjectCoverageSection: Decodable, Equatable, Identifiable, Sendable {
    public var id: String { "\(name)@\(start)" }

    public let name: String
    public let start: UInt64
    public let end: UInt64
    public let functions: Int
    public let functionBytes: UInt64
    public let estimatedBytes: UInt64
    public let xrefTargets: Int
    public let strings: Int

    /// The bytes of the section, 0 for a section with none.
    public var size: UInt64 {
        end > start ? end - start : 0
    }

    public init(
        name: String,
        start: UInt64,
        end: UInt64,
        functions: Int = 0,
        functionBytes: UInt64 = 0,
        estimatedBytes: UInt64 = 0,
        xrefTargets: Int = 0,
        strings: Int = 0
    ) {
        self.name = name
        self.start = start
        self.end = end
        self.functions = functions
        self.functionBytes = functionBytes
        self.estimatedBytes = estimatedBytes
        self.xrefTargets = xrefTargets
        self.strings = strings
    }

    private enum CodingKeys: String, CodingKey {
        case name
        case start
        case end
        case functions
        case functionBytes = "function_bytes"
        case estimatedBytes = "estimated_bytes"
        case xrefTargets = "xref_targets"
        case strings
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        name = try container.decode(String.self, forKey: .name)
        start = try container.decode(UInt64.self, forKey: .start)
        end = try container.decode(UInt64.self, forKey: .end)
        functions = try container.decode(Int.self, forKey: .functions)
        functionBytes = try container.decode(UInt64.self, forKey: .functionBytes)
        estimatedBytes = try container.decode(UInt64.self, forKey: .estimatedBytes)
        xrefTargets = try container.decode(Int.self, forKey: .xrefTargets)
        strings = try container.decode(Int.self, forKey: .strings)
    }
}

/// One bucket of a section: a range of equal width with the counts of
/// what the analysis recovered in it.
public struct ProjectCoverageBucket: Decodable, Equatable, Sendable {
    public let start: UInt64
    public let end: UInt64
    public let functions: Int
    public let functionBytes: UInt64
    public let estimatedBytes: UInt64
    public let xrefTargets: Int
    public let strings: Int

    public init(
        start: UInt64,
        end: UInt64,
        functions: Int = 0,
        functionBytes: UInt64 = 0,
        estimatedBytes: UInt64 = 0,
        xrefTargets: Int = 0,
        strings: Int = 0
    ) {
        self.start = start
        self.end = end
        self.functions = functions
        self.functionBytes = functionBytes
        self.estimatedBytes = estimatedBytes
        self.xrefTargets = xrefTargets
        self.strings = strings
    }

    private enum CodingKeys: String, CodingKey {
        case start
        case end
        case functions
        case functionBytes = "function_bytes"
        case estimatedBytes = "estimated_bytes"
        case xrefTargets = "xref_targets"
        case strings
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        start = try container.decode(UInt64.self, forKey: .start)
        end = try container.decode(UInt64.self, forKey: .end)
        functions = try container.decode(Int.self, forKey: .functions)
        functionBytes = try container.decode(UInt64.self, forKey: .functionBytes)
        estimatedBytes = try container.decode(UInt64.self, forKey: .estimatedBytes)
        xrefTargets = try container.decode(Int.self, forKey: .xrefTargets)
        strings = try container.decode(Int.self, forKey: .strings)
    }
}

/// The answer of the coverage route without `section`: every section of
/// the image, in the order of the image.
public struct ProjectCoverageResponse: Decodable, Equatable, Sendable {
    public let sections: [ProjectCoverageSection]

    public init(sections: [ProjectCoverageSection]) {
        self.sections = sections
    }
}

/// The answer of the coverage route with `section`: the section, the
/// width of its buckets, and the buckets in address order. A section with
/// no bytes has none.
public struct ProjectCoverageSectionResponse: Decodable, Equatable, Sendable {
    public let section: ProjectCoverageSection
    public let bucketBytes: UInt64
    public let buckets: [ProjectCoverageBucket]

    public init(section: ProjectCoverageSection, bucketBytes: UInt64, buckets: [ProjectCoverageBucket]) {
        self.section = section
        self.bucketBytes = bucketBytes
        self.buckets = buckets
    }

    private enum CodingKeys: String, CodingKey {
        case section
        case bucketBytes = "bucket_bytes"
        case buckets
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        section = try container.decode(ProjectCoverageSection.self, forKey: .section)
        bucketBytes = try container.decode(UInt64.self, forKey: .bucketBytes)
        buckets = try container.decode([ProjectCoverageBucket].self, forKey: .buckets)
    }
}

/// A range of a section where the analysis recovered no function and no
/// string: one bucket or several that touch. `end` is the first address
/// after it.
public struct ProjectCoverageGap: Equatable, Identifiable, Sendable {
    public var id: UInt64 { start }

    public let start: UInt64
    public let end: UInt64

    public var bytes: UInt64 {
        end > start ? end - start : 0
    }

    public init(start: UInt64, end: UInt64) {
        self.start = start
        self.end = end
    }
}

/// The buckets of one expanded section as the navigator shows them:
/// `strip` has one flag for each bucket, true where something was
/// recovered, and `gaps` are the ranges where nothing was.
public struct ProjectCoverageDetail: Equatable, Sendable {
    public let sectionID: String
    public let strip: [Bool]
    public let gaps: [ProjectCoverageGap]

    public init(sectionID: String, strip: [Bool], gaps: [ProjectCoverageGap]) {
        self.sectionID = sectionID
        self.strip = strip
        self.gaps = gaps
    }
}

/// How far the sections list, or the ranges of one section, are.
public enum ProjectCoverageLoad: Equatable, Sendable {
    /// The server was not asked yet.
    case idle
    /// The request was made and has not been answered.
    case loading
    /// The navigator shows the answer of the server.
    case loaded
    /// The server could not be asked, or it refused. The text says why.
    case failed(String)
}

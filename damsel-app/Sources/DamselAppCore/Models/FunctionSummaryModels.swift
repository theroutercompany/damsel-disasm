import Foundation

/// One place in a function that refers to something, in the answer of
/// `GET /api/projects/{id}/summary/{function}`. `from` is the address of
/// the instruction, an exact hex string on the wire. `kind` is the kind
/// of the reference, for example `call`, `branch`, `data` or `import`.
/// `target` names what it refers to, for example `function:0x100000460`
/// or `import:_puts`, and `unresolved` says the analysis found no
/// concrete target.
public struct ProjectFunctionCallSite: Decodable, Equatable, Sendable {
    public let from: UInt64
    public let kind: String
    public let target: String
    public let unresolved: Bool

    public init(from: UInt64, kind: String, target: String, unresolved: Bool) {
        self.from = from
        self.kind = kind
        self.target = target
        self.unresolved = unresolved
    }
}

/// What the analysis found in one function. `function` is its object id,
/// `name` its name, nil without one. `bound` is the recovered range as
/// `0xA-0xB|stop=<reason>` where A is the start and B the end, exclusive;
/// nil when none was recovered. `seeds` tell how the function was found.
/// `imports` are import names, `strings` the object ids (`string:0x..`) of
/// the strings the function refers to, and `problems` what the analysis
/// recorded against it.
public struct ProjectFunctionSummary: Decodable, Equatable, Sendable {
    public let function: String
    public let name: String?
    public let bound: String?
    public let seeds: [String]
    public let calls: [ProjectFunctionCallSite]
    public let imports: [String]
    public let strings: [String]
    public let problems: [String]

    public init(
        function: String,
        name: String?,
        bound: String?,
        seeds: [String],
        calls: [ProjectFunctionCallSite],
        imports: [String],
        strings: [String],
        problems: [String]
    ) {
        self.function = function
        self.name = name
        self.bound = bound
        self.seeds = seeds
        self.calls = calls
        self.imports = imports
        self.strings = strings
        self.problems = problems
    }
}

/// The answer of `GET /api/projects/{id}/summary/{function}`.
public struct ProjectFunctionSummaryResponse: Decodable, Equatable, Sendable {
    public let summary: ProjectFunctionSummary
}

/// How far the summary of the Function section is.
public enum ProjectFunctionSummaryLoad: Equatable, Sendable {
    /// The server was not asked for this function yet.
    case idle
    /// The server was asked and has not answered yet.
    case loading
    /// The section shows the answer of the server.
    case loaded
    /// The server could not be asked, or it refused. The text says why.
    case failed(String)
}

/// The Function section of the Inspector: the function it belongs to (its
/// start address), and what the server answered for it.
public struct ProjectFunctionSummaryState: Equatable, Sendable {
    public var function: UInt64?
    public var summary: ProjectFunctionSummary?
    public var load: ProjectFunctionSummaryLoad = .idle

    public init() {}
}

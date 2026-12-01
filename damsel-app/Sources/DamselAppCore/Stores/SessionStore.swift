import Foundation

/// What was open when the app was last used, and where (MAC-F12): the
/// binary or the project, the listing, the selected row, the surface,
/// the filter and the Back and Forward stacks.
public struct WorkbenchSession: Codable, Equatable, Sendable {
    public enum DocumentKind: String, Codable, Sendable {
        /// A binary that was opened on its own.
        case binary
        /// The folder of an analysed project.
        case project
    }

    /// The target of the listing and the limit of its decode. A decode
    /// without a limit has none.
    public struct Target: Codable, Equatable, Sendable {
        public var kind: TargetKind
        public var value: String
        public var limit: UInt64?

        public init(kind: TargetKind, value: String, limit: UInt64? = nil) {
            self.kind = kind
            self.value = value
            self.limit = limit
        }
    }

    public static let currentVersion = 1

    /// A session of another version counts as none.
    public var version: Int
    public var documentKind: DocumentKind
    /// The full path of the binary or of the project folder.
    public var path: String
    /// Nil when no decode of the binary or project succeeded.
    public var target: Target?
    public var selectedAddress: UInt64?
    /// The raw value of the surface on screen.
    public var surface: String
    /// True when the pseudocode shows beside the listing.
    public var showsPseudocodeSplit: Bool
    public var filter: String
    /// The Back stack, nearest first.
    public var back: [UInt64]
    /// The Forward stack, nearest first.
    public var forward: [UInt64]

    public init(
        documentKind: DocumentKind,
        path: String,
        target: Target? = nil,
        selectedAddress: UInt64? = nil,
        surface: String = "disassembly",
        showsPseudocodeSplit: Bool = false,
        filter: String = "",
        back: [UInt64] = [],
        forward: [UInt64] = []
    ) {
        version = Self.currentVersion
        self.documentKind = documentKind
        self.path = path
        self.target = target
        self.selectedAddress = selectedAddress
        self.surface = surface
        self.showsPseudocodeSplit = showsPseudocodeSplit
        self.filter = filter
        self.back = back
        self.forward = forward
    }
}

/// How a launch ended up with the last session.
public enum SessionRestoreResult: Equatable, Sendable {
    /// The preference is off.
    case disabled
    /// No session is stored, or the stored value is no session.
    case nothingStored
    /// The binary or the folder of the session is gone.
    case documentGone
    /// The binary or the folder of the session is not there, and the
    /// folder that held it is not there either. The session is kept.
    case documentUnavailable
    /// The open failed, or another open or Cancel took its place.
    case notOpened
    /// The binary or project is open at its start, because the
    /// place of the session could not be shown.
    case openedAtStart
    /// The binary or project is open at the place of the session.
    case restored
}

/// Keeps the last session in the defaults database, as JSON under one
/// key (MAC-F12).
///
/// A stored value that is no session counts as none: a value of another
/// type, data that cannot be decoded, a session of another version or
/// shape, and a path that is not a full path. Such a value is left
/// alone until the next save takes its place.
public struct SessionStore {
    public static let defaultsKey = "DamselLastSession"

    private let defaults: UserDefaults

    public init(defaults: UserDefaults) {
        self.defaults = defaults
    }

    public func load() -> WorkbenchSession? {
        guard let data = defaults.object(forKey: Self.defaultsKey) as? Data,
              let session = try? JSONDecoder().decode(WorkbenchSession.self, from: data),
              session.version == WorkbenchSession.currentVersion,
              session.path.hasPrefix("/")
        else {
            return nil
        }
        return session
    }

    public func save(_ session: WorkbenchSession) {
        guard let data = try? JSONEncoder().encode(session) else {
            return
        }
        defaults.set(data, forKey: Self.defaultsKey)
    }

    public func clear() {
        defaults.removeObject(forKey: Self.defaultsKey)
    }

    /// True when `url` is there as what the session says it is: a
    /// folder for a project, a file for a binary. It asks the file
    /// system, so the caller keeps it off the main actor.
    public static func documentExists(at url: URL, isDirectory: Bool) -> Bool {
        var isFolder: ObjCBool = false
        guard FileManager.default.fileExists(atPath: url.path, isDirectory: &isFolder) else {
            return false
        }
        return isFolder.boolValue == isDirectory
    }
}

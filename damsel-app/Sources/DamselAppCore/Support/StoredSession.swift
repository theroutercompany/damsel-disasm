import Foundation

/// What was open when the app last ran, and where (MAC-F12): the binary
/// or the project folder, the listing, the selected row, the surface,
/// the filter and the Back and Forward stacks. The app stores it when it
/// changes and at Quit, and reopens it at the next launch.
public struct StoredSession: Equatable, Sendable {
    public enum Kind: String, Sendable {
        case binary
        case project
    }

    /// The listing: its target and its window. The limit is nil for a
    /// listing that had none, for example one decoded by bytes. From, To
    /// and Bytes are hex text as the request had them, nil for a listing
    /// without them.
    public struct Route: Equatable, Sendable {
        public var kind: TargetKind
        public var value: String
        public var limit: Int?
        public var from: String?
        public var to: String?
        public var bytes: String?

        public init(
            kind: TargetKind,
            value: String,
            limit: Int? = nil,
            from: String? = nil,
            to: String? = nil,
            bytes: String? = nil
        ) {
            self.kind = kind
            self.value = value
            self.limit = limit
            self.from = from
            self.to = to
            self.bytes = bytes
        }
    }

    /// The function the Pseudocode or the Graph surface shows, which
    /// can be another one than the listing's.
    public struct Target: Equatable, Sendable {
        public var kind: TargetKind
        public var value: String
        /// The start address of the function, kept when the surface was
        /// asked for with it: two functions can have one name, and the
        /// start tells which one the surface shows (MAC-F08). Nil for a
        /// surface that was asked for by its target alone.
        public var functionStart: UInt64?

        public init(kind: TargetKind, value: String, functionStart: UInt64? = nil) {
            self.kind = kind
            self.value = value
            self.functionStart = functionStart
        }
    }

    /// The version this app writes. Data of another version, and data
    /// without a version, counts as no session.
    public static let version = 1
    /// The key in the defaults database.
    public static let defaultsKey = "DamselLastSession"

    public var kind: Kind
    /// The path of the binary or of the project folder, without a slash
    /// at the end, as `URL.path` has it.
    public let path: String
    public var route: Route?
    public var selectedAddress: UInt64?
    /// The raw value of the surface, see `WorkbenchStore.SurfaceMode`.
    public var surface: String
    public var filter: String
    public var back: [UInt64]
    public var forward: [UInt64]
    /// The address and the length of the bytes the Hex surface shows,
    /// kept while it is shown. The length is nil when it shows none, and
    /// the address is nil for bytes from the start of the image.
    public var hexAddress: String?
    public var hexLength: String?
    /// The function the Pseudocode or the Graph surface shows, kept
    /// while it is shown. Nil when it shows none.
    public var surfaceTarget: Target?

    public init(
        kind: Kind,
        path: String,
        route: Route? = nil,
        selectedAddress: UInt64? = nil,
        surface: String = "disassembly",
        filter: String = "",
        back: [UInt64] = [],
        forward: [UInt64] = [],
        hexAddress: String? = nil,
        hexLength: String? = nil,
        surfaceTarget: Target? = nil
    ) {
        self.kind = kind
        self.path = Self.normalizedPath(path)
        self.route = route
        self.selectedAddress = selectedAddress
        self.surface = surface
        self.filter = filter
        self.back = back
        self.forward = forward
        self.hexAddress = hexAddress
        self.hexLength = hexLength
        self.surfaceTarget = surfaceTarget
    }

    /// The path without the slashes at its end, so a path that was
    /// edited by hand names the same file as `URL.path` does.
    public static func normalizedPath(_ path: String) -> String {
        var value = path
        while value.count > 1, value.hasSuffix("/") {
            value.removeLast()
        }
        return value
    }

    /// The binary or the project folder.
    public var location: URL {
        URL(fileURLWithPath: path, isDirectory: kind == .project)
    }

    /// The name of the binary or of the project folder, without the
    /// folders that hold it.
    public var name: String {
        location.lastPathComponent
    }

    /// The text of the banner when the binary or the folder is gone. It
    /// names it and leaves its path out.
    public var missingMessage: String {
        "The last session could not be reopened: \(name) is no longer there."
    }

    /// True when the binary is a file on disk, or the project folder a
    /// folder. It reads the disk, so the caller keeps it off the main
    /// actor.
    public func locationExists(fileManager: FileManager = .default) -> Bool {
        var isDirectory: ObjCBool = false
        guard fileManager.fileExists(atPath: path, isDirectory: &isDirectory) else {
            return false
        }
        return isDirectory.boolValue == (kind == .project)
    }

    // MARK: - Data

    /// The session as JSON. Addresses are hex text, so an address above
    /// 2^53 stays exact.
    public func encoded() -> Data? {
        let wire = Wire(
            version: Self.version,
            kind: kind.rawValue,
            path: path,
            route: route.map { stored in
                WireRoute(
                    kind: stored.kind.rawValue,
                    value: stored.value,
                    limit: stored.limit,
                    from: stored.from,
                    to: stored.to,
                    bytes: stored.bytes
                )
            },
            selected: selectedAddress.map { Self.addressText($0) },
            surface: surface,
            filter: filter,
            back: back.map { Self.addressText($0) },
            forward: forward.map { Self.addressText($0) },
            hexAddress: hexAddress,
            hexLength: hexLength,
            surfaceTarget: surfaceTarget.map { stored in
                WireTarget(
                    kind: stored.kind.rawValue,
                    value: stored.value,
                    start: stored.functionStart.map { Self.addressText($0) }
                )
            }
        )
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        return try? encoder.encode(wire)
    }

    /// The session in `data`, nil when it cannot be read: data that is
    /// not a session of this version, a kind or a target kind this app
    /// does not know, or a path that is not absolute. An address that
    /// is not a number is left out, and so is a From, To, Bytes, Hex
    /// address or Hex length that is not one, a surface target this app
    /// does not know, and a function start of a surface target that is
    /// not a number. Data from before these fields were kept reads as a
    /// session without them.
    public static func decode(_ data: Data) -> StoredSession? {
        guard let wire = try? JSONDecoder().decode(Wire.self, from: data),
              wire.version == version,
              let kind = Kind(rawValue: wire.kind),
              wire.path.hasPrefix("/")
        else {
            return nil
        }
        var route: Route?
        if let stored = wire.route {
            guard let targetKind = TargetKind(rawValue: stored.kind), !stored.value.isEmpty else {
                return nil
            }
            let limit = stored.limit.flatMap { value -> Int? in value > 0 ? value : nil }
            route = Route(
                kind: targetKind,
                value: stored.value,
                limit: limit,
                from: stored.from.flatMap { Self.windowText($0) },
                to: stored.to.flatMap { Self.windowText($0) },
                bytes: stored.bytes.flatMap { Self.windowText($0) }
            )
        }
        return StoredSession(
            kind: kind,
            path: wire.path,
            route: route,
            selectedAddress: wire.selected.flatMap { Self.address($0) },
            surface: wire.surface,
            filter: wire.filter,
            back: wire.back.compactMap { Self.address($0) },
            forward: wire.forward.compactMap { Self.address($0) },
            hexAddress: wire.hexAddress.flatMap { Self.windowText($0) },
            hexLength: wire.hexLength.flatMap { Self.lengthText($0) },
            surfaceTarget: wire.surfaceTarget.flatMap { Self.target($0) }
        )
    }

    /// The session stored in `defaults`, nil when none is stored or it
    /// cannot be read.
    public static func read(from defaults: UserDefaults) -> StoredSession? {
        guard let data = defaults.object(forKey: defaultsKey) as? Data else {
            return nil
        }
        return decode(data)
    }

    public func save(to defaults: UserDefaults) {
        guard let data = encoded() else {
            return
        }
        defaults.set(data, forKey: Self.defaultsKey)
    }

    public static func clear(in defaults: UserDefaults) {
        defaults.removeObject(forKey: defaultsKey)
    }

    private static func addressText(_ address: UInt64) -> String {
        AddressValue(address).requestString
    }

    private static func address(_ text: String) -> UInt64? {
        AddressValue(text: text)?.rawValue
    }

    /// A number of the window as the request has it, nil when the text
    /// is not a number.
    private static func windowText(_ text: String) -> String? {
        AddressValue(text: text)?.requestString
    }

    /// A length as decimal text, nil when the text is not a number
    /// above 0.
    private static func lengthText(_ text: String) -> String? {
        guard let value = AddressValue(text: text)?.rawValue, value > 0 else {
            return nil
        }
        return String(value)
    }

    private static func target(_ stored: WireTarget) -> Target? {
        guard let kind = TargetKind(rawValue: stored.kind), !stored.value.isEmpty else {
            return nil
        }
        return Target(kind: kind, value: stored.value, functionStart: stored.start.flatMap { Self.address($0) })
    }

    /// The JSON form. A field that is missing makes the whole session
    /// unreadable, except the optional ones.
    private struct Wire: Codable {
        var version: Int
        var kind: String
        var path: String
        var route: WireRoute?
        var selected: String?
        var surface: String
        var filter: String
        var back: [String]
        var forward: [String]
        var hexAddress: String?
        var hexLength: String?
        var surfaceTarget: WireTarget?
    }

    /// The start is missing in data from before it was kept, and for a
    /// target that has none.
    private struct WireTarget: Codable {
        var kind: String
        var value: String
        var start: String?
    }

    private struct WireRoute: Codable {
        var kind: String
        var value: String
        var limit: Int?
        var from: String?
        var to: String?
        var bytes: String?
    }
}

import Foundation

// MARK: - Keymap (MAC-F22)
//
// The registry keeps the default shortcut of each command. The keymap of
// the user is an overlay: for a command it names another shortcut, or no
// shortcut. A command without an entry uses its default.

/// What the user chose for one command instead of its default.
public enum KeymapOverride: Equatable, Sendable {
    case shortcut(DamselCommandShortcut)
    /// The command has no shortcut.
    case cleared
}

/// Why a shortcut cannot be given to a command.
public enum KeymapConflict: Equatable, Sendable {
    /// Another command has the shortcut. Moving it takes it from that
    /// command.
    case otherCommand(DamselCommandID)
    /// macOS takes the shortcut for itself. The text says what it does.
    case systemReserved(String)
    /// A menu item of the app that is no command of the registry, such
    /// as Copy, has the shortcut. The text names the item.
    case standardMenuItem(String)
    /// The app needs the key without Command or Control. The text says
    /// what for.
    case plainKey(String)
    /// The shortcut has neither Command nor Control.
    case needsModifier
    /// The command keeps its default shortcut. The text names it.
    case fixedCommand(String)

    /// True when moving the shortcut resolves the conflict.
    public var canMove: Bool {
        if case .otherCommand = self {
            return true
        }
        return false
    }

    /// The reason for the screen, for example "Cmd-G is the shortcut of
    /// Find Next in the Navigate menu."
    public func message(for shortcut: DamselCommandShortcut) -> String {
        let keys = shortcut.displayText
        switch self {
        case .otherCommand(let commandID):
            let descriptor = DamselCommandRegistry.descriptor(for: commandID)
            let menu = descriptor.menuPath.joined(separator: " > ")
            return "\(keys) is the shortcut of \(descriptor.title) in the \(menu) menu."
        case .systemReserved(let use):
            return "macOS reserves \(keys): it \(use)."
        case .standardMenuItem(let item):
            return "\(keys) is \(item)."
        case .plainKey(let reason):
            return reason
        case .needsModifier:
            return "\(keys) needs Command or Control. Without them the key is typed into the text fields, and the listing uses plain keys such as X."
        case .fixedCommand(let item):
            return "\(item) keeps its shortcut: the text fields undo and redo typing with the same keys."
        }
    }
}

/// A shortcut that no command can have, and what has it.
public struct KeymapReservedShortcut: Equatable, Sendable {
    public let shortcut: DamselCommandShortcut
    /// For a system shortcut, what macOS does with it. For a menu item,
    /// its title and menu.
    public let use: String

    public init(_ shortcut: DamselCommandShortcut, use: String) {
        self.shortcut = shortcut
        self.use = use
    }
}

/// The rules every shortcut of a command must follow, whatever the
/// other commands use.
public enum KeymapRules {
    static let upArrow = "\u{F700}"
    static let downArrow = "\u{F701}"
    static let leftArrow = "\u{F702}"
    static let rightArrow = "\u{F703}"

    /// The shortcuts macOS takes for itself. A command with one of them
    /// would never run. The first ten are those of MAC-D20.
    public static let systemReserved: [KeymapReservedShortcut] = [
        KeymapReservedShortcut(DamselCommandShortcut("d", modifiers: [.command, .option]), use: "shows and hides the Dock"),
        KeymapReservedShortcut(DamselCommandShortcut("h"), use: "hides the app"),
        KeymapReservedShortcut(DamselCommandShortcut("h", modifiers: [.command, .option]), use: "hides the other apps"),
        KeymapReservedShortcut(DamselCommandShortcut("m"), use: "minimizes the window"),
        KeymapReservedShortcut(DamselCommandShortcut("q"), use: "quits the app"),
        KeymapReservedShortcut(DamselCommandShortcut(" "), use: "opens Spotlight"),
        KeymapReservedShortcut(DamselCommandShortcut("q", modifiers: [.command, .control]), use: "locks the screen"),
        KeymapReservedShortcut(DamselCommandShortcut("3", modifiers: [.command, .shift]), use: "takes a screenshot"),
        KeymapReservedShortcut(DamselCommandShortcut("4", modifiers: [.command, .shift]), use: "takes a screenshot"),
        KeymapReservedShortcut(DamselCommandShortcut("5", modifiers: [.command, .shift]), use: "takes a screenshot"),
        KeymapReservedShortcut(DamselCommandShortcut("3", modifiers: [.command, .control, .shift]), use: "copies a screenshot"),
        KeymapReservedShortcut(DamselCommandShortcut("4", modifiers: [.command, .control, .shift]), use: "copies a screenshot"),
        KeymapReservedShortcut(DamselCommandShortcut("/", modifiers: [.command, .shift]), use: "opens the search of the Help menu"),
        KeymapReservedShortcut(DamselCommandShortcut("q", modifiers: [.command, .shift]), use: "logs out"),
        KeymapReservedShortcut(DamselCommandShortcut("q", modifiers: [.command, .option, .shift]), use: "logs out"),
        KeymapReservedShortcut(DamselCommandShortcut("\u{1b}", modifiers: [.command, .option]), use: "opens Force Quit"),
        KeymapReservedShortcut(DamselCommandShortcut("\t"), use: "switches apps"),
        KeymapReservedShortcut(DamselCommandShortcut("\t", modifiers: [.command, .shift]), use: "switches apps"),
        KeymapReservedShortcut(DamselCommandShortcut("`"), use: "switches the windows of the app"),
        KeymapReservedShortcut(DamselCommandShortcut("`", modifiers: [.command, .shift]), use: "switches the windows of the app"),
        KeymapReservedShortcut(DamselCommandShortcut(" ", modifiers: [.control]), use: "switches the input source"),
        KeymapReservedShortcut(DamselCommandShortcut(" ", modifiers: [.command, .control]), use: "shows the character viewer"),
        KeymapReservedShortcut(DamselCommandShortcut(" ", modifiers: [.command, .option]), use: "opens a Finder search"),
        KeymapReservedShortcut(DamselCommandShortcut("f", modifiers: [.command, .control]), use: "makes the window full screen"),
        KeymapReservedShortcut(DamselCommandShortcut(upArrow, modifiers: [.control]), use: "opens Mission Control"),
        KeymapReservedShortcut(DamselCommandShortcut(downArrow, modifiers: [.control]), use: "shows the windows of the app"),
        KeymapReservedShortcut(DamselCommandShortcut(leftArrow, modifiers: [.control]), use: "moves to another Space"),
        KeymapReservedShortcut(DamselCommandShortcut(rightArrow, modifiers: [.control]), use: "moves to another Space"),
    ]

    /// The menu items of the app that are no command of the registry and
    /// have a shortcut. `DamselWorkbenchApp.swift` makes them.
    public static let standardMenuItems: [KeymapReservedShortcut] = [
        KeymapReservedShortcut(DamselCommandShortcut(","), use: "Settings in the Damsel Workbench menu"),
        KeymapReservedShortcut(DamselCommandShortcut("w"), use: "Close Window in the File menu"),
        KeymapReservedShortcut(DamselCommandShortcut("x"), use: "Cut in the Edit menu"),
        KeymapReservedShortcut(DamselCommandShortcut("c"), use: "Copy in the Edit menu"),
        KeymapReservedShortcut(DamselCommandShortcut("v"), use: "Paste in the Edit menu"),
        KeymapReservedShortcut(DamselCommandShortcut("a"), use: "Select All in the Edit menu"),
    ]

    /// The commands whose shortcut cannot change, with their title and
    /// menu. Undo and Redo also undo and redo the typing of a text field,
    /// which knows only Cmd-Z and Shift-Cmd-Z.
    public static let fixedCommands: [DamselCommandID: String] = [
        .undoAnnotation: "Undo in the Edit menu",
        .redoAnnotation: "Redo in the Edit menu",
    ]

    public static func isFixed(_ commandID: DamselCommandID) -> Bool {
        fixedCommands[commandID] != nil
    }

    /// The conflict of a shortcut with the rules, nil when it follows
    /// them. Other commands are not looked at.
    public static func conflict(for shortcut: DamselCommandShortcut) -> KeymapConflict? {
        let modifiers = shortcut.modifiers
        if !modifiers.contains(.command), !modifiers.contains(.control) {
            if let reason = plainKeyReason(shortcut.keyEquivalent) {
                return .plainKey(reason)
            }
            return .needsModifier
        }
        if let reserved = systemReserved.first(where: { $0.shortcut == shortcut }) {
            return .systemReserved(reserved.use)
        }
        if let item = standardMenuItems.first(where: { $0.shortcut == shortcut }) {
            return .standardMenuItem(item.use)
        }
        return nil
    }

    /// What the app does with a key that it needs without Command or
    /// Control, nil for any other key.
    static func plainKeyReason(_ key: String) -> String? {
        switch key {
        case "\r":
            return "Return without Command or Control follows a target in the listing and opens the selected block of the graph."
        case upArrow, downArrow, leftArrow, rightArrow:
            return "The arrow keys without Command or Control move the selection in the listing and between the blocks of the graph."
        case "\t":
            return "Tab without Command or Control moves the keyboard focus."
        case "\u{1b}":
            return "Escape without Command or Control closes the palette and cancels a recording."
        case "\u{8}", "\u{7f}":
            return "Delete without Command or Control deletes typed text."
        case " ":
            return "Space without Command or Control is typed into the text fields."
        default:
            return nil
        }
    }
}

/// The text form of a shortcut in the defaults database, for example
/// "shift+cmd+g": the modifiers in the macOS order, then the key.
public enum KeymapCodec {
    /// The stored value of a command that has no shortcut.
    public static let clearedValue = "none"

    private static let namedKeys: [(name: String, key: String)] = [
        ("return", "\r"),
        ("tab", "\t"),
        ("space", " "),
        ("escape", "\u{1b}"),
        ("delete", "\u{8}"),
        ("plus", "+"),
        ("up", KeymapRules.upArrow),
        ("down", KeymapRules.downArrow),
        ("left", KeymapRules.leftArrow),
        ("right", KeymapRules.rightArrow),
    ]

    private static func token(for modifier: DamselCommandShortcut.Modifier) -> String {
        switch modifier {
        case .control:
            return "ctrl"
        case .option:
            return "opt"
        case .shift:
            return "shift"
        case .command:
            return "cmd"
        }
    }

    public static func encode(_ shortcut: DamselCommandShortcut) -> String {
        var parts: [String] = []
        for modifier in DamselCommandShortcut.Modifier.systemOrder where shortcut.modifiers.contains(modifier) {
            parts.append(token(for: modifier))
        }
        let keyName = namedKeys.first(where: { $0.key == shortcut.keyEquivalent })?.name
        parts.append(keyName ?? shortcut.keyEquivalent)
        return parts.joined(separator: "+")
    }

    /// The shortcut of a stored text, nil when the text is no shortcut.
    public static func decode(_ text: String) -> DamselCommandShortcut? {
        let parts = text.split(separator: "+", omittingEmptySubsequences: false).map(String.init)
        guard let keyToken = parts.last, !keyToken.isEmpty else {
            return nil
        }
        var modifiers: Set<DamselCommandShortcut.Modifier> = []
        for part in parts.dropLast() {
            guard let modifier = DamselCommandShortcut.Modifier.systemOrder.first(where: { token(for: $0) == part }),
                  !modifiers.contains(modifier)
            else {
                return nil
            }
            modifiers.insert(modifier)
        }
        let key: String
        if let named = namedKeys.first(where: { $0.name == keyToken }) {
            key = named.key
        } else if keyToken.unicodeScalars.count == 1,
                  let normalized = KeyRecording.normalizedKey(keyToken),
                  normalized == keyToken.lowercased(),
                  namedKeys.first(where: { $0.key == normalized }) == nil {
            // A key with a name is stored by its name only.
            key = normalized
        } else {
            return nil
        }
        return DamselCommandShortcut(key, modifiers: modifiers)
    }
}

/// Turns a key the user pressed into a shortcut. The view reads the key
/// from the event; this part needs no event, so it can be tested.
public enum KeyRecording {
    public enum Outcome: Equatable, Sendable {
        case shortcut(DamselCommandShortcut)
        /// Escape alone ends the recording without a change.
        case cancel
        /// A key that cannot be a shortcut, such as a modifier alone or a
        /// function key.
        case ignore
    }

    /// `characters` is the text of the key without modifiers, as
    /// `NSEvent.characters(byApplyingModifiers: [])` gives it.
    public static func outcome(
        characters: String?,
        modifiers: Set<DamselCommandShortcut.Modifier>
    ) -> Outcome {
        guard let characters, let key = normalizedKey(characters) else {
            return .ignore
        }
        if key == "\u{1b}", modifiers.isEmpty {
            return .cancel
        }
        return .shortcut(DamselCommandShortcut(key, modifiers: modifiers))
    }

    /// The key as a menu item takes it: one character, a letter in small
    /// case. Enter is Return, and the Delete key is Backspace. Nil for no character,
    /// several, a control character, or a function key other than an
    /// arrow.
    static func normalizedKey(_ characters: String) -> String? {
        let scalars = characters.unicodeScalars
        guard scalars.count == 1, let scalar = scalars.first else {
            return nil
        }
        switch scalar.value {
        case 0x03, 0x0d:
            return "\r"
        case 0x08, 0x7f:
            // The Delete key arrives as 0x7F. A menu item takes 0x08
            // for it; 0x7F there is Forward Delete.
            return "\u{8}"
        case 0x09:
            return "\t"
        case 0x1b:
            return "\u{1b}"
        case 0x20:
            return " "
        case 0xF700...0xF703:
            return characters
        case 0x00...0x1f, 0x80...0x9f, 0xF704...0xF8FF:
            return nil
        default:
            let lowered = characters.lowercased()
            return lowered.unicodeScalars.count == 1 ? lowered : characters
        }
    }
}

/// The shortcuts of the commands: the defaults of the registry with the
/// choices of the user over them.
public struct Keymap: Equatable, Sendable {
    /// The commands whose shortcut is not the default. A command whose
    /// choice equals its default has no entry.
    public private(set) var overrides: [DamselCommandID: KeymapOverride]

    /// The keymap of the defaults.
    public init() {
        overrides = [:]
    }

    init(overrides: [DamselCommandID: KeymapOverride]) {
        self.overrides = overrides
    }

    private static let defaultShortcuts: [DamselCommandID: DamselCommandShortcut] = {
        var shortcuts: [DamselCommandID: DamselCommandShortcut] = [:]
        for descriptor in DamselCommandRegistry.all {
            if let shortcut = descriptor.shortcut, shortcuts[descriptor.id] == nil {
                shortcuts[descriptor.id] = shortcut
            }
        }
        return shortcuts
    }()

    /// The shortcut of the registry.
    public static func defaultShortcut(for commandID: DamselCommandID) -> DamselCommandShortcut? {
        defaultShortcuts[commandID]
    }

    /// The shortcut the command has now. Nil when it has none.
    public func shortcut(for commandID: DamselCommandID) -> DamselCommandShortcut? {
        switch overrides[commandID] {
        case .some(.shortcut(let shortcut)):
            return shortcut
        case .some(.cleared):
            return nil
        case .none:
            return Self.defaultShortcut(for: commandID)
        }
    }

    /// True when the command does not have its default shortcut.
    public func isCustomized(_ commandID: DamselCommandID) -> Bool {
        overrides[commandID] != nil
    }

    /// The descriptor of the registry with the shortcut the command has
    /// now. The menus and the palette show this one.
    public func descriptor(for commandID: DamselCommandID) -> DamselCommandDescriptor {
        DamselCommandRegistry.descriptor(for: commandID).withShortcut(shortcut(for: commandID))
    }

    /// Every command of the registry, in its order, with the shortcut it
    /// has now.
    public var descriptors: [DamselCommandDescriptor] {
        DamselCommandRegistry.all.map { $0.withShortcut(shortcut(for: $0.id)) }
    }

    /// The commands whose title, menu, id or shortcut has every word of
    /// the query. An empty query gives every command.
    public func descriptors(matching query: String) -> [DamselCommandDescriptor] {
        let tokens = SearchText.tokens(query)
        let all = descriptors
        guard !tokens.isEmpty else {
            return all
        }
        return all.filter { descriptor in
            var fields = [
                SearchText.normalize(descriptor.title),
                SearchText.normalize(descriptor.menuPath.joined(separator: " ")),
                SearchText.normalize(descriptor.id.rawValue),
            ]
            if let shortcut = descriptor.shortcut {
                fields.append(SearchText.normalize(shortcut.displayText))
            }
            return SearchText.matchesAllTokens(tokens, in: fields)
        }
    }

    /// The command other than `commandID` that has the shortcut now.
    public func command(using shortcut: DamselCommandShortcut, except commandID: DamselCommandID) -> DamselCommandID? {
        DamselCommandRegistry.all.first { descriptor in
            descriptor.id != commandID && self.shortcut(for: descriptor.id) == shortcut
        }?.id
    }

    /// Why the command cannot have the shortcut, nil when it can.
    public func conflict(for shortcut: DamselCommandShortcut, assigningTo commandID: DamselCommandID) -> KeymapConflict? {
        if let item = KeymapRules.fixedCommands[commandID] {
            return shortcut == self.shortcut(for: commandID) ? nil : .fixedCommand(item)
        }
        if let conflict = KeymapRules.conflict(for: shortcut) {
            return conflict
        }
        if let other = command(using: shortcut, except: commandID) {
            if let item = KeymapRules.fixedCommands[other] {
                return .standardMenuItem(item)
            }
            return .otherCommand(other)
        }
        return nil
    }

    /// Gives the command the shortcut. A conflict refuses it and changes
    /// nothing, except that `moving` takes the shortcut from the other
    /// command that has it. Returns the conflict that refused it.
    @discardableResult
    public mutating func assign(
        _ shortcut: DamselCommandShortcut,
        to commandID: DamselCommandID,
        moving: Bool = false
    ) -> KeymapConflict? {
        if let conflict = conflict(for: shortcut, assigningTo: commandID) {
            guard moving, case .otherCommand(let other) = conflict else {
                return conflict
            }
            set(nil, for: other)
        }
        set(shortcut, for: commandID)
        return nil
    }

    /// The command has no shortcut.
    public mutating func clear(_ commandID: DamselCommandID) {
        set(nil, for: commandID)
    }

    /// Gives the command its default shortcut back. When another command
    /// has it now, this is refused like `assign`, or moved.
    @discardableResult
    public mutating func reset(_ commandID: DamselCommandID, moving: Bool = false) -> KeymapConflict? {
        guard let shortcut = Self.defaultShortcut(for: commandID) else {
            overrides[commandID] = nil
            return nil
        }
        return assign(shortcut, to: commandID, moving: moving)
    }

    /// Every command has its default shortcut.
    public mutating func resetAll() {
        overrides = [:]
    }

    private mutating func set(_ shortcut: DamselCommandShortcut?, for commandID: DamselCommandID) {
        guard !KeymapRules.isFixed(commandID) else {
            return
        }
        if shortcut == Self.defaultShortcut(for: commandID) {
            overrides[commandID] = nil
        } else if let shortcut {
            overrides[commandID] = .shortcut(shortcut)
        } else {
            overrides[commandID] = .cleared
        }
    }

    // MARK: Storage

    /// The value for the defaults database: the command id and the
    /// stored text of each entry.
    public var storedValue: [String: String] {
        var value: [String: String] = [:]
        for (commandID, entry) in overrides {
            switch entry {
            case .shortcut(let shortcut):
                value[commandID.rawValue] = KeymapCodec.encode(shortcut)
            case .cleared:
                value[commandID.rawValue] = KeymapCodec.clearedValue
            }
        }
        return value
    }

    /// The keymap of a stored value. An entry that cannot be read, that
    /// names no command, that breaks a rule or that gives two commands
    /// the same shortcut is left out: its command has the default. A
    /// value that is no dictionary gives the defaults.
    public init(storedValue: Any?) {
        var entries: [DamselCommandID: KeymapOverride] = [:]
        if let stored = storedValue as? [String: Any] {
            for (rawID, rawValue) in stored {
                guard let commandID = DamselCommandID(rawValue: rawID),
                      !KeymapRules.isFixed(commandID),
                      let text = rawValue as? String
                else {
                    continue
                }
                if text == KeymapCodec.clearedValue {
                    if Self.defaultShortcut(for: commandID) != nil {
                        entries[commandID] = .cleared
                    }
                    continue
                }
                guard let shortcut = KeymapCodec.decode(text),
                      KeymapRules.conflict(for: shortcut) == nil,
                      shortcut != Self.defaultShortcut(for: commandID)
                else {
                    continue
                }
                entries[commandID] = .shortcut(shortcut)
            }
        }
        Self.dropSharedShortcuts(&entries)
        overrides = entries
    }

    /// Leaves out the entries of commands that share a shortcut, until
    /// no two commands do. The defaults share none, so this ends.
    private static func dropSharedShortcuts(_ entries: inout [DamselCommandID: KeymapOverride]) {
        while true {
            let keymap = Keymap(overrides: entries)
            var holders: [String: [DamselCommandID]] = [:]
            for descriptor in DamselCommandRegistry.all {
                if let shortcut = keymap.shortcut(for: descriptor.id) {
                    holders[KeymapCodec.encode(shortcut), default: []].append(descriptor.id)
                }
            }
            var dropped = false
            for commandIDs in holders.values where commandIDs.count > 1 {
                for commandID in commandIDs where entries[commandID] != nil {
                    entries[commandID] = nil
                    dropped = true
                }
            }
            if !dropped {
                return
            }
        }
    }

    // MARK: Tooltips

    /// The tooltip of the find status, with the shortcuts of Find Next
    /// and Find Previous now.
    public var findMatchesHelp: String {
        "\(Self.titled("Find Next", shortcut(for: .findNext))) and \(Self.titled("Find Previous", shortcut(for: .findPrevious))) step through the matches."
    }

    private static func titled(_ title: String, _ shortcut: DamselCommandShortcut?) -> String {
        guard let shortcut else {
            return title
        }
        return "\(title) (\(shortcut.displayText))"
    }
}

extension DamselCommandDescriptor {
    /// The same command with another shortcut.
    func withShortcut(_ shortcut: DamselCommandShortcut?) -> DamselCommandDescriptor {
        DamselCommandDescriptor(
            id: id,
            title: title,
            menuPath: menuPath,
            shortcut: shortcut,
            notificationName: notificationName
        )
    }
}

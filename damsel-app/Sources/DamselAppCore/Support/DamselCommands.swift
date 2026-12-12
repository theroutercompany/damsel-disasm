import Foundation

public enum DamselCommandID: String, CaseIterable, Codable, Sendable {
    case openBinary = "app.open_binary"
    case openProject = "app.open_project"
    case showCommandPalette = "app.show_command_palette"
    case revealBinary = "app.reveal_binary"
    case copyBinaryPath = "app.copy_binary_path"
    case reloadFile = "app.reload_file"
    case exportFunctionListing = "file.export_function_listing"
    case runDisassembly = "analysis.disassemble"
    case refreshDisassembly = "analysis.refresh_disassembly"
    case cancelAnalysis = "analysis.cancel"
    case navigateBack = "navigation.back"
    case navigateForward = "navigation.forward"
    case focusInstructionFilter = "navigation.focus_instruction_filter"
    case clearInstructionFilter = "navigation.clear_instruction_filter"
    case findNext = "navigation.find_next"
    case findPrevious = "navigation.find_previous"
    case followTarget = "navigation.follow_target"
    case showInHex = "navigation.show_in_hex"
    case toggleBookmark = "navigation.toggle_bookmark"
    case renameBookmark = "navigation.rename_bookmark"
    case nextBookmark = "navigation.next_bookmark"
    case previousBookmark = "navigation.previous_bookmark"
    case showReferences = "navigation.references_to"
    case nextReference = "navigation.next_reference"
    case previousReference = "navigation.previous_reference"
    case nextFunction = "navigation.next_function"
    case previousFunction = "navigation.previous_function"
    case nextUnexploredRange = "navigation.next_unexplored_range"
    case previousUnexploredRange = "navigation.previous_unexplored_range"
    case graphSuccessorBlock = "graph.successor_block"
    case graphPredecessorBlock = "graph.predecessor_block"
    case graphNextBlockInLayer = "graph.next_block_in_layer"
    case graphPreviousBlockInLayer = "graph.previous_block_in_layer"
    case goToGraphBlock = "graph.go_to_block"
    case showDisassembly = "view.show_disassembly"
    case showPseudocode = "view.show_pseudocode"
    case showGraph = "view.show_graph"
    case showHex = "view.show_hex"
    case togglePseudocodeSplit = "view.toggle_pseudocode_split"
    case toggleSymbolLabels = "view.toggle_symbol_labels"
    case followSelection = "view.follow_selection"
    case copySelectedAddress = "edit.copy_selected_address"
    case copySelectedInstruction = "edit.copy_selected_instruction"
    case copySelectedRow = "edit.copy_selected_row"
    case copySelectedRoute = "edit.copy_selected_route"
    case copyBytes = "edit.copy_bytes"
    case copyBytesAsCArray = "edit.copy_bytes_as_c_array"
    case undoAnnotation = "edit.undo"
    case redoAnnotation = "edit.redo"
    case renameFunction = "edit.rename_function"
    case editFunctionComment = "edit.edit_comment"
    case copyDiagnostics = "help.copy_diagnostics"
    // MARK: - Strings navigator (MAC-F27)
    case showStrings = "view.show_strings"
    case stringXrefs = "navigation.string_xrefs"
    // MARK: - Calls panel (issue 402)
    case showCallers = "navigation.show_callers"
    case showCallees = "navigation.show_callees"
    // MARK: - Search the names of a project (issue 489)
    case searchNames = "view.search_names"
}

public struct DamselCommandShortcut: Equatable, Sendable {
    public enum Modifier: String, CaseIterable, Sendable {
        case command
        case option
        case shift
        case control
    }

    public let keyEquivalent: String
    public let modifiers: Set<Modifier>

    public init(_ keyEquivalent: String, modifiers: Set<Modifier> = [.command]) {
        self.keyEquivalent = keyEquivalent
        self.modifiers = modifiers
    }

    /// The shortcut as the palette shows it, for example "Shift-Cmd-P"
    /// or "Cmd-Return". Modifiers come in the macOS order: Control,
    /// Option, Shift, Command.
    public var displayText: String {
        orderedModifiers.map { $0.shortName + "-" }.joined() + keyName
    }

    /// The shortcut for VoiceOver, for example "Shift Command P".
    public var spokenText: String {
        (orderedModifiers.map { $0.spokenName } + [keyName]).joined(separator: " ")
    }

    private var orderedModifiers: [Modifier] {
        Modifier.systemOrder.filter { modifiers.contains($0) }
    }

    /// A name for keys that have no visible character.
    private var keyName: String {
        switch keyEquivalent {
        case "\r":
            return "Return"
        case "\t":
            return "Tab"
        case " ":
            return "Space"
        case ".":
            return "Period"
        case ",":
            return "Comma"
        case "\u{1b}":
            return "Escape"
        case "\u{8}", "\u{7f}":
            return "Delete"
        // The arrow keys, which a keymap can give a command (MAC-F22).
        case "\u{F700}":
            return "Up Arrow"
        case "\u{F701}":
            return "Down Arrow"
        case "\u{F702}":
            return "Left Arrow"
        case "\u{F703}":
            return "Right Arrow"
        default:
            return keyEquivalent.uppercased()
        }
    }
}

extension DamselCommandShortcut.Modifier {
    static let systemOrder: [DamselCommandShortcut.Modifier] = [.control, .option, .shift, .command]

    var shortName: String {
        switch self {
        case .command:
            return "Cmd"
        case .option:
            return "Opt"
        case .shift:
            return "Shift"
        case .control:
            return "Ctrl"
        }
    }

    var spokenName: String {
        switch self {
        case .command:
            return "Command"
        case .option:
            return "Option"
        case .shift:
            return "Shift"
        case .control:
            return "Control"
        }
    }
}

public struct DamselCommandDescriptor: Equatable, Identifiable, Sendable {
    public let id: DamselCommandID
    public let title: String
    public let menuPath: [String]
    public let shortcut: DamselCommandShortcut?
    private let notificationNameRawValue: String?

    public init(
        id: DamselCommandID,
        title: String,
        menuPath: [String],
        shortcut: DamselCommandShortcut? = nil,
        notificationName: Notification.Name? = nil
    ) {
        self.id = id
        self.title = title
        self.menuPath = menuPath
        self.shortcut = shortcut
        notificationNameRawValue = notificationName?.rawValue
    }

    public var notificationName: Notification.Name? {
        notificationNameRawValue.map { Notification.Name(rawValue: $0) }
    }
}

public struct DamselCommandAvailability: Equatable, Sendable {
    public let isEnabled: Bool
    public let disabledReason: String?

    public init(isEnabled: Bool, disabledReason: String? = nil) {
        self.isEnabled = isEnabled
        self.disabledReason = isEnabled ? nil : disabledReason
    }

    public static let enabled = DamselCommandAvailability(isEnabled: true)

    public static func disabled(_ reason: String) -> DamselCommandAvailability {
        DamselCommandAvailability(isEnabled: false, disabledReason: reason)
    }
}

public enum DamselCommandRegistry {
    public static let all: [DamselCommandDescriptor] = [
        DamselCommandDescriptor(
            id: .openBinary,
            title: "Open Binary...",
            menuPath: ["File"],
            shortcut: DamselCommandShortcut("o"),
            notificationName: .damselOpenBinaryCommand
        ),
        // Opens the folder of an analysed project, which `damsel analyze`
        // writes. The image and the functions come from the project.
        DamselCommandDescriptor(
            id: .openProject,
            title: "Open Project...",
            menuPath: ["File"],
            shortcut: DamselCommandShortcut("o", modifiers: [.command, .shift]),
            notificationName: .damselOpenProjectCommand
        ),
        DamselCommandDescriptor(
            id: .showCommandPalette,
            title: "Show Command Palette",
            menuPath: ["Navigate"],
            shortcut: DamselCommandShortcut("p", modifiers: [.command, .shift]),
            notificationName: .damselShowCommandPaletteCommand
        ),
        DamselCommandDescriptor(
            id: .revealBinary,
            title: "Reveal Binary in Finder",
            menuPath: ["File"]
        ),
        DamselCommandDescriptor(
            id: .copyBinaryPath,
            title: "Copy Binary Path",
            menuPath: ["File"]
        ),
        // Opens the file of the image again, for a file that changed on
        // disk. Not "Reopen": the palette word "open" finds the two Open
        // commands only.
        DamselCommandDescriptor(
            id: .reloadFile,
            title: "Reload File",
            menuPath: ["File"]
        ),
        // Opens a sheet with the listing of the function that holds the
        // selected instruction, as text or Markdown, to copy or to save
        // (issue 544). It has no shortcut.
        DamselCommandDescriptor(
            id: .exportFunctionListing,
            title: "Export Function Listing...",
            menuPath: ["File"]
        ),
        DamselCommandDescriptor(
            id: .runDisassembly,
            title: "Disassemble",
            menuPath: ["Analyze"],
            shortcut: DamselCommandShortcut("\r"),
            notificationName: .damselRunDisassemblyCommand
        ),
        DamselCommandDescriptor(
            id: .refreshDisassembly,
            title: "Refresh Disassembly",
            menuPath: ["Analyze"],
            shortcut: DamselCommandShortcut("r")
        ),
        DamselCommandDescriptor(
            id: .cancelAnalysis,
            title: "Cancel Analysis",
            menuPath: ["Analyze"],
            shortcut: DamselCommandShortcut(".")
        ),
        DamselCommandDescriptor(
            id: .navigateBack,
            title: "Back",
            menuPath: ["Navigate"],
            shortcut: DamselCommandShortcut("[")
        ),
        DamselCommandDescriptor(
            id: .navigateForward,
            title: "Forward",
            menuPath: ["Navigate"],
            shortcut: DamselCommandShortcut("]")
        ),
        DamselCommandDescriptor(
            id: .focusInstructionFilter,
            title: "Find in Instructions",
            menuPath: ["Navigate"],
            shortcut: DamselCommandShortcut("f"),
            notificationName: .damselFocusInstructionFilterCommand
        ),
        DamselCommandDescriptor(
            id: .clearInstructionFilter,
            title: "Clear Instruction Filter",
            menuPath: ["Navigate"],
            shortcut: DamselCommandShortcut("f", modifiers: [.command, .shift]),
            notificationName: .damselClearInstructionFilterCommand
        ),
        // Find mode marks the matching rows; these step through them.
        DamselCommandDescriptor(
            id: .findNext,
            title: "Find Next",
            menuPath: ["Navigate"],
            shortcut: DamselCommandShortcut("g")
        ),
        DamselCommandDescriptor(
            id: .findPrevious,
            title: "Find Previous",
            menuPath: ["Navigate"],
            shortcut: DamselCommandShortcut("g", modifiers: [.command, .shift])
        ),
        // Return follows a target in the listing itself. A menu item with
        // a plain Return shortcut would take the key from every text field.
        DamselCommandDescriptor(
            id: .followTarget,
            title: "Follow Target",
            menuPath: ["Navigate"]
        ),
        DamselCommandDescriptor(
            id: .showInHex,
            title: "Show in Hex",
            menuPath: ["Navigate"],
            shortcut: DamselCommandShortcut("h", modifiers: [.command, .shift])
        ),
        // Named bookmarks on instructions (MAC-F11).
        DamselCommandDescriptor(
            id: .toggleBookmark,
            title: "Toggle Bookmark",
            menuPath: ["Navigate"],
            shortcut: DamselCommandShortcut("d")
        ),
        DamselCommandDescriptor(
            id: .renameBookmark,
            title: "Rename Bookmark...",
            menuPath: ["Navigate"]
        ),
        // Option makes the Find Next and Find Previous keys step through
        // the bookmarks.
        DamselCommandDescriptor(
            id: .nextBookmark,
            title: "Next Bookmark",
            menuPath: ["Navigate"],
            shortcut: DamselCommandShortcut("g", modifiers: [.command, .option])
        ),
        DamselCommandDescriptor(
            id: .previousBookmark,
            title: "Previous Bookmark",
            menuPath: ["Navigate"],
            shortcut: DamselCommandShortcut("g", modifiers: [.command, .option, .shift])
        ),
        // Lists the references to the selected instruction in the open
        // project (MAC-F10). X does the same in the listing itself. A
        // menu item with a plain X shortcut would take the key from
        // every text field.
        DamselCommandDescriptor(
            id: .showReferences,
            title: "References to Selected Address",
            menuPath: ["Navigate"]
        ),
        // Control makes the Find Next and Find Previous keys step through
        // the listed references.
        DamselCommandDescriptor(
            id: .nextReference,
            title: "Next Reference",
            menuPath: ["Navigate"],
            shortcut: DamselCommandShortcut("g", modifiers: [.command, .control])
        ),
        DamselCommandDescriptor(
            id: .previousReference,
            title: "Previous Reference",
            menuPath: ["Navigate"],
            shortcut: DamselCommandShortcut("g", modifiers: [.command, .control, .shift])
        ),
        // Go to the next or the previous function of the open project
        // (MAC-F30). Control with an arrow alone is Mission Control and
        // the windows of the app, so the keys have Command too.
        DamselCommandDescriptor(
            id: .nextFunction,
            title: "Next Function",
            menuPath: ["Navigate"],
            shortcut: DamselCommandShortcut("\u{F701}", modifiers: [.command, .control])
        ),
        DamselCommandDescriptor(
            id: .previousFunction,
            title: "Previous Function",
            menuPath: ["Navigate"],
            shortcut: DamselCommandShortcut("\u{F700}", modifiers: [.command, .control])
        ),
        // Go to the next or the previous unexplored range of the section
        // that holds the selected instruction (issue 538). The menu has
        // no shortcut for them yet.
        DamselCommandDescriptor(
            id: .nextUnexploredRange,
            title: "Next Unexplored Range",
            menuPath: ["Navigate"]
        ),
        DamselCommandDescriptor(
            id: .previousUnexploredRange,
            title: "Previous Unexplored Range",
            menuPath: ["Navigate"]
        ),
        // Move the selected block of the graph and go to it (MAC-F09).
        // The arrow keys and Return do the same while the graph has the
        // keyboard. A menu item with a plain arrow or Return shortcut
        // would take the key from the listing and from every text field.
        DamselCommandDescriptor(
            id: .graphSuccessorBlock,
            title: "Successor Block",
            menuPath: ["Navigate"]
        ),
        DamselCommandDescriptor(
            id: .graphPredecessorBlock,
            title: "Predecessor Block",
            menuPath: ["Navigate"]
        ),
        DamselCommandDescriptor(
            id: .graphNextBlockInLayer,
            title: "Next Block in Layer",
            menuPath: ["Navigate"]
        ),
        DamselCommandDescriptor(
            id: .graphPreviousBlockInLayer,
            title: "Previous Block in Layer",
            menuPath: ["Navigate"]
        ),
        DamselCommandDescriptor(
            id: .goToGraphBlock,
            title: "Go to Block",
            menuPath: ["Navigate"]
        ),
        DamselCommandDescriptor(
            id: .showDisassembly,
            title: "Show Disassembly",
            menuPath: ["View"],
            shortcut: DamselCommandShortcut("1")
        ),
        DamselCommandDescriptor(
            id: .showPseudocode,
            title: "Show Pseudocode",
            menuPath: ["View"],
            shortcut: DamselCommandShortcut("2")
        ),
        DamselCommandDescriptor(
            id: .showGraph,
            title: "Show Graph",
            menuPath: ["View"],
            shortcut: DamselCommandShortcut("3")
        ),
        DamselCommandDescriptor(
            id: .showHex,
            title: "Show Hex",
            menuPath: ["View"],
            shortcut: DamselCommandShortcut("4")
        ),
        // Shows the pseudocode beside the listing, or hides it (MAC-F07).
        DamselCommandDescriptor(
            id: .togglePseudocodeSplit,
            title: "Split Listing and Pseudocode",
            menuPath: ["View"],
            shortcut: DamselCommandShortcut("2", modifiers: [.command, .option])
        ),
        // Shows the label lines of the listing, or hides them (MAC-F13).
        DamselCommandDescriptor(
            id: .toggleSymbolLabels,
            title: "Show Symbol Labels",
            menuPath: ["View"]
        ),
        // The pseudocode and the graph on screen load the function of the
        // selected instruction (MAC-F08). Settings has the same choice.
        DamselCommandDescriptor(
            id: .followSelection,
            title: "Follow the Selection",
            menuPath: ["View"]
        ),
        DamselCommandDescriptor(
            id: .copySelectedAddress,
            title: "Copy Selected Address",
            menuPath: ["Edit"]
        ),
        DamselCommandDescriptor(
            id: .copySelectedInstruction,
            title: "Copy Selected Instruction",
            menuPath: ["Edit"]
        ),
        DamselCommandDescriptor(
            id: .copySelectedRow,
            title: "Copy Selected Row",
            menuPath: ["Edit"]
        ),
        DamselCommandDescriptor(
            id: .copySelectedRoute,
            title: "Copy Selected Route",
            menuPath: ["Edit"]
        ),
        // The Copy As forms of the context menu, for the selected
        // instruction, with no default key.
        DamselCommandDescriptor(
            id: .copyBytes,
            title: "Copy as Hex Bytes",
            menuPath: ["Edit"]
        ),
        DamselCommandDescriptor(
            id: .copyBytesAsCArray,
            title: "Copy as C Array",
            menuPath: ["Edit"]
        ),
        // Undo and Redo of the renames and comments of the open project
        // (MAC-F14). While a text field is edited, the same keys undo
        // and redo the typing.
        DamselCommandDescriptor(
            id: .undoAnnotation,
            title: "Undo",
            menuPath: ["Edit"],
            shortcut: DamselCommandShortcut("z")
        ),
        DamselCommandDescriptor(
            id: .redoAnnotation,
            title: "Redo",
            menuPath: ["Edit"],
            shortcut: DamselCommandShortcut("z", modifiers: [.command, .shift])
        ),
        // Both act on the function that holds the selected instruction.
        // They have no shortcut: a plain key would go to the text fields.
        DamselCommandDescriptor(
            id: .renameFunction,
            title: "Rename Function...",
            menuPath: ["Edit"]
        ),
        DamselCommandDescriptor(
            id: .editFunctionComment,
            title: "Edit Comment...",
            menuPath: ["Edit"]
        ),
        DamselCommandDescriptor(
            id: .copyDiagnostics,
            title: "Copy Diagnostics",
            menuPath: ["Help"],
            // Option-Command-D shows and hides the Dock (MAC-D20).
            shortcut: DamselCommandShortcut("d", modifiers: [.command, .option, .control])
        ),
        // MARK: - Strings navigator (MAC-F27)
        // Shows the strings of the open project beside its functions.
        DamselCommandDescriptor(
            id: .showStrings,
            title: "Show Strings",
            menuPath: ["View"],
            shortcut: DamselCommandShortcut("s", modifiers: [.command, .option])
        ),
        // Lists the references to the string that was selected in the
        // Strings list, in the References panel. The title says Xrefs:
        // the References commands act on the selected instruction.
        DamselCommandDescriptor(
            id: .stringXrefs,
            title: "Xrefs to Selected String",
            menuPath: ["Navigate"]
        ),
        // List the callers or the callees of the function that holds
        // the selected instruction, in the Calls panel. They have no
        // shortcut: a free one is not worth the risk of a clash with
        // the keymap rules.
        DamselCommandDescriptor(
            id: .showCallers,
            title: "Show Callers",
            menuPath: ["Navigate"]
        ),
        DamselCommandDescriptor(
            id: .showCallees,
            title: "Show Callees",
            menuPath: ["Navigate"]
        ),
        // Shows the Search list beside the Functions and Strings lists.
        // It has no shortcut: a free one is not worth the risk of a clash
        // with the keymap rules.
        DamselCommandDescriptor(
            id: .searchNames,
            title: "Search Names",
            menuPath: ["View"]
        ),
    ]

    public static func descriptor(for id: DamselCommandID) -> DamselCommandDescriptor {
        guard let descriptor = all.first(where: { $0.id == id }) else {
            preconditionFailure("Missing Damsel command descriptor for \(id.rawValue)")
        }
        return descriptor
    }
}

public enum NavigationDirection: Equatable, Sendable {
    case back
    case forward
}

/// Maps the extra mouse buttons and the swipe gesture to Back and Forward.
public enum NavigationGesture {
    /// Mouse buttons 4 and 5 arrive with the button numbers 3 and 4.
    public static func direction(forMouseButton buttonNumber: Int) -> NavigationDirection? {
        switch buttonNumber {
        case 3:
            return .back
        case 4:
            return .forward
        default:
            return nil
        }
    }

    /// A swipe event has a positive horizontal delta for Back and a
    /// negative one for Forward.
    public static func direction(forSwipeDeltaX deltaX: Double) -> NavigationDirection? {
        if deltaX > 0 {
            return .back
        }
        if deltaX < 0 {
            return .forward
        }
        return nil
    }
}

public extension Notification.Name {
    static let damselOpenBinaryCommand = Notification.Name("DamselOpenBinaryCommand")
    static let damselOpenProjectCommand = Notification.Name("DamselOpenProjectCommand")
    static let damselShowCommandPaletteCommand = Notification.Name("DamselShowCommandPaletteCommand")
    static let damselRunDisassemblyCommand = Notification.Name("DamselRunDisassemblyCommand")
    static let damselFocusInstructionFilterCommand = Notification.Name("DamselFocusInstructionFilterCommand")
    static let damselFocusProjectSearchCommand = Notification.Name("DamselFocusProjectSearchCommand")
    static let damselClearInstructionFilterCommand = Notification.Name("DamselClearInstructionFilterCommand")
}

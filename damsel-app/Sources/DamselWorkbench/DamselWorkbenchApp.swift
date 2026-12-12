import AppKit
import Combine
import DamselAppCore
import SwiftUI

@main
@MainActor
final class DamselWorkbenchApplication: NSObject, NSApplicationDelegate, NSMenuDelegate, NSMenuItemValidation {
    private static var retainedDelegate: DamselWorkbenchApplication?

    private lazy var store = WorkbenchStore(recordRecentDocument: { url in
        NSDocumentController.shared.noteNewRecentDocumentURL(url)
    })
    private let openRecentMenu = NSMenu(title: "Open Recent")
    private let editCommandsMenu = NSMenu(title: "Edit")
    private var undoMenuItem: NSMenuItem?
    private var redoMenuItem: NSMenuItem?
    private var mainWindowController: NSWindowController?
    /// The one Settings window (MAC-F21). It is made when first shown.
    private var settingsWindowController: NSWindowController?
    private var appearanceObservation: AnyCancellable?
    /// The menu item of each command, which takes the shortcut of the
    /// keymap (MAC-F22).
    private var commandMenuItems: [DamselCommandID: NSMenuItem] = [:]
    private var keymapObservation: AnyCancellable?
    private var openedLaunchFile = false
    /// A file that Finder opened before the launch decided about the
    /// last session (MAC-F12).
    private var openedFileBeforeRestore = false
    private var decidedLastSession = false
    private var navigationGestureMonitor: Any?
    /// The name the frame of the main window is kept under, so the
    /// window comes back where it was (MAC-F12).
    private static let mainWindowFrameName = "DamselWorkbenchMainWindow"

    static func main() {
        let application = NSApplication.shared
        let delegate = DamselWorkbenchApplication()
        retainedDelegate = delegate
        application.delegate = delegate
        application.setActivationPolicy(.regular)
        application.finishLaunching()
        application.run()
    }

    /// The appearance is set before a file that launched the app opens
    /// the first window (MAC-F21).
    func applicationWillFinishLaunching(_ notification: Notification) {
        followAppearancePreference()
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        installMainMenu()
        followKeymap()
        installNavigationGestureMonitor()
        followAppearancePreference()
        DispatchQueue.main.async { [weak self] in
            guard let self else {
                return
            }
            self.openMainWindow()
            self.openLaunchFileIfNeeded()
            self.restoreLastSessionIfNeeded()
        }
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        openMainWindow()
        return true
    }

    func application(_ sender: NSApplication, openFiles filenames: [String]) {
        guard let filename = filenames.first else {
            sender.reply(toOpenOrPrint: .failure)
            return
        }

        if !decidedLastSession {
            openedFileBeforeRestore = true
        }
        openMainWindow()
        sender.reply(toOpenOrPrint: .success)
        Task { await store.loadFile(URL(fileURLWithPath: filename)) }
    }

    func applicationWillTerminate(_ notification: Notification) {
        store.saveSession()
        store.shutdown()
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        true
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        if menu === openRecentMenu {
            rebuildOpenRecentMenu()
        } else if menu === editCommandsMenu {
            updateUndoMenuItems()
        }
    }

    func validateMenuItem(_ menuItem: NSMenuItem) -> Bool {
        guard let rawCommandID = menuItem.representedObject as? String,
              let commandID = DamselCommandID(rawValue: rawCommandID)
        else {
            return true
        }
        let availability = store.commandAvailability(for: commandID)
        if let mode = WorkbenchStore.surfaceMode(for: commandID) {
            // The View menu checks the surface on screen.
            menuItem.state = store.surfaceMode == mode ? .on : .off
        }
        if commandID == .togglePseudocodeSplit {
            menuItem.state = store.showsPseudocodeBesideListing ? .on : .off
        }
        if commandID == .toggleSymbolLabels {
            menuItem.state = store.showsSymbolLabels ? .on : .off
        }
        if commandID == .followSelection {
            menuItem.state = store.preferences.followsSelection ? .on : .off
        }
        if let editor = activeTextEditor, commandID == .undoAnnotation || commandID == .redoAnnotation {
            // The item acts on the text that is being typed.
            menuItem.toolTip = nil
            let undoManager = editor.undoManager
            return (commandID == .undoAnnotation ? undoManager?.canUndo : undoManager?.canRedo) ?? false
        }
        menuItem.toolTip = availability.disabledReason
        return availability.isEnabled
    }

    /// The text view that takes the typing in the key window, nil when
    /// none does. A text field is edited through such a view, its field
    /// editor.
    private var activeTextEditor: NSText? {
        guard let editor = NSApp.keyWindow?.firstResponder as? NSText, editor.isEditable else {
            return nil
        }
        return editor
    }

    /// Wires Undo and Redo for what has the keyboard (MAC-F14).
    ///
    /// While text is typed, the items are what AppKit expects: `undo:`
    /// and `redo:` without a target. They go up the responder chain and
    /// the window validates them, so a text field keeps its own undo,
    /// also in a dialog. At any other time the items undo and redo the
    /// renames and comments of the open project.
    ///
    /// AppKit asks for this before it shows the Edit menu and before it
    /// looks for a key equivalent in it.
    private func updateUndoMenuItems() {
        let editsText = activeTextEditor != nil
        wire(undoMenuItem, for: .undoAnnotation, textAction: Selector(("undo:")), editsText: editsText)
        wire(redoMenuItem, for: .redoAnnotation, textAction: Selector(("redo:")), editsText: editsText)
    }

    private func wire(
        _ item: NSMenuItem?,
        for commandID: DamselCommandID,
        textAction: Selector,
        editsText: Bool
    ) {
        guard let item else {
            return
        }
        if editsText {
            item.action = textAction
            item.target = nil
            item.representedObject = nil
            item.toolTip = nil
        } else {
            item.title = DamselCommandRegistry.descriptor(for: commandID).title
            item.action = commandID == .undoAnnotation
                ? #selector(undoAnnotation(_:))
                : #selector(redoAnnotation(_:))
            item.target = self
            item.representedObject = commandID.rawValue
        }
    }

    @objc private func undoAnnotation(_ sender: Any?) {
        if let editor = activeTextEditor {
            // The text got the keyboard after the item was wired.
            editor.undoManager?.undo()
            return
        }
        guard store.commandAvailability(for: .undoAnnotation).isEnabled else {
            NSSound.beep()
            return
        }
        Task { await store.undoAnnotation() }
    }

    @objc private func redoAnnotation(_ sender: Any?) {
        if let editor = activeTextEditor {
            editor.undoManager?.redo()
            return
        }
        guard store.commandAvailability(for: .redoAnnotation).isEnabled else {
            NSSound.beep()
            return
        }
        Task { await store.redoAnnotation() }
    }

    @objc private func renameFunction(_ sender: Any?) {
        guard store.commandAvailability(for: .renameFunction).isEnabled else {
            NSSound.beep()
            return
        }
        FunctionNotePrompt.renameFunctionOfSelection(in: store)
    }

    @objc private func editFunctionComment(_ sender: Any?) {
        guard store.commandAvailability(for: .editFunctionComment).isEnabled else {
            NSSound.beep()
            return
        }
        FunctionNotePrompt.editCommentOfSelection(in: store)
    }

    @objc private func openBinary(_ sender: Any?) {
        openMainWindow()
        NotificationCenter.default.post(name: .damselOpenBinaryCommand, object: nil)
    }

    @objc private func openProject(_ sender: Any?) {
        openMainWindow()
        NotificationCenter.default.post(name: .damselOpenProjectCommand, object: nil)
    }

    @objc private func showCommandPalette(_ sender: Any?) {
        openMainWindow()
        NotificationCenter.default.post(name: .damselShowCommandPaletteCommand, object: nil)
    }

    /// Opens an entry of Open Recent: a project as a project, a binary
    /// as a binary (MAC-F12).
    @objc private func openRecentItem(_ sender: NSMenuItem) {
        guard let item = sender.representedObject as? RecentItem else {
            NSSound.beep()
            return
        }
        openMainWindow()
        Task { await store.openRecentItem(item) }
    }

    @objc private func clearRecentItems(_ sender: Any?) {
        store.clearRecentItems()
        NSDocumentController.shared.clearRecentDocuments(sender)
    }

    @objc private func runDisassembly(_ sender: Any?) {
        guard store.canRunDisassembly else {
            NSSound.beep()
            return
        }
        NotificationCenter.default.post(name: .damselRunDisassemblyCommand, object: nil)
    }

    @objc private func refreshDisassembly(_ sender: Any?) {
        runDisassembly(sender)
    }

    @objc private func cancelOperation(_ sender: Any?) {
        guard store.canCancelOperation else {
            NSSound.beep()
            return
        }
        store.cancelCurrentOperation()
    }

    @objc private func navigateBack(_ sender: Any?) {
        guard store.canNavigateBack else {
            NSSound.beep()
            return
        }
        Task { await store.navigateBack() }
    }

    @objc private func navigateForward(_ sender: Any?) {
        guard store.canNavigateForward else {
            NSSound.beep()
            return
        }
        Task { await store.navigateForward() }
    }

    @objc private func followTarget(_ sender: Any?) {
        guard store.commandAvailability(for: .followTarget).isEnabled else {
            NSSound.beep()
            return
        }
        Task { await store.followSelectedTarget() }
    }

    @objc private func showInHex(_ sender: Any?) {
        guard store.commandAvailability(for: .showInHex).isEnabled else {
            NSSound.beep()
            return
        }
        Task { await store.showSelectedInstructionInHex() }
    }

    @objc private func showSurface(_ sender: NSMenuItem) {
        guard let rawCommandID = sender.representedObject as? String,
              let commandID = DamselCommandID(rawValue: rawCommandID),
              let mode = WorkbenchStore.surfaceMode(for: commandID)
        else {
            NSSound.beep()
            return
        }
        openMainWindow()
        store.showSurface(mode)
    }

    @objc private func togglePseudocodeSplit(_ sender: Any?) {
        openMainWindow()
        store.togglePseudocodeSplit()
    }

    @objc private func toggleSymbolLabels(_ sender: Any?) {
        openMainWindow()
        store.toggleSymbolLabels()
    }

    /// Mouse buttons 4 and 5 and the swipe gesture go back and forward
    /// in the main window (MAC-F05).
    private func installNavigationGestureMonitor() {
        guard navigationGestureMonitor == nil else {
            return
        }
        navigationGestureMonitor = NSEvent.addLocalMonitorForEvents(
            matching: [.otherMouseDown, .swipe]
        ) { [weak self] event in
            // AppKit calls a local monitor on the main thread.
            let handled = MainActor.assumeIsolated {
                self?.handleNavigationGesture(event) ?? false
            }
            return handled ? nil : event
        }
    }

    private func handleNavigationGesture(_ event: NSEvent) -> Bool {
        guard let window = mainWindowController?.window, event.window === window else {
            return false
        }
        let direction: NavigationDirection?
        switch event.type {
        case .otherMouseDown:
            direction = NavigationGesture.direction(forMouseButton: event.buttonNumber)
        case .swipe:
            direction = NavigationGesture.direction(forSwipeDeltaX: Double(event.deltaX))
        default:
            direction = nil
        }
        guard let direction else {
            return false
        }
        // With nowhere to go the event passes on unhandled, without a beep.
        switch direction {
        case .back:
            guard store.canNavigateBack else {
                return false
            }
            navigateBack(nil)
        case .forward:
            guard store.canNavigateForward else {
                return false
            }
            navigateForward(nil)
        }
        return true
    }

    @objc private func focusInstructionFilter(_ sender: Any?) {
        NotificationCenter.default.post(name: .damselFocusInstructionFilterCommand, object: nil)
    }

    @objc private func clearInstructionFilter(_ sender: Any?) {
        NotificationCenter.default.post(name: .damselClearInstructionFilterCommand, object: nil)
    }

    @objc private func findNext(_ sender: Any?) {
        guard store.commandAvailability(for: .findNext).isEnabled else {
            NSSound.beep()
            return
        }
        store.selectFindMatch(.next)
    }

    @objc private func findPrevious(_ sender: Any?) {
        guard store.commandAvailability(for: .findPrevious).isEnabled else {
            NSSound.beep()
            return
        }
        store.selectFindMatch(.previous)
    }

    @objc private func toggleBookmark(_ sender: Any?) {
        guard store.commandAvailability(for: .toggleBookmark).isEnabled else {
            NSSound.beep()
            return
        }
        store.toggleBookmarkOnSelection()
    }

    @objc private func renameBookmark(_ sender: Any?) {
        guard store.commandAvailability(for: .renameBookmark).isEnabled else {
            NSSound.beep()
            return
        }
        BookmarkRenamePrompt.renameSelectedBookmark(in: store)
    }

    @objc private func nextBookmark(_ sender: Any?) {
        guard store.commandAvailability(for: .nextBookmark).isEnabled else {
            NSSound.beep()
            return
        }
        Task { await store.selectBookmark(.next) }
    }

    @objc private func previousBookmark(_ sender: Any?) {
        guard store.commandAvailability(for: .previousBookmark).isEnabled else {
            NSSound.beep()
            return
        }
        Task { await store.selectBookmark(.previous) }
    }

    @objc private func showReferences(_ sender: Any?) {
        guard store.commandAvailability(for: .showReferences).isEnabled else {
            NSSound.beep()
            return
        }
        Task { await store.showReferencesToSelection() }
    }

    @objc private func nextReference(_ sender: Any?) {
        guard store.commandAvailability(for: .nextReference).isEnabled else {
            NSSound.beep()
            return
        }
        Task { await store.selectReference(.next) }
    }

    @objc private func previousReference(_ sender: Any?) {
        guard store.commandAvailability(for: .previousReference).isEnabled else {
            NSSound.beep()
            return
        }
        Task { await store.selectReference(.previous) }
    }

    @objc private func nextFunction(_ sender: Any?) {
        guard store.commandAvailability(for: .nextFunction).isEnabled else {
            NSSound.beep()
            return
        }
        Task { await store.selectFunction(.next) }
    }

    @objc private func previousFunction(_ sender: Any?) {
        guard store.commandAvailability(for: .previousFunction).isEnabled else {
            NSSound.beep()
            return
        }
        Task { await store.selectFunction(.previous) }
    }

    @objc private func exportFunctionListing(_ sender: Any?) {
        guard store.commandAvailability(for: .exportFunctionListing).isEnabled else {
            NSSound.beep()
            return
        }
        Task { await store.exportFunctionListing() }
    }

    @objc private func nextUnexploredRange(_ sender: Any?) {
        guard store.commandAvailability(for: .nextUnexploredRange).isEnabled else {
            NSSound.beep()
            return
        }
        Task { await store.stepUnexploredRange(forward: true) }
    }

    @objc private func previousUnexploredRange(_ sender: Any?) {
        guard store.commandAvailability(for: .previousUnexploredRange).isEnabled else {
            NSSound.beep()
            return
        }
        Task { await store.stepUnexploredRange(forward: false) }
    }

    @objc private func revealLoadedBinary(_ sender: Any?) {
        guard let url = store.selectedFileURL else {
            NSSound.beep()
            return
        }
        NSWorkspace.shared.activateFileViewerSelecting([url])
    }

    @objc private func reloadLoadedFile(_ sender: Any?) {
        guard store.commandAvailability(for: .reloadFile).isEnabled else {
            NSSound.beep()
            return
        }
        Task { await store.reopenFile() }
    }

    @objc private func copyLoadedBinaryPath(_ sender: Any?) {
        guard let url = store.selectedFileURL else {
            NSSound.beep()
            return
        }
        copyToPasteboard(url.path)
    }

    @objc private func copySelectedInstructionAddress(_ sender: Any?) {
        copySelectedInstruction(.address)
    }

    @objc private func copySelectedInstructionText(_ sender: Any?) {
        copySelectedInstruction(.instruction)
    }

    @objc private func copySelectedInstructionRow(_ sender: Any?) {
        copySelectedInstruction(.row)
    }

    @objc private func copySelectedRoute(_ sender: Any?) {
        copySelectedInstruction(.route)
    }

    @objc private func copySelectedBytes(_ sender: Any?) {
        copySelectedInstruction(.bytes)
    }

    @objc private func copySelectedBytesAsCArray(_ sender: Any?) {
        copySelectedInstruction(.bytesAsCArray)
    }

    @objc private func showAboutPanel(_ sender: Any?) {
        NSApp.orderFrontStandardAboutPanel(sender)
    }

    /// Shows the Settings window (MAC-F21). A second call brings the
    /// same window to the front.
    @objc private func showSettings(_ sender: Any?) {
        let controller: NSWindowController
        if let existingController = settingsWindowController {
            controller = existingController
        } else {
            controller = makeSettingsWindowController()
            settingsWindowController = controller
        }
        controller.showWindow(nil)
        controller.window?.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    private func makeSettingsWindowController() -> NSWindowController {
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 520, height: 620),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        window.title = "Settings"
        window.isReleasedWhenClosed = false
        // The window takes the size of its content.
        window.contentViewController = NSHostingController(
            rootView: SettingsView(preferences: store.preferences, keymap: store.keymap)
        )
        window.center()
        return NSWindowController(window: window)
    }

    /// The app has the appearance of the preferences, now and after
    /// each change (MAC-F21). Nil follows the system.
    private func followAppearancePreference() {
        guard appearanceObservation == nil else {
            return
        }
        // The publisher sends the stored choice at once, then each new one.
        appearanceObservation = store.preferences.$appearance.sink { appearance in
            // A preference changes on the main thread.
            MainActor.assumeIsolated {
                NSApp.appearance = appearance.nsAppearance
            }
        }
    }

    @objc private func copyDiagnostics(_ sender: Any?) {
        copyToPasteboard(store.diagnosticsReport)
    }

    private func installMainMenu() {
        let mainMenu = NSMenu()
        mainMenu.addItem(menu("Damsel Workbench", submenu: appMenu()))
        mainMenu.addItem(menu("File", submenu: fileMenu()))
        mainMenu.addItem(menu("Edit", submenu: editMenu()))
        mainMenu.addItem(menu("View", submenu: viewMenu()))
        mainMenu.addItem(menu("Analyze", submenu: analyzeMenu()))
        mainMenu.addItem(menu("Navigate", submenu: navigateMenu()))

        let windowMenu = NSMenu(title: "Window")
        windowMenu.addItem(withTitle: "Minimize", action: #selector(NSWindow.miniaturize(_:)), keyEquivalent: "m")
            .keyEquivalentModifierMask = [.command]
        windowMenu.addItem(withTitle: "Zoom", action: #selector(NSWindow.zoom(_:)), keyEquivalent: "")
        mainMenu.addItem(menu("Window", submenu: windowMenu))
        NSApp.windowsMenu = windowMenu

        let helpMenu = helpMenu()
        mainMenu.addItem(menu("Help", submenu: helpMenu))
        NSApp.helpMenu = helpMenu

        NSApp.mainMenu = mainMenu
    }

    private func appMenu() -> NSMenu {
        let menu = NSMenu(title: "Damsel Workbench")
        menu.addItem(withTitle: "About Damsel Workbench", action: #selector(showAboutPanel(_:)), keyEquivalent: "")
            .target = self
        menu.addItem(.separator())
        let settings = menu.addItem(withTitle: "Settings...", action: #selector(showSettings(_:)), keyEquivalent: ",")
        settings.keyEquivalentModifierMask = [.command]
        settings.target = self
        menu.addItem(.separator())
        let services = NSMenu(title: "Services")
        let servicesItem = menu.addItem(withTitle: "Services", action: nil, keyEquivalent: "")
        servicesItem.submenu = services
        NSApp.servicesMenu = services
        menu.addItem(.separator())
        menu.addItem(withTitle: "Hide Damsel Workbench", action: #selector(NSApplication.hide(_:)), keyEquivalent: "h")
            .keyEquivalentModifierMask = [.command]
        menu.addItem(withTitle: "Hide Others", action: #selector(NSApplication.hideOtherApplications(_:)), keyEquivalent: "h")
            .keyEquivalentModifierMask = [.command, .option]
        menu.addItem(withTitle: "Show All", action: #selector(NSApplication.unhideAllApplications(_:)), keyEquivalent: "")
        menu.addItem(.separator())
        let quit = menu.addItem(withTitle: "Quit Damsel Workbench", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        quit.keyEquivalentModifierMask = [.command]
        return menu
    }

    private func fileMenu() -> NSMenu {
        let menu = NSMenu(title: "File")
        menu.addItem(commandMenuItem(.openBinary, action: #selector(openBinary(_:))))
        menu.addItem(commandMenuItem(.openProject, action: #selector(openProject(_:))))
        let openRecent = menu.addItem(withTitle: "Open Recent", action: nil, keyEquivalent: "")
        openRecentMenu.delegate = self
        openRecent.submenu = openRecentMenu
        menu.addItem(.separator())
        menu.addItem(commandMenuItem(.revealBinary, action: #selector(revealLoadedBinary(_:))))
        menu.addItem(commandMenuItem(.copyBinaryPath, action: #selector(copyLoadedBinaryPath(_:))))
        menu.addItem(commandMenuItem(.reloadFile, action: #selector(reloadLoadedFile(_:))))
        menu.addItem(commandMenuItem(.exportFunctionListing, action: #selector(exportFunctionListing(_:))))
        menu.addItem(.separator())
        menu.addItem(withTitle: "Close Window", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
            .keyEquivalentModifierMask = [.command]
        return menu
    }

    /// The binaries and projects of the store, then the binaries that
    /// only the system list has, from before the store kept projects.
    private func rebuildOpenRecentMenu() {
        openRecentMenu.removeAllItems()
        var entries = store.recentItems.items
        for url in NSDocumentController.shared.recentDocumentURLs where url.isFileURL {
            let entry = RecentItem(kind: .binary, path: url.path)
            if !entries.contains(where: { $0.path == entry.path }) {
                entries.append(entry)
            }
        }
        guard !entries.isEmpty else {
            let item = openRecentMenu.addItem(withTitle: "No Recent Items", action: nil, keyEquivalent: "")
            item.isEnabled = false
            return
        }

        for entry in entries.prefix(RecentItems.limit) {
            let item = openRecentMenu.addItem(
                withTitle: entry.menuTitle.isEmpty ? entry.path : entry.menuTitle,
                action: #selector(openRecentItem(_:)),
                keyEquivalent: ""
            )
            item.representedObject = entry
            item.target = self
            item.toolTip = entry.path
        }

        openRecentMenu.addItem(.separator())
        let clear = openRecentMenu.addItem(
            withTitle: "Clear Menu",
            action: #selector(clearRecentItems(_:)),
            keyEquivalent: ""
        )
        clear.target = self
    }

    private func editMenu() -> NSMenu {
        let menu = editCommandsMenu
        menu.delegate = self
        let undo = commandMenuItem(.undoAnnotation, action: #selector(undoAnnotation(_:)))
        let redo = commandMenuItem(.redoAnnotation, action: #selector(redoAnnotation(_:)))
        undoMenuItem = undo
        redoMenuItem = redo
        menu.addItem(undo)
        menu.addItem(redo)
        menu.addItem(.separator())
        menu.addItem(withTitle: "Cut", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
            .keyEquivalentModifierMask = [.command]
        menu.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
            .keyEquivalentModifierMask = [.command]
        menu.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
            .keyEquivalentModifierMask = [.command]
        menu.addItem(.separator())
        menu.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
            .keyEquivalentModifierMask = [.command]
        menu.addItem(.separator())
        menu.addItem(commandMenuItem(.copySelectedAddress, action: #selector(copySelectedInstructionAddress(_:))))
        menu.addItem(commandMenuItem(.copySelectedInstruction, action: #selector(copySelectedInstructionText(_:))))
        menu.addItem(commandMenuItem(.copySelectedRow, action: #selector(copySelectedInstructionRow(_:))))
        menu.addItem(commandMenuItem(.copySelectedRoute, action: #selector(copySelectedRoute(_:))))
        menu.addItem(commandMenuItem(.copyBytes, action: #selector(copySelectedBytes(_:))))
        menu.addItem(commandMenuItem(.copyBytesAsCArray, action: #selector(copySelectedBytesAsCArray(_:))))
        menu.addItem(.separator())
        menu.addItem(commandMenuItem(.renameFunction, action: #selector(renameFunction(_:))))
        menu.addItem(commandMenuItem(.editFunctionComment, action: #selector(editFunctionComment(_:))))
        return menu
    }

    private func viewMenu() -> NSMenu {
        let menu = NSMenu(title: "View")
        for commandID in [DamselCommandID.showDisassembly, .showPseudocode, .showGraph, .showHex] {
            menu.addItem(commandMenuItem(commandID, action: #selector(showSurface(_:))))
        }
        menu.addItem(.separator())
        menu.addItem(commandMenuItem(.togglePseudocodeSplit, action: #selector(togglePseudocodeSplit(_:))))
        menu.addItem(commandMenuItem(.toggleSymbolLabels, action: #selector(toggleSymbolLabels(_:))))
        menu.addItem(commandMenuItem(.followSelection, action: #selector(toggleFollowSelection(_:))))
        menu.addItem(.separator())
        menu.addItem(commandMenuItem(.showStrings, action: #selector(showStrings(_:))))
        menu.addItem(commandMenuItem(.searchNames, action: #selector(searchNames(_:))))
        return menu
    }

    private func analyzeMenu() -> NSMenu {
        let menu = NSMenu(title: "Analyze")
        menu.addItem(commandMenuItem(.runDisassembly, action: #selector(runDisassembly(_:))))
        menu.addItem(commandMenuItem(.refreshDisassembly, action: #selector(refreshDisassembly(_:))))
        menu.addItem(.separator())
        menu.addItem(commandMenuItem(.cancelAnalysis, action: #selector(cancelOperation(_:))))
        return menu
    }

    private func navigateMenu() -> NSMenu {
        let menu = NSMenu(title: "Navigate")
        menu.addItem(commandMenuItem(.showCommandPalette, action: #selector(showCommandPalette(_:))))
        menu.addItem(.separator())
        menu.addItem(commandMenuItem(.navigateBack, action: #selector(navigateBack(_:))))
        menu.addItem(commandMenuItem(.navigateForward, action: #selector(navigateForward(_:))))
        menu.addItem(commandMenuItem(.followTarget, action: #selector(followTarget(_:))))
        menu.addItem(commandMenuItem(.showInHex, action: #selector(showInHex(_:))))
        menu.addItem(.separator())
        menu.addItem(commandMenuItem(.focusInstructionFilter, action: #selector(focusInstructionFilter(_:))))
        menu.addItem(commandMenuItem(.clearInstructionFilter, action: #selector(clearInstructionFilter(_:))))
        menu.addItem(commandMenuItem(.findNext, action: #selector(findNext(_:))))
        menu.addItem(commandMenuItem(.findPrevious, action: #selector(findPrevious(_:))))
        menu.addItem(.separator())
        menu.addItem(commandMenuItem(.toggleBookmark, action: #selector(toggleBookmark(_:))))
        menu.addItem(commandMenuItem(.renameBookmark, action: #selector(renameBookmark(_:))))
        menu.addItem(commandMenuItem(.nextBookmark, action: #selector(nextBookmark(_:))))
        menu.addItem(commandMenuItem(.previousBookmark, action: #selector(previousBookmark(_:))))
        menu.addItem(.separator())
        menu.addItem(commandMenuItem(.showReferences, action: #selector(showReferences(_:))))
        menu.addItem(commandMenuItem(.nextReference, action: #selector(nextReference(_:))))
        menu.addItem(commandMenuItem(.previousReference, action: #selector(previousReference(_:))))
        menu.addItem(commandMenuItem(.nextFunction, action: #selector(nextFunction(_:))))
        menu.addItem(commandMenuItem(.previousFunction, action: #selector(previousFunction(_:))))
        menu.addItem(commandMenuItem(.nextUnexploredRange, action: #selector(nextUnexploredRange(_:))))
        menu.addItem(commandMenuItem(.previousUnexploredRange, action: #selector(previousUnexploredRange(_:))))
        menu.addItem(commandMenuItem(.stringXrefs, action: #selector(showStringXrefs(_:))))
        menu.addItem(commandMenuItem(.showCallers, action: #selector(showCalls(_:))))
        menu.addItem(commandMenuItem(.showCallees, action: #selector(showCalls(_:))))
        menu.addItem(.separator())
        for commandID in [
            DamselCommandID.graphSuccessorBlock,
            .graphPredecessorBlock,
            .graphNextBlockInLayer,
            .graphPreviousBlockInLayer,
        ] {
            menu.addItem(commandMenuItem(commandID, action: #selector(moveGraphBlockSelection(_:))))
        }
        menu.addItem(commandMenuItem(.goToGraphBlock, action: #selector(goToGraphBlock(_:))))
        return menu
    }

    private func helpMenu() -> NSMenu {
        let menu = NSMenu(title: "Help")
        menu.addItem(commandMenuItem(.copyDiagnostics, action: #selector(copyDiagnostics(_:))))
        return menu
    }

    private func commandMenuItem(_ commandID: DamselCommandID, action: Selector) -> NSMenuItem {
        // The shortcut of the keymap, which is the default of the
        // registry unless the user chose another one (MAC-F22).
        let descriptor = store.keymap.descriptor(for: commandID)
        let item = NSMenuItem(
            title: descriptor.title,
            action: action,
            keyEquivalent: descriptor.shortcut?.keyEquivalent ?? ""
        )
        item.keyEquivalentModifierMask = descriptor.shortcut?.appKitModifierFlags ?? []
        item.target = self
        item.representedObject = commandID.rawValue
        commandMenuItems[commandID] = item
        return item
    }

    private func menu(_ title: String, submenu: NSMenu) -> NSMenuItem {
        let item = NSMenuItem(title: title, action: nil, keyEquivalent: "")
        item.submenu = submenu
        return item
    }

    private func copySelectedInstruction(_ payload: InstructionClipboardPayload) {
        guard let text = store.selectedInstructionClipboardText(payload) else {
            NSSound.beep()
            return
        }
        copyToPasteboard(text)
    }

    private func copyToPasteboard(_ text: String) {
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        if !pasteboard.setString(text, forType: .string) {
            NSSound.beep()
        }
    }

    private func openMainWindow() {
        let controller: NSWindowController
        if let existingController = mainWindowController {
            controller = existingController
        } else {
            controller = makeMainWindowController()
            mainWindowController = controller
        }

        controller.showWindow(nil)
        guard let window = controller.window else {
            return
        }

        window.makeKeyAndOrderFront(nil)
        window.orderFrontRegardless()
        NSApp.activate(ignoringOtherApps: true)
    }

    private func makeMainWindowController() -> NSWindowController {
        // The appearance comes from the preferences (MAC-F21).
        let rootView = ContentView(store: store)
            .frame(minWidth: 1_100, minHeight: 680)

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1_100, height: 732),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        window.title = "Damsel Workbench"
        window.minSize = NSSize(width: 1_100, height: 680)
        window.isReleasedWhenClosed = false
        window.titlebarAppearsTransparent = true
        window.toolbarStyle = .unified
        window.contentViewController = NSHostingController(rootView: rootView)
        recenter(window)
        // The frame of the last launch comes back, and AppKit keeps the
        // frame in the defaults when it changes (MAC-F12).
        _ = window.setFrameUsingName(Self.mainWindowFrameName)
        _ = window.setFrameAutosaveName(Self.mainWindowFrameName)
        return NSWindowController(window: window)
    }

    /// Reopens the last session once, at launch, unless a file opened
    /// the app (MAC-F12).
    private func restoreLastSessionIfNeeded() {
        guard !decidedLastSession else {
            return
        }
        decidedLastSession = true
        let openedFile = openedLaunchFile || openedFileBeforeRestore
        Task { await store.restoreSessionAtLaunch(openedFile: openedFile) }
    }

    private func openLaunchFileIfNeeded() {
        guard !openedLaunchFile, let url = Self.launchFileURL() else {
            return
        }
        openedLaunchFile = true
        Task { await store.loadFile(url) }
    }

    private static func launchFileURL() -> URL? {
        let arguments = ProcessInfo.processInfo.arguments.dropFirst()
        for argument in arguments where !argument.hasPrefix("-") {
            let url = URL(fileURLWithPath: argument)
            if FileManager.default.isReadableFile(atPath: url.path) {
                return url
            }
        }
        return nil
    }

    private func recenter(_ window: NSWindow) {
        guard let visibleFrame = NSScreen.main?.visibleFrame else {
            return
        }
        let frame = window.frame
        let origin = NSPoint(
            x: visibleFrame.midX - frame.width / 2,
            y: visibleFrame.midY - frame.height / 2
        )
        window.setFrameOrigin(origin)
    }
}

// MARK: - Follow the selection and graph blocks (MAC-F08, MAC-F09)

extension DamselWorkbenchApplication {
    @objc private func toggleFollowSelection(_ sender: Any?) {
        store.toggleFollowSelection()
    }

    @objc private func moveGraphBlockSelection(_ sender: NSMenuItem) {
        guard let rawCommandID = sender.representedObject as? String,
              let commandID = DamselCommandID(rawValue: rawCommandID),
              let move = WorkbenchStore.graphMove(for: commandID),
              store.commandAvailability(for: commandID).isEnabled
        else {
            NSSound.beep()
            return
        }
        store.moveGraphSelection(move)
    }

    @objc private func goToGraphBlock(_ sender: Any?) {
        guard store.commandAvailability(for: .goToGraphBlock).isEnabled else {
            NSSound.beep()
            return
        }
        Task { _ = await store.openSelectedGraphBlock() }
    }
}

// MARK: - Keymap (MAC-F22)

extension DamselWorkbenchApplication {
    /// The menu items of the commands take each new shortcut of the
    /// keymap that Settings records.
    private func followKeymap() {
        guard keymapObservation == nil else {
            return
        }
        // The publisher sends the keymap at once, then each new one.
        keymapObservation = store.keymap.$current.sink { [weak self] keymap in
            guard let self else {
                return
            }
            // The keymap changes on the main thread.
            MainActor.assumeIsolated {
                self.applyKeymap(keymap)
            }
        }
    }

    private func applyKeymap(_ keymap: Keymap) {
        for (commandID, item) in commandMenuItems {
            let shortcut = keymap.shortcut(for: commandID)
            item.keyEquivalent = shortcut?.keyEquivalent ?? ""
            item.keyEquivalentModifierMask = shortcut?.appKitModifierFlags ?? []
        }
    }
}

// MARK: - Strings navigator (MAC-F27)

extension DamselWorkbenchApplication {
    @objc private func showStrings(_ sender: Any?) {
        guard store.commandAvailability(for: .showStrings).isEnabled else {
            NSSound.beep()
            return
        }
        openMainWindow()
        Task { await store.showStrings() }
    }

    @objc private func showStringXrefs(_ sender: Any?) {
        guard store.commandAvailability(for: .stringXrefs).isEnabled else {
            NSSound.beep()
            return
        }
        Task { await store.showReferencesToSelectedString() }
    }
}

// MARK: - Search the names of a project (issue 489)

extension DamselWorkbenchApplication {
    @objc private func searchNames(_ sender: Any?) {
        guard store.commandAvailability(for: .searchNames).isEnabled else {
            NSSound.beep()
            return
        }
        openMainWindow()
        Task { await store.showSearch() }
    }
}

// MARK: - Calls panel (issue 402)

extension DamselWorkbenchApplication {
    /// Show Callers and Show Callees: the menu item says which.
    @objc private func showCalls(_ sender: NSMenuItem) {
        guard let rawCommandID = sender.representedObject as? String,
              let commandID = DamselCommandID(rawValue: rawCommandID),
              let direction = CallDirection(command: commandID),
              store.commandAvailability(for: commandID).isEnabled
        else {
            NSSound.beep()
            return
        }
        openMainWindow()
        Task { await store.showCalls(direction) }
    }
}

private extension DamselCommandShortcut {
    var appKitModifierFlags: NSEvent.ModifierFlags {
        var flags: NSEvent.ModifierFlags = []
        for modifier in modifiers {
            switch modifier {
            case .command:
                flags.insert(.command)
            case .option:
                flags.insert(.option)
            case .shift:
                flags.insert(.shift)
            case .control:
                flags.insert(.control)
            }
        }
        return flags
    }
}

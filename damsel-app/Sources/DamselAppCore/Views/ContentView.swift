import AppKit
import SwiftUI
import UniformTypeIdentifiers

public struct ContentView: View {
    @ObservedObject private var store: WorkbenchStore
    @State private var isDropTargeted = false
    @State private var isCommandPalettePresented = false
    @State private var symbolSuggestionTask: Task<Void, Never>?

    public init(store: WorkbenchStore) {
        self.store = store
    }

    private var surfacePicker: some View {
        Picker("Surface", selection: $store.surfaceMode) {
            ForEach(WorkbenchStore.SurfaceMode.allCases) { mode in
                Text(mode.title).tag(mode)
            }
        }
        .pickerStyle(.segmented)
        .labelsHidden()
        .frame(maxWidth: 320)
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
    }

    public var body: some View {
        VStack(spacing: 0) {
            if let banner = store.bannerMessage {
                BannerView(
                    message: banner,
                    reopen: store.bannerOffersReopen ? reopenFile : nil,
                    reopenEnabled: !store.isBusy
                ) {
                    store.clearBanner()
                }
            }

            HSplitView {
                ControlPane(
                    store: store,
                    openFile: openFile,
                    isDropTargeted: isDropTargeted
                )
                .frame(minWidth: 260, idealWidth: 310, maxWidth: 380)

                VStack(spacing: 0) {
                    surfacePicker
                    Divider()
                    switch store.surfaceMode {
                    case .disassembly:
                        if store.showsPseudocodeBesideListing {
                            // The listing beside its pseudocode (MAC-F07).
                            // The two smallest widths fit the smallest
                            // width of this pane.
                            HSplitView {
                                InstructionSurfaceView(store: store)
                                    .frame(minWidth: 300, maxWidth: .infinity)
                                PseudocodePane(store: store, linksSelection: true)
                                    .frame(minWidth: 200, maxWidth: .infinity)
                            }
                        } else {
                            InstructionSurfaceView(store: store)
                        }
                    case .pseudocode:
                        PseudocodePane(store: store)
                    case .graph:
                        CFGCanvasView(store: store)
                    case .hex:
                        HexView(store: store)
                    }
                }
                .frame(minWidth: 520, maxWidth: .infinity)

                InspectorPane(store: store)
                    .frame(minWidth: 300, idealWidth: 360, maxWidth: 460)
            }
        }
        .background(Color(nsColor: .windowBackgroundColor))
        .toolbar {
            ToolbarItemGroup {
                Button(action: openFile) {
                    Label("Open Binary", systemImage: "folder")
                }
                .help("Open a Mach-O, universal or ELF64 binary")

                Button {
                    activateDisassemblyAction()
                } label: {
                    Label(store.disassemblyActionTitle, systemImage: store.disassemblyActionSystemImage)
                }
                .disabled(!store.canUseDisassemblyAction)
                .help(store.disassemblyActionHelp)
                .accessibilityLabel(store.disassemblyActionTitle)
                .accessibilityHint(store.disassemblyActionHelp)
            }

            ToolbarItem(placement: .status) {
                TitlebarStatusView(
                    text: store.toolbarStatusText,
                    detail: store.toolbarStatusDetail,
                    isBusy: store.isBusy,
                    progress: store.operationProgress
                )
            }
        }
        .background(
            WindowMetadataBridge(
                fileURL: store.selectedFileURL,
                fileName: store.loadedImage?.fileName,
                functionName: store.currentFunctionName
            )
        )
        .sheet(isPresented: $isCommandPalettePresented) {
            CommandPaletteView(
                store: store,
                isPresented: $isCommandPalettePresented,
                performCommand: performPaletteCommand,
                jumpToAddress: jumpToAddress,
                jumpToSymbol: jumpToSymbol,
                openSection: openSection,
                selectInstruction: selectInstruction
            )
        }
        .sheet(
            isPresented: Binding(
                get: { store.listingExport != nil },
                set: { isPresented in
                    if !isPresented {
                        store.closeListingExport()
                    }
                }
            )
        ) {
            ListingExportSheet(store: store)
        }
        .onAppear {
            Task { await store.bootstrap() }
        }
        .onDrop(of: [.fileURL], isTargeted: $isDropTargeted) { providers in
            openDroppedFile(providers)
        }
        .onReceive(NotificationCenter.default.publisher(for: .damselOpenBinaryCommand)) { _ in
            openFile()
        }
        .onReceive(NotificationCenter.default.publisher(for: .damselOpenProjectCommand)) { _ in
            openProject()
        }
        .onReceive(NotificationCenter.default.publisher(for: .damselRunDisassemblyCommand)) { _ in
            Task { try? await store.runDisassembly() }
        }
        .onReceive(NotificationCenter.default.publisher(for: .damselShowCommandPaletteCommand)) { _ in
            isCommandPalettePresented = true
        }
        .onChange(of: store.symbolText) { _, _ in
            scheduleSymbolSuggestionFetch()
        }
        .onChange(of: store.targetKind) { _, targetKind in
            if targetKind == .symbol {
                scheduleSymbolSuggestionFetch()
            } else {
                cancelSymbolSuggestionFetch()
            }
        }
        .onDisappear {
            cancelSymbolSuggestionFetch()
        }
    }

    private func scheduleSymbolSuggestionFetch() {
        cancelSymbolSuggestionFetch()
        guard store.targetKind == .symbol else {
            return
        }

        symbolSuggestionTask = Task {
            try? await Task.sleep(nanoseconds: 220_000_000)
            guard !Task.isCancelled else {
                return
            }
            await store.fetchSymbolSuggestions()
        }
    }

    private func cancelSymbolSuggestionFetch() {
        symbolSuggestionTask?.cancel()
        symbolSuggestionTask = nil
    }

    private func reopenFile() {
        Task { await store.reopenFile() }
    }

    private func activateDisassemblyAction() {
        if store.canCancelOperation {
            store.cancelCurrentOperation()
        } else {
            Task { try? await store.runDisassembly() }
        }
    }

    private func performPaletteCommand(_ commandID: DamselCommandID) {
        guard store.commandAvailability(for: commandID).isEnabled else {
            NSSound.beep()
            return
        }

        switch commandID {
        case .openBinary:
            openFile()
        case .openProject:
            openProject()
        case .showCommandPalette:
            isCommandPalettePresented = true
        case .revealBinary:
            guard let url = store.selectedFileURL else {
                NSSound.beep()
                return
            }
            NSWorkspace.shared.activateFileViewerSelecting([url])
        case .copyBinaryPath:
            guard let url = store.selectedFileURL else {
                NSSound.beep()
                return
            }
            copyToPasteboard(url.path)
        case .reloadFile:
            Task { await store.reopenFile() }
        case .runDisassembly, .refreshDisassembly:
            Task { try? await store.runDisassembly() }
        case .cancelAnalysis:
            store.cancelCurrentOperation()
        case .navigateBack:
            Task { await store.navigateBack() }
        case .navigateForward:
            Task { await store.navigateForward() }
        case .focusInstructionFilter:
            NotificationCenter.default.post(name: .damselFocusInstructionFilterCommand, object: nil)
        case .clearInstructionFilter:
            NotificationCenter.default.post(name: .damselClearInstructionFilterCommand, object: nil)
        case .findNext:
            store.selectFindMatch(.next)
        case .findPrevious:
            store.selectFindMatch(.previous)
        case .copySelectedAddress:
            copySelectedInstruction(.address)
        case .copySelectedInstruction:
            copySelectedInstruction(.instruction)
        case .copySelectedRow:
            copySelectedInstruction(.row)
        case .copySelectedRoute:
            copySelectedInstruction(.route)
        case .copyBytes:
            copySelectedInstruction(.bytes)
        case .copyBytesAsCArray:
            copySelectedInstruction(.bytesAsCArray)
        case .copyDiagnostics:
            copyToPasteboard(store.diagnosticsReport)
        case .followTarget:
            Task { await store.followSelectedTarget() }
        case .showInHex:
            Task { await store.showSelectedInstructionInHex() }
        case .showDisassembly, .showPseudocode, .showGraph, .showHex:
            if let mode = WorkbenchStore.surfaceMode(for: commandID) {
                store.showSurface(mode)
            }
        case .togglePseudocodeSplit:
            store.togglePseudocodeSplit()
        case .toggleSymbolLabels:
            store.toggleSymbolLabels()
        case .toggleBookmark:
            store.toggleBookmarkOnSelection()
        case .renameBookmark:
            // The palette sheet closes first, then the prompt opens.
            DispatchQueue.main.async {
                BookmarkRenamePrompt.renameSelectedBookmark(in: store)
            }
        case .nextBookmark:
            Task { await store.selectBookmark(.next) }
        case .previousBookmark:
            Task { await store.selectBookmark(.previous) }
        case .showReferences:
            Task { await store.showReferencesToSelection() }
        case .nextReference:
            Task { await store.selectReference(.next) }
        case .previousReference:
            Task { await store.selectReference(.previous) }
        case .nextFunction:
            Task { await store.selectFunction(.next) }
        case .previousFunction:
            Task { await store.selectFunction(.previous) }
        case .exportFunctionListing:
            // The palette sheet closes first, then the export sheet opens.
            DispatchQueue.main.async {
                Task { await store.exportFunctionListing() }
            }
        case .nextUnexploredRange:
            Task { await store.stepUnexploredRange(forward: true) }
        case .previousUnexploredRange:
            Task { await store.stepUnexploredRange(forward: false) }
        case .undoAnnotation:
            Task { await store.undoAnnotation() }
        case .redoAnnotation:
            Task { await store.redoAnnotation() }
        case .renameFunction:
            // The palette sheet closes first, then the prompt opens.
            DispatchQueue.main.async {
                FunctionNotePrompt.renameFunctionOfSelection(in: store)
            }
        case .editFunctionComment:
            DispatchQueue.main.async {
                FunctionNotePrompt.editCommentOfSelection(in: store)
            }
        case .followSelection:
            store.toggleFollowSelection()
        case .graphSuccessorBlock, .graphPredecessorBlock, .graphNextBlockInLayer, .graphPreviousBlockInLayer:
            if let move = WorkbenchStore.graphMove(for: commandID) {
                store.moveGraphSelection(move)
            }
        case .goToGraphBlock:
            Task { _ = await store.openSelectedGraphBlock() }
        case .showStrings, .stringXrefs:
            performStringsCommand(commandID)
        case .searchNames:
            Task { await store.showSearch() }
        case .showCallers, .showCallees:
            if let direction = CallDirection(command: commandID) {
                Task { await store.showCalls(direction) }
            }
        }
    }

    private func jumpToAddress(_ address: UInt64) {
        Task { await store.jump(to: address) }
    }

    private func jumpToSymbol(_ name: String) {
        Task { await store.jumpToSymbol(name) }
    }

    private func openSection(_ sectionName: String) {
        store.targetKind = .section
        store.selectedSection = sectionName
        Task { try? await store.runDisassembly() }
    }

    private func selectInstruction(_ instruction: InstructionRow) {
        store.selectInstruction(instruction, recordsNavigation: true)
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

    private func openFile() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.title = "Open Binary"
        panel.message = "Choose a Mach-O, universal or ELF64 binary for Damsel to inspect."

        guard panel.runModal() == .OK, let url = panel.url else {
            return
        }
        Task { await store.loadFile(url) }
    }

    /// Asks for the folder of an analysed project and opens it.
    private func openProject() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        panel.title = "Open Damsel Project"
        panel.message = "Choose the .damsel folder that `damsel analyze` wrote for a binary."
        panel.prompt = "Open Project"

        guard panel.runModal() == .OK, let url = panel.url else {
            return
        }
        Task { await store.openProject(url) }
    }

    private func openDroppedFile(_ providers: [NSItemProvider]) -> Bool {
        guard let provider = providers.first(where: { $0.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) }) else {
            return false
        }

        provider.loadItem(forTypeIdentifier: UTType.fileURL.identifier, options: nil) { item, _ in
            let url: URL?
            if let data = item as? Data {
                url = URL(dataRepresentation: data, relativeTo: nil)
            } else {
                url = item as? URL
            }

            guard let url else {
                return
            }
            Task { await store.loadFile(url) }
        }

        return true
    }
}

private struct TitlebarStatusView: View {
    let text: String
    let detail: String
    let isBusy: Bool
    let progress: OperationProgress?

    var body: some View {
        if let progress {
            // Redraws each second so the elapsed time moves while the
            // operation runs.
            TimelineView(.periodic(from: progress.startedAt, by: 1)) { timeline in
                // An upload shows its bytes. Any other operation keeps its
                // status text after the elapsed time.
                content(
                    text: progress.bytesText == nil
                        ? "\(progress.elapsedText(now: timeline.date)) · \(text)"
                        : progress.compactText(now: timeline.date),
                    detail: progress.detailText(now: timeline.date),
                    // The spoken label leaves the clock out, so it does
                    // not change every second.
                    spokenDetail: progress.title
                )
            }
        } else {
            content(text: text, detail: detail, spokenDetail: detail)
        }
    }

    private func content(text: String, detail: String, spokenDetail: String) -> some View {
        HStack(spacing: 6) {
            if isBusy {
                ProgressView()
                    .controlSize(.small)
                    .frame(width: 12, height: 12)
            }

            Text(text)
                .font(.system(.caption, design: .monospaced))
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .allowsTightening(true)
                .minimumScaleFactor(0.74)
                .truncationMode(.tail)
                .frame(maxWidth: .infinity, alignment: .center)
        }
        .padding(.horizontal, 10)
        .frame(width: 132, height: 26, alignment: .center)
        .clipped()
        .contentShape(Rectangle())
        .help(detail)
        .accessibilityLabel(spokenDetail)
    }
}

private struct BannerView: View {
    let message: String
    /// Opens the file again; set when the banner says the file changed.
    let reopen: (() -> Void)?
    /// False while a Damsel operation runs, as for the Reload File command.
    let reopenEnabled: Bool
    let dismiss: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: "exclamationmark.triangle")
                .foregroundStyle(.red)
            Text(message)
                .font(.system(.callout, design: .monospaced))
                .lineLimit(3)
            Spacer(minLength: 16)
            if let reopen {
                Button("Reopen", action: reopen)
                    .disabled(!reopenEnabled)
                    .help("Open the file again")
            }
            Button(action: dismiss) {
                Image(systemName: "xmark")
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Dismiss message")
            .help("Dismiss message")
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(Color.red.opacity(0.10))
        .overlay(alignment: .bottom) {
            Rectangle()
                .fill(Color.red.opacity(0.35))
                .frame(height: 1)
        }
    }
}

private struct WindowMetadataBridge: NSViewRepresentable {
    let fileURL: URL?
    let fileName: String?
    /// The function that holds the selected instruction (MAC-F30).
    let functionName: String?

    func makeNSView(context: Context) -> NSView {
        NSView()
    }

    func updateNSView(_ view: NSView, context: Context) {
        DispatchQueue.main.async {
            guard let window = view.window else {
                return
            }

            window.representedURL = fileURL
            window.title = DamselFormat.workbenchWindowTitle(fileName: fileName)
            window.subtitle = DamselFormat.workbenchWindowSubtitle(function: functionName)
        }
    }
}

// MARK: - Strings navigator (MAC-F27)

extension ContentView {
    /// Runs Show Strings or Xrefs to Selected String from the palette.
    fileprivate func performStringsCommand(_ commandID: DamselCommandID) {
        switch commandID {
        case .showStrings:
            Task { await store.showStrings() }
        case .stringXrefs:
            Task { await store.showReferencesToSelectedString() }
        default:
            break
        }
    }
}

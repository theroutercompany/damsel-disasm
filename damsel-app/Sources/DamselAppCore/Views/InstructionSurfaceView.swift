import SwiftUI

struct InstructionSurfaceView: View {
    @ObservedObject var store: WorkbenchStore
    @FocusState private var focusedField: FocusedField?

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            instructionList
        }
        .background(Color(nsColor: .textBackgroundColor))
        .onReceive(NotificationCenter.default.publisher(for: .damselFocusInstructionFilterCommand)) { _ in
            guard hasInstructions else {
                return
            }
            focusedField = .filter
        }
        .onReceive(NotificationCenter.default.publisher(for: .damselClearInstructionFilterCommand)) { _ in
            store.clearInstructionFilter()
        }
    }

    private var header: some View {
        HStack(alignment: .top, spacing: 16) {
            VStack(alignment: .leading, spacing: 5) {
                Text("Instruction View")
                    .font(.system(.caption, design: .monospaced).weight(.semibold))
                    .textCase(.uppercase)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                Text(store.resultTitle)
                    .font(.system(.title3, design: .monospaced).weight(.semibold))
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text(store.resultSubtitle)
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
            }

            Spacer(minLength: 12)

            // The controls take the room first and shrink to their
            // smallest widths in a narrow pane. The title is cut short
            // in what is left (MAC-F07).
            headerControls
                .layoutPriority(1)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 18)
        .padding(.vertical, 14)
    }

    private var headerControls: some View {
        VStack(alignment: .trailing, spacing: 8) {
            navigationStrip
            instructionFilterControls
        }
    }

    private var navigationStrip: some View {
        HStack(spacing: 6) {
            stackButton(
                title: "Back",
                systemImage: "chevron.left",
                help: "Navigate to the previous address route. Hold or right-click to choose one.",
                isEnabled: store.canNavigateBack,
                entries: store.backStackEntries,
                step: { Task { await store.navigateBack() } },
                choose: { index in Task { await store.navigateBack(toStackIndex: index) } }
            )

            stackButton(
                title: "Forward",
                systemImage: "chevron.right",
                help: "Navigate to the next address route. Hold or right-click to choose one.",
                isEnabled: store.canNavigateForward,
                entries: store.forwardStackEntries,
                step: { Task { await store.navigateForward() } },
                choose: { index in Task { await store.navigateForward(toStackIndex: index) } }
            )

            Text(store.selectedRouteLabel ?? "No route")
                .font(.system(.caption, design: .monospaced))
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .truncationMode(.middle)
                .frame(minWidth: 0, maxWidth: 190, alignment: .trailing)
                .help(store.selectedRouteClipboardText ?? "Run disassembly or select an instruction to create a route")
        }
    }

    /// A Back or Forward button. A click moves one step. A long press or
    /// a right-click lists the stack, nearest entry first (MAC-F05).
    private func stackButton(
        title: String,
        systemImage: String,
        help: String,
        isEnabled: Bool,
        entries: [NavigationStackEntry],
        step: @escaping () -> Void,
        choose: @escaping (Int) -> Void
    ) -> some View {
        Menu {
            stackItems(entries, choose: choose)
        } label: {
            Image(systemName: systemImage)
        } primaryAction: {
            step()
        }
        .menuStyle(.button)
        .buttonStyle(.borderless)
        .menuIndicator(.hidden)
        .fixedSize()
        .frame(width: 24, height: 22)
        .disabled(!isEnabled)
        .help(help)
        .accessibilityLabel(title)
        .contextMenu {
            stackItems(entries, choose: choose)
        }
    }

    private func stackItems(
        _ entries: [NavigationStackEntry],
        choose: @escaping (Int) -> Void
    ) -> some View {
        // A long stack would not fit a menu; the nearest entries matter.
        ForEach(Array(entries.prefix(Self.maxStackMenuEntries))) { entry in
            Button(entry.title) {
                choose(entry.index)
            }
        }
    }

    private static let maxStackMenuEntries = 20

    private var instructionFilterControls: some View {
        // The match count sits under the field so the title keeps its room
        // in a narrow window.
        VStack(alignment: .trailing, spacing: 2) {
            HStack(spacing: 8) {
                Picker("Search mode", selection: $store.instructionSearchMode) {
                    ForEach(InstructionSearchMode.allCases) { mode in
                        Text(mode.title).tag(mode)
                    }
                }
                .pickerStyle(.segmented)
                .controlSize(.small)
                .labelsHidden()
                .fixedSize()
                .help("Filter hides the rows that do not match. Find keeps every row and marks the matches.")

                savedQueriesMenu

                TextField(store.instructionSearchMode.title, text: $store.instructionFilterText)
                    .textFieldStyle(.roundedBorder)
                    .font(.system(.caption, design: .monospaced))
                    .frame(minWidth: 80, idealWidth: 180, maxWidth: 180)
                    .focused($focusedField, equals: .filter)
                    .onSubmit {
                        submitQuery()
                    }

                if !store.instructionFilterText.isEmpty {
                    Button {
                        store.clearInstructionFilter()
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                    }
                    .buttonStyle(.plain)
                    .foregroundStyle(.secondary)
                    .help("Clear instruction filter")
                    .accessibilityLabel("Clear instruction filter")
                }
            }

            if let status = store.findStatusText {
                Text(status)
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .help("Find Next (Cmd-G) and Find Previous (Shift-Cmd-G) step through the matches.")
                    .accessibilityLabel("Find matches: \(status)")
            }
        }
        .disabled(!hasInstructions)
    }

    /// Return remembers the query. In Find mode it also goes to the
    /// next match.
    private func submitQuery() {
        store.submitInstructionQuery()
        if store.instructionSearchMode == .find {
            store.selectFindMatch(.next)
        }
    }

    /// The recent and the pinned queries (MAC-F20).
    private var savedQueriesMenu: some View {
        Menu {
            savedQueryItems
        } label: {
            Image(
                systemName: store.instructionSearchMode == .find
                    ? "magnifyingglass"
                    : "line.3.horizontal.decrease.circle"
            )
        }
        .menuStyle(.button)
        .buttonStyle(.borderless)
        .fixedSize()
        .help("Recent and pinned queries")
        .accessibilityLabel("Recent and pinned queries")
    }

    @ViewBuilder
    private var savedQueryItems: some View {
        let saved = store.savedQueries
        let recent = saved.unpinnedRecent
        let current = store.instructionFilterText.trimmingCharacters(in: .whitespacesAndNewlines)

        if !saved.pinned.isEmpty {
            Section("Pinned") {
                ForEach(saved.pinned, id: \.self) { query in
                    Button(query) {
                        store.applySavedQuery(query)
                    }
                }
            }
        }
        if !recent.isEmpty {
            Section("Recent") {
                ForEach(recent, id: \.self) { query in
                    Button(query) {
                        store.applySavedQuery(query)
                    }
                }
            }
        }
        if saved.pinned.isEmpty && recent.isEmpty {
            Button("No saved queries") {}
                .disabled(true)
        }

        Divider()

        if !current.isEmpty && !saved.isPinned(current) {
            Button {
                store.pinQuery(current)
            } label: {
                Text(verbatim: "Pin \"\(current)\"")
            }
        }
        if !saved.pinned.isEmpty {
            Menu("Unpin") {
                ForEach(saved.pinned, id: \.self) { query in
                    Button(query) {
                        store.unpinQuery(query)
                    }
                }
            }
        }
        Button("Clear Recent Queries") {
            store.clearRecentQueries()
        }
        .disabled(saved.recent.isEmpty)
    }

    private var hasInstructions: Bool {
        store.disassembly?.instructions.isEmpty == false
    }

    @ViewBuilder
    private var instructionList: some View {
        let instructions = store.visibleInstructions
        if !instructions.isEmpty {
            VirtualizedInstructionTable(
                instructions: instructions,
                selectedAddress: store.selectedInstructionAddress,
                revealRequest: store.selectionRevealRequest,
                architecture: store.loadedImage?.architecture,
                findMatches: store.findMatches,
                bookmarkNames: store.bookmarks.namesByAddress,
                showsLabels: store.showsSymbolLabels,
                style: store.preferences.listingStyle,
                onSelect: { instruction in
                    store.selectInstruction(instruction)
                },
                routeForInstruction: { instruction in
                    store.route(for: instruction)
                },
                onFollow: { instruction in
                    Task { _ = await store.followTarget(of: instruction) }
                },
                onShowInHex: { instruction in
                    Task { await store.showInHex(instruction) }
                },
                onShowTargetInHex: { instruction in
                    Task { _ = await store.showTargetInHex(of: instruction) }
                },
                onToggleBookmark: { instruction in
                    store.toggleBookmark(on: instruction)
                },
                onRenameBookmark: { instruction in
                    BookmarkRenamePrompt.renameBookmark(at: instruction.address, in: store)
                },
                onShowReferences: { instruction, asks in
                    // Without an open project the key is not taken.
                    guard store.project != nil else {
                        return false
                    }
                    if asks {
                        Task { await store.showReferences(to: instruction.address) }
                    }
                    return true
                }
            )
        } else if store.disassembly?.instructions.isEmpty == false {
            EmptyInstructionView(
                systemImage: "line.3.horizontal.decrease.circle",
                message: "No instructions match the current filter.",
                actionTitle: "Clear Filter",
                action: store.clearInstructionFilter
            )
        } else {
            EmptyInstructionView()
        }
    }
}

private enum FocusedField: Hashable {
    case filter
}

private struct EmptyInstructionView: View {
    var systemImage = "cpu"
    var message = "Load a binary to start decoding."
    var actionTitle: String?
    var action: (() -> Void)?

    var body: some View {
        VStack(spacing: 12) {
            Image(systemName: systemImage)
                .font(.system(size: 38))
                .foregroundStyle(.secondary)
            Text(message)
                .font(.system(.body, design: .monospaced))
                .foregroundStyle(.secondary)
            if let actionTitle, let action {
                Button(actionTitle, action: action)
                    .buttonStyle(.bordered)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

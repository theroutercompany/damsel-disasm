import AppKit
import SwiftUI

struct CommandPaletteView: View {
    @ObservedObject var store: WorkbenchStore
    @Binding var isPresented: Bool
    let performCommand: (DamselCommandID) -> Void
    let jumpToAddress: (UInt64) -> Void
    let jumpToSymbol: (String) -> Void
    let openSection: (String) -> Void
    let selectInstruction: (InstructionRow) -> Void
    @State private var query = ""
    @State private var selection = PaletteSelection()
    @State private var keyMonitor: Any?
    @FocusState private var searchFocused: Bool

    /// Every row for the query, in display order.
    private var entries: [DamselPaletteEntry] {
        DamselCommandPalette.entries(
            matching: query,
            recentRoutes: store.recentRoutes,
            sections: store.loadedImage?.sections ?? [],
            instructions: store.visibleInstructions,
            analysis: store.disassembly?.analysis,
            bookmarks: store.bookmarks.items,
            symbols: store.paletteSymbols(for: query),
            goTo: store.paletteGoTo(for: query),
            commands: store.keymap.descriptors
        ) { commandID in
            store.commandAvailability(for: commandID)
        }
    }

    /// The row that Return runs: the row the user moved to, else the
    /// default row for the query (MAC-D14, MAC-F03).
    private func highlightedEntry(in entries: [DamselPaletteEntry]) -> DamselPaletteEntry? {
        selection.entry(
            in: entries,
            default: DamselCommandPalette.defaultEntry(matching: query, in: entries)
        )
    }

    var body: some View {
        let entries = self.entries
        let highlightedID = highlightedEntry(in: entries)?.id
        return VStack(spacing: 0) {
            HStack(spacing: 10) {
                Image(systemName: "command")
                    .foregroundStyle(.secondary)
                TextField("Search commands", text: $query)
                    .textFieldStyle(.plain)
                    .font(.system(.title3, design: .monospaced))
                    .focused($searchFocused)
            }
            .padding(16)

            Divider()

            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(entries) { entry in
                            row(for: entry)
                                .background(
                                    entry.id == highlightedID
                                        ? Color.accentColor.opacity(0.18)
                                        : Color.clear
                                )
                                .accessibilityAddTraits(entry.id == highlightedID ? .isSelected : [])
                                .id(entry.id)
                        }
                    }
                }
                .onChange(of: highlightedID) { _, id in
                    if let id {
                        proxy.scrollTo(id)
                    }
                }
            }
            .frame(minHeight: 260, maxHeight: 380)
        }
        .frame(width: 560)
        .background(Color(nsColor: .windowBackgroundColor))
        .onAppear {
            searchFocused = true
            installKeyMonitor()
            store.searchPaletteSymbols(query)
            store.searchPaletteGoTo(query)
        }
        .onDisappear {
            removeKeyMonitor()
            store.endPaletteSymbolSearch()
        }
        .onChange(of: query) { _, newQuery in
            // A new query starts on its default row again.
            selection.reset()
            // The symbols of the binary are asked for once the typing
            // pauses (MAC-F02).
            store.searchPaletteSymbols(newQuery)
            // The same pause, for a name or an offset (issue 432).
            store.searchPaletteGoTo(newQuery)
        }
        .onSubmit {
            let entries = self.entries
            if let entry = highlightedEntry(in: entries) {
                run(entry)
            }
        }
        .onExitCommand {
            isPresented = false
        }
    }

    @ViewBuilder
    private func row(for entry: DamselPaletteEntry) -> some View {
        switch entry {
        case .address(let result):
            CommandPaletteAddressRow(result: result) { run(entry) }
        case .workbenchRoute(let result):
            CommandPaletteWorkbenchRouteRow(result: result) { run(entry) }
        case .bookmark(let result):
            CommandPaletteBookmarkRow(result: result) { run(entry) }
        case .recentRoute(let result):
            CommandPaletteRecentRouteRow(result: result) { run(entry) }
        case .goTo(let result):
            CommandPaletteGoToRow(result: result) { run(entry) }
        case .symbol(let result):
            CommandPaletteSymbolRow(result: result) { run(entry) }
        case .basicBlock(let result):
            CommandPaletteBasicBlockRow(result: result) { run(entry) }
        case .analysisFact(let result):
            CommandPaletteAnalysisFactRow(result: result) { run(entry) }
        case .instruction(let result):
            CommandPaletteInstructionRow(result: result) { run(entry) }
        case .section(let result):
            CommandPaletteSectionRow(result: result) { run(entry) }
        case .command(let result):
            CommandPaletteRow(result: result) { run(entry) }
        }
    }

    /// Closes the palette and does what the row stands for. A row that
    /// cannot run leaves the palette open.
    private func run(_ entry: DamselPaletteEntry) {
        guard entry.canRun else {
            return
        }
        isPresented = false
        switch entry {
        case .address(let result):
            jumpToAddress(result.address.rawValue)
        case .workbenchRoute(let result):
            jumpToAddress(result.route.address)
        case .bookmark(let result):
            jumpToAddress(result.bookmark.address)
        case .recentRoute(let result):
            jumpToAddress(result.address)
        case .goTo(let result):
            if let address = result.address {
                jumpToAddress(address)
            }
        case .symbol(let result):
            jumpToSymbol(result.name)
        case .basicBlock(let result):
            if let address = result.route?.address {
                jumpToAddress(address)
            }
        case .analysisFact(let result):
            jumpToAddress(result.address)
        case .instruction(let result):
            selectInstruction(result.instruction)
        case .section(let result):
            openSection(result.section.name)
        case .command(let result):
            performCommand(result.id)
        }
    }

    private func moveHighlight(by delta: Int) {
        let entries = self.entries
        selection.move(
            by: delta,
            in: entries,
            default: DamselCommandPalette.defaultEntry(matching: query, in: entries)
        )
    }

    /// Up and Down move the highlight while the search field keeps the
    /// keyboard focus. The field itself would use the two keys to move
    /// the insertion point.
    private func installKeyMonitor() {
        guard keyMonitor == nil else {
            return
        }
        keyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
            // Shift, Option and the other modifiers keep their meaning
            // in the text field.
            let modifiers = event.modifierFlags.intersection([.shift, .option, .control, .command])
            // The palette is a sheet. A key for any other window passes
            // through, also if this monitor outlives the palette.
            // While an input method composes text, the two keys choose a
            // candidate.
            let composing = (event.window?.firstResponder as? NSTextView)?.hasMarkedText() == true
            guard event.window?.sheetParent != nil,
                  !composing,
                  modifiers.isEmpty,
                  let delta = PaletteSelection.moveDelta(forKeyCode: event.keyCode)
            else {
                return event
            }
            // AppKit calls a local monitor on the main thread.
            MainActor.assumeIsolated {
                moveHighlight(by: delta)
            }
            return nil
        }
    }

    private func removeKeyMonitor() {
        if let keyMonitor {
            NSEvent.removeMonitor(keyMonitor)
        }
        keyMonitor = nil
    }
}

private struct CommandPaletteBasicBlockRow: View {
    let result: DamselBasicBlockPaletteResult
    let perform: () -> Void

    var body: some View {
        Button(action: perform) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Image(systemName: "point.3.connected.trianglepath.dotted")
                    .foregroundStyle(.secondary)
                VStack(alignment: .leading, spacing: 4) {
                    Text(result.title)
                        .font(.system(.body, design: .monospaced).weight(.semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    Text(result.subtitle)
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(Color.secondary)
                        .lineLimit(1)
                }

                Spacer(minLength: 12)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(result.route?.rawValue ?? result.subtitle)
    }
}

private struct CommandPaletteAnalysisFactRow: View {
    let result: DamselAnalysisFactPaletteResult
    let perform: () -> Void

    var body: some View {
        Button(action: perform) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Image(systemName: iconName)
                    .foregroundStyle(.secondary)
                VStack(alignment: .leading, spacing: 4) {
                    Text(result.title)
                        .font(.system(.body, design: .monospaced).weight(.semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    Text(result.subtitle)
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(Color.secondary)
                        .lineLimit(1)
                }

                Spacer(minLength: 12)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("Jump to use \(DamselFormat.address(result.address))")
    }

    private var iconName: String {
        switch result.kind {
        case "call", "branch", "indirect":
            return "arrow.triangle.branch"
        case "data", "recovered":
            return "number"
        case "import", "cache":
            return "link"
        case "objc":
            return "at"
        case "jump table":
            return "tablecells"
        case "xref":
            return "arrow.turn.down.left"
        default:
            return "scope"
        }
    }
}

private struct CommandPaletteWorkbenchRouteRow: View {
    let result: DamselWorkbenchRoutePaletteResult
    let perform: () -> Void

    var body: some View {
        Button(action: perform) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Image(systemName: "point.topleft.down.to.point.bottomright.curvepath")
                    .foregroundStyle(.secondary)
                VStack(alignment: .leading, spacing: 4) {
                    Text(result.title)
                        .font(.system(.body, design: .monospaced).weight(.semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    Text(result.subtitle)
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(Color.secondary)
                }

                Spacer(minLength: 12)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(result.route.rawValue)
    }
}

private struct CommandPaletteBookmarkRow: View {
    let result: DamselBookmarkPaletteResult
    let perform: () -> Void

    var body: some View {
        Button(action: perform) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Image(systemName: "bookmark.fill")
                    .foregroundStyle(.secondary)
                VStack(alignment: .leading, spacing: 4) {
                    Text(result.title)
                        .font(.system(.body, design: .monospaced).weight(.semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    Text(result.subtitle)
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(Color.secondary)
                }

                Spacer(minLength: 12)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("Jump to \(DamselFormat.address(result.bookmark.address))")
    }
}

private struct CommandPaletteGoToRow: View {
    let result: DamselGoToPaletteResult
    let perform: () -> Void

    var body: some View {
        Button(action: perform) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Image(systemName: result.address == nil ? "exclamationmark.triangle" : "arrow.right.circle")
                    .foregroundStyle(.secondary)
                VStack(alignment: .leading, spacing: 4) {
                    Text(result.title)
                        .font(.system(.body, design: .monospaced).weight(.semibold))
                        .foregroundStyle(result.address == nil ? .secondary : .primary)
                        .lineLimit(1)
                    Text(result.subtitle)
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(result.address == nil ? Color.orange : Color.secondary)
                        .lineLimit(2)
                }

                Spacer(minLength: 12)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(result.address == nil)
        .help(result.subtitle)
    }
}

private struct CommandPaletteSymbolRow: View {
    let result: DamselSymbolPaletteResult
    let perform: () -> Void

    var body: some View {
        Button(action: perform) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Image(systemName: "function")
                    .foregroundStyle(.secondary)
                VStack(alignment: .leading, spacing: 4) {
                    Text(result.title)
                        .font(.system(.body, design: .monospaced).weight(.semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    Text(result.subtitle)
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(Color.secondary)
                        .lineLimit(1)
                }

                Spacer(minLength: 12)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(result.name)
    }
}

private struct CommandPaletteRecentRouteRow: View {
    let result: DamselRecentRoutePaletteResult
    let perform: () -> Void

    var body: some View {
        Button(action: perform) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Image(systemName: "clock.arrow.circlepath")
                    .foregroundStyle(.secondary)
                VStack(alignment: .leading, spacing: 4) {
                    Text(result.title)
                        .font(.system(.body, design: .monospaced).weight(.semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    Text(result.subtitle)
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(Color.secondary)
                }

                Spacer(minLength: 12)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(result.route.rawValue)
    }
}

private struct CommandPaletteInstructionRow: View {
    let result: DamselInstructionPaletteResult
    let perform: () -> Void

    var body: some View {
        Button(action: perform) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Image(systemName: "text.line.first.and.arrowtriangle.forward")
                    .foregroundStyle(.secondary)
                VStack(alignment: .leading, spacing: 4) {
                    Text(result.title)
                        .font(.system(.body, design: .monospaced).weight(.semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    Text(result.subtitle)
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(Color.secondary)
                }

                Spacer(minLength: 12)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(DamselFormat.address(result.instruction.address))
    }
}

private struct CommandPaletteSectionRow: View {
    let result: DamselSectionPaletteResult
    let perform: () -> Void

    var body: some View {
        Button(action: perform) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Image(systemName: result.section.executable ? "cpu" : "square.stack.3d.down.right")
                    .foregroundStyle(.secondary)
                VStack(alignment: .leading, spacing: 4) {
                    Text(result.title)
                        .font(.system(.body, design: .monospaced).weight(.semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    Text(result.subtitle)
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(Color.secondary)
                        .lineLimit(1)
                }

                Spacer(minLength: 12)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(result.section.name)
    }
}

private struct CommandPaletteAddressRow: View {
    let result: DamselAddressPaletteResult
    let perform: () -> Void

    var body: some View {
        Button(action: perform) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Image(systemName: "arrow.turn.down.right")
                    .foregroundStyle(.secondary)
                VStack(alignment: .leading, spacing: 4) {
                    Text(result.title)
                        .font(.system(.body, design: .monospaced).weight(.semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    Text(result.subtitle)
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(Color.secondary)
                }

                Spacer(minLength: 12)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(result.address.displayString)
    }
}

private struct CommandPaletteRow: View {
    let result: DamselCommandPaletteResult
    let perform: () -> Void

    var body: some View {
        Button(action: perform) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                VStack(alignment: .leading, spacing: 4) {
                    Text(result.descriptor.title)
                        .font(.system(.body, design: .monospaced).weight(.semibold))
                        .foregroundStyle(result.availability.isEnabled ? .primary : .secondary)
                        .lineLimit(1)
                    Text(detailText)
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(result.availability.isEnabled ? Color.secondary : Color.orange)
                        .lineLimit(2)
                }

                Spacer(minLength: 12)

                if let shortcut = result.descriptor.shortcut {
                    Text(shortcut.displayText)
                        .font(.system(.caption, design: .monospaced).weight(.semibold))
                        .foregroundStyle(.secondary)
                        .accessibilityLabel(shortcut.spokenText)
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!result.availability.isEnabled)
        .help(result.availability.disabledReason ?? result.descriptor.id.rawValue)
    }

    private var detailText: String {
        if let disabledReason = result.availability.disabledReason {
            return disabledReason
        }
        return "\(result.subtitle) · \(result.descriptor.id.rawValue)"
    }
}

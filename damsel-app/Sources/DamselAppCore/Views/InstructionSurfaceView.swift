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

            headerControls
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
                .frame(width: 190, alignment: .trailing)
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
        HStack(spacing: 8) {
            Image(systemName: "line.3.horizontal.decrease.circle")
                .foregroundStyle(.secondary)
            TextField("Filter", text: $store.instructionFilterText)
                .textFieldStyle(.roundedBorder)
                .font(.system(.caption, design: .monospaced))
                .frame(width: 180)
                .focused($focusedField, equals: .filter)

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
        .disabled(!hasInstructions)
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

import SwiftUI

/// The Calls panel, at the bottom of the Inspector (issue 402). It lists
/// the callers or the callees of the function that holds the selected
/// instruction: the name of each (or its address), its address and the
/// number of calls. The picker switches between the two lists, and the
/// lists follow the function of the selection, see `ProjectCallList`.
///
/// A click on a row, or Return on it, goes to that function on the jump
/// path, so Back returns. The menu of a caller row also goes to the first
/// call site. The panel asks the server one page at a time, and a button
/// adds the next page.
struct ProjectCallsPane: View {
    @ObservedObject var store: WorkbenchStore

    static let panelHeight = 300.0

    private static let loadMoreHelp: String =
        "Add the next \(ProjectCallList.pageSize) functions to the list."

    var body: some View {
        let direction = store.callsDirection
        let list = store.calls(for: direction)
        VStack(alignment: .leading, spacing: 8) {
            header(list)
            Picker("Direction", selection: directionSelection) {
                ForEach(CallDirection.allCases) { choice in
                    Text(choice.title).tag(choice)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .accessibilityLabel("Calls direction")

            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(list.edges) { edge in
                        ProjectCallRow(
                            edge: edge,
                            direction: direction,
                            addressText: addressCase.address(edge.address),
                            open: {
                                Task { await store.openCallEdge(edge) }
                            },
                            openSite: {
                                Task { await store.openCallSite(edge) }
                            }
                        )
                    }
                    if let status = ProjectCallList.statusText(
                        hasProject: store.project != nil,
                        hasFunction: store.callsFunctionStart != nil,
                        load: list.load,
                        rowsShown: list.edges.count,
                        direction: direction
                    ) {
                        Text(status)
                            .font(.system(.caption, design: .monospaced))
                            .foregroundStyle(.secondary)
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.vertical, 5)
                    }
                    endOfList(list, direction: direction)
                    if let unresolved = ProjectCallList.unresolvedText(list.unresolved, direction: direction),
                       list.load != .idle {
                        Text(unresolved)
                            .font(.system(.caption2, design: .monospaced))
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.vertical, 5)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 12)
    }

    private var addressCase: AddressCase {
        store.preferences.addressCase
    }

    private var directionSelection: Binding<CallDirection> {
        Binding(
            get: { store.callsDirection },
            set: { direction in
                Task { await store.showCalls(direction) }
            }
        )
    }

    private func header(_ list: ProjectCalls) -> some View {
        HStack(spacing: 8) {
            SectionTitle("Calls of")
            Text(functionText(list))
                .font(.system(.caption, design: .monospaced))
                .lineLimit(1)
                .truncationMode(.middle)
            Spacer(minLength: 8)
            Text(
                ProjectCallList.countText(
                    loaded: list.edges.count,
                    total: list.total,
                    direction: store.callsDirection
                )
            )
            .font(.system(.caption, design: .monospaced))
            .foregroundStyle(.secondary)
            .lineLimit(1)
            Button {
                store.closeCalls()
            } label: {
                Image(systemName: "xmark")
            }
            .buttonStyle(.borderless)
            .help("Close the calls")
            .accessibilityLabel("Close the calls")
        }
    }

    /// The function the lists belong to: its name, or its address.
    private func functionText(_ list: ProjectCalls) -> String {
        guard let start = store.callsFunctionStart else {
            return "no function"
        }
        let name = list.function?.name ?? store.selectionFunction?.symbol
        return ProjectCallList.displayName(name: name, address: addressCase.address(start))
    }

    private func hasFailed(_ list: ProjectCalls) -> Bool {
        if case .failed = list.load {
            return true
        }
        return false
    }

    /// What follows the rows: Try Again after a refusal, a line while a
    /// page loads, and the button for the next page.
    @ViewBuilder
    private func endOfList(_ list: ProjectCalls, direction: CallDirection) -> some View {
        if hasFailed(list) {
            Button("Try Again") {
                Task { await store.retryCalls(direction) }
            }
            .buttonStyle(.link)
            .font(.system(.caption, design: .monospaced))
            .padding(.vertical, 6)
        } else if list.loadingMoreAfter != nil {
            Text("Loading more calls...")
                .font(.system(.caption, design: .monospaced))
                .foregroundStyle(.secondary)
                .padding(.vertical, 5)
        } else if list.next != nil {
            Button("Load More") {
                Task { await store.loadMoreCalls(direction) }
            }
            .buttonStyle(.link)
            .font(.system(.caption, design: .monospaced))
            .padding(.vertical, 6)
            .help(Self.loadMoreHelp)
        }
    }
}

private struct ProjectCallRow: View {
    let edge: ProjectCallEdge
    let direction: CallDirection
    let addressText: String
    /// Goes to the function of the row on the jump path.
    let open: () -> Void
    /// Goes to the first call site of the row on the jump path.
    let openSite: () -> Void

    private var spokenText: String {
        "\(ProjectCallList.rowTitle(for: edge, address: addressText)), "
            + ProjectCallList.callsText(edge.calls)
    }

    var body: some View {
        Button(action: open) {
            VStack(alignment: .leading, spacing: 1) {
                Text(ProjectCallList.rowTitle(for: edge, address: addressText))
                    .font(.system(.caption, design: .monospaced))
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text(ProjectCallList.rowDetail(for: edge, address: addressText))
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            .padding(.vertical, 3)
            .padding(.horizontal, 4)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("Jump to \(addressText)")
        .accessibilityLabel(spokenText)
        .onKeyPress(.return) {
            open()
            return .handled
        }
        .contextMenu {
            Button("Go to Function", action: open)
            if direction == .callers {
                Button("Go to Call Site", action: openSite)
                    .disabled(edge.sites.isEmpty)
            }
        }
    }
}

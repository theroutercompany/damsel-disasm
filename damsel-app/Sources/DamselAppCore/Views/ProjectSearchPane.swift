import SwiftUI

/// The Search list of the open project (issue 489). The field takes a
/// name, the server ranks the functions, symbols and imports of the
/// project against it a moment after the last key, and the rows show the
/// hits best first, see `ProjectSearchList`.
///
/// A click on a row, or Return on it, goes to the hit on the jump path,
/// so Back returns. A function goes to its address; a symbol has none in
/// the answer and is decoded by its name. An import has no address in
/// this binary: its row is disabled.
struct ProjectSearchPane: View {
    @ObservedObject var store: WorkbenchStore
    @FocusState private var fieldFocused: Bool

    private static let fieldHelp: String =
        "Ranks the functions, symbols and imports of the project that contain the letters "
        + "of the text in order. A pause after the last key asks the server."

    var body: some View {
        let rows = store.projectSearchHits
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                SectionTitle("Search")
                Spacer(minLength: 8)
                Text(
                    ProjectSearchList.countText(
                        shown: rows.count,
                        total: store.projectSearchTotal,
                        truncated: store.projectSearchTruncated
                    )
                )
                .font(.system(.caption, design: .monospaced))
                .foregroundStyle(.secondary)
                .lineLimit(1)
            }

            TextField("Search names", text: $store.projectSearchText)
                .textFieldStyle(.roundedBorder)
                .font(.system(.caption, design: .monospaced))
                .focused($fieldFocused)
                .accessibilityLabel("Search names")
                .help(Self.fieldHelp)

            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(rows.enumerated()), id: \.offset) { _, hit in
                        ProjectSearchRow(
                            hit: hit,
                            addressText: hit.address.map { addressCase.address($0) },
                            open: {
                                Task { await store.openProjectSearchHit(hit) }
                            }
                        )
                    }
                    if let status = ProjectSearchList.statusText(
                        hasProject: store.project != nil,
                        text: store.projectSearchText,
                        load: store.projectSearchLoad,
                        rowsShown: rows.count
                    ) {
                        Text(status)
                            .font(.system(.caption, design: .monospaced))
                            .foregroundStyle(.secondary)
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.vertical, 5)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 12)
        .onAppear {
            fieldFocused = true
        }
        .onReceive(NotificationCenter.default.publisher(for: .damselFocusProjectSearchCommand)) { _ in
            fieldFocused = true
        }
    }

    private var addressCase: AddressCase {
        store.preferences.addressCase
    }
}

private struct ProjectSearchRow: View {
    let hit: ProjectSearchHit
    /// The address of a function in the case of the preferences, nil for
    /// a name that has none.
    let addressText: String?
    /// Goes to the hit on the jump path.
    let open: () -> Void

    private var detail: String {
        ProjectSearchList.rowDetail(for: hit, address: addressText)
    }

    /// An import has no address in this binary: its row cannot be opened.
    private var isImport: Bool {
        hit.kind == "import"
    }

    private var helpText: String {
        if isImport {
            return "An import has no address in this binary."
        }
        if let addressText {
            return "Jump to \(hit.name) at \(addressText)"
        }
        return "Decode \(hit.name)"
    }

    var body: some View {
        Button(action: open) {
            VStack(alignment: .leading, spacing: 1) {
                Text(hit.name)
                    .font(.system(.caption, design: .monospaced))
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text(detail)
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
        .disabled(isImport)
        .help(helpText)
        .accessibilityLabel("\(hit.name), \(detail)")
        .onKeyPress(.return) {
            guard !isImport else {
                return .ignored
            }
            open()
            return .handled
        }
    }
}

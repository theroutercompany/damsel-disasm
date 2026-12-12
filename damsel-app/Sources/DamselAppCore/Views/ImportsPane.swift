import SwiftUI

/// The Imports list of the open project (issue 542): the names the image
/// binds to libraries, from `GET /api/images/{id}/imports`. The filter field
/// narrows them on the server a moment after the last key. A row shows the
/// name, then the address, the library and the lazy and weak marks, see
/// `ImportsList`; Load More asks for the next page.
///
/// A click on a row, or Return on it, goes to the address of the import on
/// the jump path, so Back returns. An import with no address cannot be
/// opened: its row is disabled.
struct ImportsPane: View {
    @ObservedObject var store: WorkbenchStore

    private static let filterHelp: String =
        "Shows the imports whose name contains the text, upper and lower case alike. "
        + "A pause after the last key asks the server."
    private static let loadMoreHelp: String =
        "Add the next \(ImportsList.pageSize) imports to the list."

    var body: some View {
        let state = store.importsState
        let filtered = ImportsList.queryText(state.filter) != nil
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                SectionTitle("Imports")
                Spacer(minLength: 8)
                Text(ImportsList.countText(shown: state.imports.count, total: state.total))
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }

            TextField("Filter imports", text: $store.importsFilterText)
                .textFieldStyle(.roundedBorder)
                .font(.system(.caption, design: .monospaced))
                .accessibilityLabel("Filter imports")
                .help(Self.filterHelp)

            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(state.imports.enumerated()), id: \.offset) { _, entry in
                        ImportsRow(
                            entry: entry,
                            addressText: entry.address.map { addressCase.address($0) },
                            open: {
                                Task { await store.openImport(entry) }
                            }
                        )
                    }
                    if let status = ImportsList.statusText(
                        load: state.load,
                        rowsShown: state.imports.count,
                        filtered: filtered
                    ) {
                        Text(status)
                            .font(.system(.caption, design: .monospaced))
                            .foregroundStyle(.secondary)
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.vertical, 5)
                    }
                    if ImportsList.canRetry(state) {
                        Button("Retry") {
                            Task { await store.loadImports() }
                        }
                        .buttonStyle(.link)
                        .font(.system(.caption, design: .monospaced))
                        .padding(.vertical, 6)
                    }
                    if ImportsList.hasMore(state) {
                        Button("Load More") {
                            Task { await store.loadMoreImports() }
                        }
                        .buttonStyle(.link)
                        .font(.system(.caption, design: .monospaced))
                        .padding(.vertical, 6)
                        .help(Self.loadMoreHelp)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 12)
        .onAppear {
            Task { await store.loadImportsIfNeeded() }
        }
        .onChange(of: store.importsState.load) { _, load in
            // Another image empties the list, and nothing changes in the
            // view but this state.
            if load == .idle {
                Task { await store.loadImportsIfNeeded() }
            }
        }
    }

    private var addressCase: AddressCase {
        store.preferences.addressCase
    }
}

private struct ImportsRow: View {
    let entry: ImportEntry
    /// The address in the case of the preferences, nil for an import that
    /// has none.
    let addressText: String?
    /// Goes to the address on the jump path.
    let open: () -> Void

    private var detail: String {
        ImportsList.detailText(for: entry, address: addressText)
    }

    var body: some View {
        Button(action: open) {
            VStack(alignment: .leading, spacing: 1) {
                Text(entry.name)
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
        .disabled(!ImportsList.canOpen(entry))
        .help(ImportsList.helpText(for: entry, address: addressText))
        .accessibilityLabel("\(entry.name), \(detail)")
        .onKeyPress(.return) {
            guard ImportsList.canOpen(entry) else {
                return .ignored
            }
            open()
            return .handled
        }
    }
}

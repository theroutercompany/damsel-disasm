import SwiftUI

/// The list at the bottom of the control pane of an open project: its
/// functions, its strings (MAC-F27), the search of its names (issue 489),
/// the coverage of its sections (issue 531), the search of a byte pattern
/// (issue 537), the imports of its image (issue 542) or its sections
/// (issue 553).
/// The picker switches between them.
struct ProjectNavigatorPane: View {
    @ObservedObject var store: WorkbenchStore

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Picker("Navigator", selection: $store.projectNavigator) {
                ForEach(ProjectNavigator.allCases) { navigator in
                    Text(navigator.title).tag(navigator)
                }
            }
            .pickerStyle(.segmented)
            .controlSize(.small)
            .labelsHidden()
            .padding(.horizontal, 18)
            .padding(.top, 10)

            switch store.projectNavigator {
            case .functions:
                ProjectFunctionsPane(store: store)
            case .strings:
                ProjectStringsPane(store: store)
            case .search:
                ProjectSearchPane(store: store)
            case .coverage:
                ProjectCoveragePane(store: store)
            case .bytes:
                FindBytesPane(store: store)
            case .imports:
                ImportsPane(store: store)
            case .sections:
                SectionsPane(store: store)
            }
        }
    }
}

/// The Strings navigator of the open project (MAC-F27). It shows one
/// page of strings and asks for the next page when the list is scrolled
/// to its end, see `ProjectStringList`. The class picker asks the server
/// and starts again from the first page. The filter field narrows the
/// loaded rows.
///
/// A click on a row, or Return on it, selects the string and lists the
/// references to it in the References panel; Next Reference then goes to
/// the code that uses it. The address of a string holds data, so a row
/// does not decode it as code: Jump to Address in the menu of the row
/// goes there on the jump path, and Back returns.
struct ProjectStringsPane: View {
    @ObservedObject var store: WorkbenchStore

    private static let filterHelp: String =
        "Shows the loaded strings that contain the text, upper and lower case alike. "
        + "A hex address shows the strings whose address starts with it."
    private static let classHelp: String =
        "Lists the strings of one class, from the first page."
    private static let loadMoreHelp: String =
        "Add the next \(ProjectStringList.pageSize) strings to the list."

    var body: some View {
        let rows = store.visibleProjectStrings
        let filtered = !store.stringFilterText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                SectionTitle("Strings")
                Spacer(minLength: 8)
                Text(store.projectStringsCountText)
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }

            HStack(spacing: 8) {
                TextField("Filter loaded strings", text: $store.stringFilterText)
                    .textFieldStyle(.roundedBorder)
                    .font(.system(.caption, design: .monospaced))
                    .accessibilityLabel("Filter strings")
                    .help(Self.filterHelp)
                Picker("Class", selection: classSelection) {
                    ForEach(ProjectStringList.classChoices) { choice in
                        Text(choice.title).tag(choice.id)
                    }
                }
                .labelsHidden()
                .frame(width: 116)
                .accessibilityLabel("String class")
                .help(Self.classHelp)
            }

            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(rows) { string in
                        ProjectStringRow(
                            string: string,
                            isSelected: store.selectedProjectStringAddress == string.address,
                            listXrefs: {
                                Task { await store.selectProjectString(string) }
                            },
                            jump: {
                                Task { await store.openProjectString(string) }
                            }
                        )
                    }
                    if let status = ProjectStringList.statusText(
                        for: store.projectStringsLoad,
                        rowsShown: rows.count,
                        filtered: filtered
                    ) {
                        Text(status)
                            .font(.system(.caption, design: .monospaced))
                            .foregroundStyle(.secondary)
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.vertical, 5)
                    }
                    endOfList(filtered: filtered)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 12)
        .onAppear {
            loadIfNeeded()
        }
        .onChange(of: store.project?.id) { _, _ in
            // Another project starts with an empty list.
            loadIfNeeded()
        }
        .onChange(of: store.projectStringsLoad) { _, load in
            // The same project opened again empties the list too, and
            // its id does not change.
            if load == .idle {
                loadIfNeeded()
            }
        }
    }

    /// What follows the rows: Try Again after a refusal, a line while a
    /// page loads, and the place that asks for the next page when it is
    /// scrolled into view. With a filter the next page is asked for on
    /// request, so a filter that keeps few rows does not load every page.
    @ViewBuilder
    private func endOfList(filtered: Bool) -> some View {
        if hasFailed {
            Button("Try Again") {
                Task { await store.retryProjectStrings() }
            }
            .buttonStyle(.link)
            .font(.system(.caption, design: .monospaced))
            .padding(.vertical, 6)
        } else if store.loadingStringsPageAfter != nil {
            Text("Loading more strings...")
                .font(.system(.caption, design: .monospaced))
                .foregroundStyle(.secondary)
                .padding(.vertical, 5)
        } else if store.projectStringsNext != nil {
            if filtered {
                Button("Load More") {
                    Task { await store.loadMoreProjectStrings() }
                }
                .buttonStyle(.link)
                .font(.system(.caption, design: .monospaced))
                .padding(.vertical, 6)
                .help(Self.loadMoreHelp)
            } else {
                // The list makes this view when it is scrolled to its end.
                Color.clear
                    .frame(height: 1)
                    .onAppear {
                        Task { await store.loadMoreProjectStrings() }
                    }
            }
        }
    }

    private var hasFailed: Bool {
        if case .failed = store.projectStringsLoad {
            return true
        }
        return false
    }

    /// The picker shows the class that is listed. A choice asks the
    /// server from the first page.
    private var classSelection: Binding<String> {
        Binding(
            get: { store.projectStringClass ?? "" },
            set: { value in
                Task { await store.setProjectStringClass(value.isEmpty ? nil : value) }
            }
        )
    }

    /// Asks for the first page when the open project was not asked yet.
    /// The request is not tied to the view, so it is not cancelled when
    /// the navigator is switched while it runs.
    private func loadIfNeeded() {
        Task { await store.loadProjectStringsIfNeeded() }
    }
}

private struct ProjectStringRow: View {
    let string: ProjectString
    let isSelected: Bool
    /// Selects the string and lists the references to it.
    let listXrefs: () -> Void
    /// Goes to the address of the string on the jump path.
    let jump: () -> Void

    private var addressText: String {
        DamselFormat.address(string.address)
    }

    private var helpText: String {
        let action = "List the references to the string at \(addressText)"
        guard let text = string.text else {
            return "\(action)\nThe image holds no text at the address."
        }
        return "\(action)\n\(text)"
    }

    private var spokenText: String {
        "\(ProjectStringList.displayText(for: string)), \(ProjectStringList.detailText(for: string, address: addressText))"
    }

    var body: some View {
        Button(action: listXrefs) {
            VStack(alignment: .leading, spacing: 1) {
                Text(ProjectStringList.displayText(for: string))
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(string.text == nil ? .secondary : .primary)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Text(ProjectStringList.detailText(for: string, address: addressText))
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            .padding(.vertical, 3)
            .padding(.horizontal, 4)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(isSelected ? Color.accentColor.opacity(0.16) : Color.clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(helpText)
        .accessibilityLabel(spokenText)
        .onKeyPress(.return) {
            listXrefs()
            return .handled
        }
        .contextMenu {
            Button("List Xrefs", action: listXrefs)
            Button("Jump to Address", action: jump)
        }
    }
}

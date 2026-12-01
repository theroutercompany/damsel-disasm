import SwiftUI

/// The list at the bottom of the control pane of an open project: its
/// functions or its strings (MAC-F27). The picker switches between them.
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
            .labelsHidden()
            .padding(.horizontal, 18)
            .padding(.top, 10)

            switch store.projectNavigator {
            case .functions:
                ProjectFunctionsPane(store: store)
            case .strings:
                ProjectStringsPane(store: store)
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
/// A row goes to the address of its string on the jump path, so Back
/// returns. Its menu lists the references to the string in the
/// References panel.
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
                            open: {
                                Task { await store.openProjectString(string) }
                            },
                            showXrefs: {
                                Task { await store.showReferencesToString(string) }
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
    let open: () -> Void
    let showXrefs: () -> Void

    private var addressText: String {
        DamselFormat.address(string.address)
    }

    private var helpText: String {
        let jump = "Jump to \(addressText)"
        guard let text = string.text else {
            return "\(jump)\nThe image holds no text at the address."
        }
        return "\(jump)\n\(text)"
    }

    private var spokenText: String {
        "\(ProjectStringList.displayText(for: string)), \(ProjectStringList.detailText(for: string, address: addressText))"
    }

    var body: some View {
        Button(action: open) {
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
        .contextMenu {
            Button("Go to String", action: open)
            Button("Xrefs to String", action: showXrefs)
        }
    }
}

import SwiftUI

/// The Functions list of the open project, at the bottom of the control
/// pane. It shows one page of functions and adds a page on request, so a
/// project with very many functions does not fill the list. The filter
/// field asks the server, see `ProjectFunctionList`.
struct ProjectFunctionsPane: View {
    @ObservedObject var store: WorkbenchStore
    @State private var reloadTask: Task<Void, Never>?

    private static let filterHelp: String =
        "Shows the functions whose name contains the text, upper and lower case as typed. "
        + "A hex address shows the function that holds it and the functions after it."
    private static let showMoreHelp: String =
        "Add the next \(ProjectFunctionList.pageSize) functions to the list."

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                SectionTitle("Functions")
                Spacer(minLength: 8)
                Text(store.project?.name ?? "")
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }

            TextField("Name or 0x address", text: $store.functionFilterText)
                .textFieldStyle(.roundedBorder)
                .font(.system(.caption, design: .monospaced))
                .accessibilityLabel("Filter functions")
                .help(Self.filterHelp)

            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(store.projectFunctions) { function in
                        ProjectFunctionRow(function: function) {
                            Task { await store.openProjectFunction(function) }
                        }
                    }
                    if store.projectFunctions.isEmpty {
                        Text(ProjectFunctionList.emptyListText(for: store.projectFunctionsLoad))
                            .font(.system(.caption, design: .monospaced))
                            .foregroundStyle(.secondary)
                            .padding(.vertical, 5)
                    }
                    if store.projectFunctionsHaveMore {
                        Button("Show More") {
                            Task { await store.loadMoreProjectFunctions() }
                        }
                        .buttonStyle(.link)
                        .font(.system(.caption, design: .monospaced))
                        .padding(.vertical, 6)
                        .help(Self.showMoreHelp)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 12)
        .onChange(of: store.functionFilterText) { _, _ in
            scheduleReload()
        }
        .onDisappear {
            reloadTask?.cancel()
            reloadTask = nil
        }
    }

    /// Asks the server a moment after the last key, so that typing a
    /// name sends one request.
    private func scheduleReload() {
        reloadTask?.cancel()
        reloadTask = Task {
            try? await Task.sleep(nanoseconds: 220_000_000)
            guard !Task.isCancelled else {
                return
            }
            await store.loadProjectFunctions()
        }
    }
}

private struct ProjectFunctionRow: View {
    let function: ProjectFunction
    let open: () -> Void

    private var addressText: String {
        DamselFormat.address(function.address)
    }

    private var helpText: String {
        "Jump to \(function.name ?? "the function at") \(addressText)"
    }

    private var spokenText: String {
        "\(function.name ?? "Unnamed function"), \(addressText)"
    }

    var body: some View {
        Button(action: open) {
            HStack(spacing: 8) {
                Text(function.name ?? "unnamed")
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(function.name == nil ? .secondary : .primary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Spacer(minLength: 8)
                Text(addressText)
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            .padding(.vertical, 4)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(helpText)
        .accessibilityLabel(spokenText)
    }
}

import SwiftUI

/// The Bytes list of the open project (issue 537). The field takes a byte
/// pattern, hex bytes with `??` for any byte, and Return or the Search
/// button asks the server for the places where it occurs in the image, in
/// one section or in all, see `FindBytesPattern`. A pattern that cannot be
/// right is said so under the field and no request is made.
///
/// A row shows the address of a match, its section and the function that
/// holds it with the offset. A click on a row goes to the address on the
/// jump path, so Back returns. Load More asks for the next page.
struct FindBytesPane: View {
    @ObservedObject var store: WorkbenchStore

    private static let fieldHelp: String =
        "Hex bytes with ?? for any byte, for example 48 8b ?? 24. "
        + "At most 256 bytes, and at least one of them fixed. Return searches."
    private static let sectionHelp: String =
        "Searches one section, or every section of the image."
    private static let loadMoreHelp: String =
        "Continues the search after the last address it reached."

    var body: some View {
        let state = store.findBytes
        let problem = FindBytesPattern.problem(in: store.findBytesPattern)
        // An empty field is not scolded before a key is typed.
        let shownProblem = store.findBytesPattern.isEmpty ? nil : problem
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                SectionTitle("Bytes")
                Spacer(minLength: 8)
                Text(FindBytesPattern.countText(matches: state.matches.count, truncated: state.truncated))
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }

            HStack(spacing: 6) {
                TextField("48 8b ?? 24", text: $store.findBytesPattern)
                    .textFieldStyle(.roundedBorder)
                    .controlSize(.small)
                    .font(.system(.caption, design: .monospaced))
                    .accessibilityLabel("Byte pattern")
                    .help(Self.fieldHelp)
                    .onSubmit {
                        Task { await store.searchBytes() }
                    }
                Button("Search") {
                    Task { await store.searchBytes() }
                }
                .controlSize(.small)
                .disabled(problem != nil)
                .help(Self.fieldHelp)
            }

            Picker("Section", selection: $store.findBytesSection) {
                Text("All sections").tag("")
                ForEach(store.loadedImage?.sections ?? []) { section in
                    Text(section.name).tag(section.name)
                }
            }
            .controlSize(.small)
            .labelsHidden()
            .accessibilityLabel("Section")
            .help(Self.sectionHelp)

            if let shownProblem {
                Text(shownProblem)
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundStyle(.red)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }

            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(state.matches) { match in
                        FindBytesRow(
                            match: match,
                            addressText: addressCase.address(match.address),
                            open: {
                                Task { await store.openFindBytesMatch(match) }
                            }
                        )
                    }
                    if state.next != nil, let note = FindBytesPattern.stoppedNote(stopped: state.stopped) {
                        Text(note)
                            .font(.system(.caption2, design: .monospaced))
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.vertical, 4)
                    }
                    if state.truncated, state.next != nil, state.load != .loading {
                        Button("Load More") {
                            Task { await store.loadMoreBytes() }
                        }
                        .buttonStyle(.link)
                        .font(.system(.caption, design: .monospaced))
                        .padding(.vertical, 6)
                        .help(Self.loadMoreHelp)
                    }
                    if state.load == .loading, !state.matches.isEmpty {
                        Text(FindBytesPattern.loadingText)
                            .font(.system(.caption, design: .monospaced))
                            .foregroundStyle(.secondary)
                            .padding(.vertical, 5)
                    }
                    if let status = statusText(for: state, problem: shownProblem) {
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
    }

    /// What the list says in place of rows. A pattern that is wrong is
    /// said under the field, so its refusal is not said twice.
    private func statusText(for state: FindBytesState, problem: String?) -> String? {
        guard let status = FindBytesPattern.statusText(
            for: state.load,
            rowsShown: state.matches.count,
            truncated: state.truncated
        ) else {
            return nil
        }
        if case .failed(let message) = state.load, message == problem {
            return nil
        }
        return status
    }

    private var addressCase: AddressCase {
        store.preferences.addressCase
    }
}

private struct FindBytesRow: View {
    let match: FindBytesMatch
    let addressText: String
    /// Goes to the address on the jump path.
    let open: () -> Void

    private var detail: String {
        FindBytesPattern.detailText(for: match)
    }

    var body: some View {
        Button(action: open) {
            VStack(alignment: .leading, spacing: 1) {
                Text(addressText)
                    .font(.system(.caption, design: .monospaced))
                    .lineLimit(1)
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
        .help("Jump to \(addressText)")
        .accessibilityLabel("\(addressText), \(detail)")
    }
}

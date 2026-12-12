import SwiftUI

/// The Sections list of the open project (issue 553): the layout of the
/// image from `GET /api/images/{id}/sections`. A header line gives the size
/// and the entropy of the whole file. A row shows the name, the address
/// range, the sizes, the permissions and the entropy as a number and a bar,
/// see `SectionsList`; a high entropy is marked.
///
/// A click on a row, or Return on it, goes to the start of the section on
/// the jump path, so Back returns.
struct SectionsPane: View {
    @ObservedObject var store: WorkbenchStore

    var body: some View {
        let state = store.sectionsState
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                SectionTitle("Sections")
                Spacer(minLength: 8)
                Text(SectionsList.countText(state))
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                Button(SectionsList.buttonTitle(for: state.load)) {
                    Task { await store.loadSections() }
                }
                .buttonStyle(.link)
                .font(.system(.caption, design: .monospaced))
                .disabled(state.load == .loading)
                .help(SectionsList.refreshHelp)
            }

            if let header = SectionsList.headerText(file: state.file) {
                Text(header)
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
            }

            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(state.sections.enumerated()), id: \.offset) { _, entry in
                        SectionsRow(
                            entry: entry,
                            format: { addressCase.address($0) },
                            open: {
                                Task { await store.openSection(entry) }
                            }
                        )
                    }
                    if let status = SectionsList.statusText(load: state.load, rowsShown: state.sections.count) {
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
            Task { await store.loadSectionsIfNeeded() }
        }
        .onChange(of: store.sectionsState.load) { _, load in
            // Another image empties the list, and nothing changes in the
            // view but this state.
            if load == .idle {
                Task { await store.loadSectionsIfNeeded() }
            }
        }
    }

    private var addressCase: AddressCase {
        store.preferences.addressCase
    }
}

private struct SectionsRow: View {
    let entry: SectionEntry
    /// An address or a size in the case of the preferences.
    let format: (UInt64) -> String
    /// Goes to the start of the section on the jump path.
    let open: () -> Void

    private var flags: String {
        SectionsList.flagsText(for: entry)
    }

    private var range: String {
        SectionsList.rangeText(for: entry, format: format)
    }

    private var sizes: String {
        SectionsList.sizesText(for: entry)
    }

    private var entropy: String {
        SectionsList.entropyLine(for: entry)
    }

    private var isHigh: Bool {
        SectionsList.entropyBand(entry.entropy) == .high
    }

    var body: some View {
        Button(action: open) {
            VStack(alignment: .leading, spacing: 1) {
                HStack(spacing: 8) {
                    Text(SectionsList.displayName(for: entry))
                        .font(.system(.caption, design: .monospaced))
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Spacer(minLength: 8)
                    Text(flags)
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                Text(range)
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text(sizes)
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                HStack(spacing: 6) {
                    if entry.entropy != nil {
                        ProgressView(value: SectionsList.entropyFraction(entry.entropy))
                            .progressViewStyle(.linear)
                            .tint(isHigh ? Color.orange : Color.accentColor)
                            .frame(width: 60)
                    }
                    Text(entropy)
                        .font(.system(.caption2, design: .monospaced))
                        .foregroundStyle(isHigh ? Color.orange : Color.secondary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
            }
            .padding(.vertical, 3)
            .padding(.horizontal, 4)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!SectionsList.canOpen(entry))
        .help(
            SectionsList.canOpen(entry)
                ? SectionsList.helpText(for: entry, format: format)
                : SectionsList.helpText(for: entry, format: format) + "\n" + SectionsList.cannotOpenHelp
        )
        .accessibilityLabel(
            "\(SectionsList.displayName(for: entry)), \(range), \(sizes), \(flags), \(entropy)"
        )
        .onKeyPress(.return) {
            open()
            return .handled
        }
    }
}

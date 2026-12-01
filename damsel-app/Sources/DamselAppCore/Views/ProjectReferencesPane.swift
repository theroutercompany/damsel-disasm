import SwiftUI

/// The References panel, at the bottom of the Inspector (MAC-F10). It
/// lists the references to one address of the open project: the kind of
/// each, the address that refers, and the function that holds that
/// address when the Functions list tells. A row goes to its address on
/// the jump path, so Back returns. The panel stays while the selection
/// moves, until it is closed or another address is asked for.
struct ProjectReferencesPane: View {
    @ObservedObject var store: WorkbenchStore

    var body: some View {
        if let references = store.references {
            // A long list shows a part of its rows.
            let shown = store.referenceRowRange
            VStack(alignment: .leading, spacing: 8) {
                header(references)
                ScrollViewReader { proxy in
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 0) {
                            if let status = ProjectReferenceList.statusText(for: references) {
                                Text(status)
                                    .font(.system(.caption, design: .monospaced))
                                    .foregroundStyle(.secondary)
                                    .textSelection(.enabled)
                                    .padding(.vertical, 5)
                            }
                            if let before = ProjectReferenceList.hiddenBeforeText(shown.lowerBound) {
                                hiddenRowsLine(before)
                            }
                            ForEach(store.referenceRows) { row in
                                ProjectReferenceRowView(
                                    row: row,
                                    addressText: addressCase.address(row.address),
                                    isCurrent: references.position == row.index,
                                    open: {
                                        Task { await store.openReference(at: row.index) }
                                    }
                                )
                                .id(row.index)
                            }
                            if let after = ProjectReferenceList.hiddenAfterText(
                                references.xrefs.count - shown.upperBound
                            ) {
                                hiddenRowsLine(after)
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    // A step from the keyboard or the header brings its row
                    // into view. Without an anchor the list moves only as
                    // far as it must, and not at all when the row shows.
                    .onChange(of: store.references?.position) { _, position in
                        if let position {
                            proxy.scrollTo(position)
                        }
                    }
                }
            }
            .padding(.horizontal, 18)
            .padding(.vertical, 12)
        }
    }

    /// Says how many references the panel leaves out.
    private func hiddenRowsLine(_ text: String) -> some View {
        Text(text)
            .font(.system(.caption2, design: .monospaced))
            .foregroundStyle(.secondary)
            .padding(.vertical, 4)
    }

    private var addressCase: AddressCase {
        store.preferences.addressCase
    }

    private func header(_ references: ProjectReferences) -> some View {
        HStack(spacing: 8) {
            SectionTitle("References to")
            Text(addressCase.address(references.target))
                .font(.system(.caption, design: .monospaced))
                .lineLimit(1)
                .truncationMode(.middle)
            Spacer(minLength: 8)
            stepButton(.previousReference, direction: .previous, systemImage: "chevron.up")
            stepButton(.nextReference, direction: .next, systemImage: "chevron.down")
            Button {
                store.closeReferences()
            } label: {
                Image(systemName: "xmark")
            }
            .buttonStyle(.borderless)
            .help("Close the references")
            .accessibilityLabel("Close the references")
        }
    }

    /// A button for Next Reference or Previous Reference. Its tooltip
    /// says why it cannot step.
    private func stepButton(
        _ commandID: DamselCommandID,
        direction: FindDirection,
        systemImage: String
    ) -> some View {
        let availability = store.commandAvailability(for: commandID)
        let title = DamselCommandRegistry.descriptor(for: commandID).title
        return Button {
            Task { await store.selectReference(direction) }
        } label: {
            Image(systemName: systemImage)
        }
        .buttonStyle(.borderless)
        .disabled(!availability.isEnabled)
        .help(availability.disabledReason ?? title)
        .accessibilityLabel(title)
    }
}

private struct ProjectReferenceRowView: View {
    let row: ProjectReferenceRow
    let addressText: String
    /// True for the row that was gone to last.
    let isCurrent: Bool
    let open: () -> Void

    private var functionText: String? {
        row.function.map(ProjectNotes.displayName(of:))
    }

    private var spokenText: String {
        let reference = "\(ProjectReferenceList.kindText(row.kind)) from \(addressText)"
        guard let function = functionText else {
            return reference
        }
        return "\(reference) in \(function)"
    }

    var body: some View {
        Button(action: open) {
            HStack(spacing: 8) {
                Text(ProjectReferenceList.kindText(row.kind))
                    .font(.system(.caption2, design: .monospaced).weight(.semibold))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                Text(addressText)
                    .font(.system(.caption, design: .monospaced).weight(isCurrent ? .semibold : .regular))
                    .lineLimit(1)
                if let function = functionText {
                    Text(function)
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
                Spacer(minLength: 0)
            }
            .padding(.vertical, 4)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("Jump to \(addressText)")
        .accessibilityLabel(spokenText)
    }
}

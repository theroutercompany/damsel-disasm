import AppKit
import SwiftUI

/// The sheet of Export Function Listing (issue 544): the format, a preview
/// of the first lines, and the buttons that copy the text or save it as a
/// file.
struct ListingExportSheet: View {
    @ObservedObject var store: WorkbenchStore
    @State private var notice: String?

    var body: some View {
        if let state = store.listingExport {
            VStack(alignment: .leading, spacing: 12) {
                Text("Export Function Listing")
                    .font(.headline)
                Text(ListingExport.subtitle(function: state.functionName, count: state.instructionCount))
                    .font(.subheadline)
                    .foregroundStyle(.secondary)

                Picker(
                    "Format",
                    selection: Binding(
                        get: { state.format },
                        set: { store.setListingExportFormat($0) }
                    )
                ) {
                    ForEach(ListingExportFormat.allCases) { format in
                        Text(format.title).tag(format)
                    }
                }
                .pickerStyle(.segmented)

                ScrollView([.vertical, .horizontal]) {
                    Text(state.preview)
                        .font(.system(.body, design: .monospaced))
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(8)
                }
                .frame(minHeight: 260)
                .background(Color(nsColor: .textBackgroundColor))
                .border(Color(nsColor: .separatorColor))
                .accessibilityLabel("Listing preview")

                HStack {
                    if let notice {
                        Text(notice)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(2)
                    }
                    Spacer()
                    Button("Close") {
                        store.closeListingExport()
                    }
                    .keyboardShortcut(.cancelAction)
                    Button("Copy") {
                        copy(state)
                    }
                    Button("Save...") {
                        save(state)
                    }
                    .keyboardShortcut(.defaultAction)
                }
            }
            .padding(16)
            .frame(minWidth: 560, minHeight: 420)
        }
    }

    private func copy(_ state: ListingExportState) {
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        if pasteboard.setString(state.text, forType: .string) {
            notice = "Copied \(state.instructionCount) instructions as \(state.format.title)."
        } else {
            NSSound.beep()
            notice = "The text could not be copied."
        }
    }

    private func save(_ state: ListingExportState) {
        let panel = NSSavePanel()
        panel.nameFieldStringValue = state.suggestedFileName
        panel.canCreateDirectories = true
        guard panel.runModal() == .OK, let url = panel.url else {
            return
        }
        do {
            try state.text.write(to: url, atomically: true, encoding: .utf8)
            notice = "Saved \(url.lastPathComponent)."
        } catch {
            notice = "The file could not be saved: \(error.localizedDescription)"
        }
    }
}

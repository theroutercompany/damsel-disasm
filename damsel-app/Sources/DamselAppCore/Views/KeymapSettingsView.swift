import AppKit
import SwiftUI

/// The Keys section of the Settings window (MAC-F22): every command
/// with its menu and its shortcut, a search field, and for each command
/// record, clear and reset. Reset All puts every default back.
///
/// A click on the shortcut of a command records the next key. Escape
/// alone ends the recording without a change. A shortcut that has a
/// conflict is refused with the reason; when another command has it,
/// Move takes it from that command.
struct KeymapSettingsView: View {
    @ObservedObject var keymap: KeymapStore
    @State private var query = ""
    @State private var recordingID: DamselCommandID?
    /// The window the recording started in. A key for another window
    /// ends the recording and goes on.
    @State private var recordingWindowNumber: Int?
    @State private var refusal: KeymapRefusal?
    @State private var keyMonitor: Any?

    var body: some View {
        Section {
            TextField("Search commands", text: $query)
                .textFieldStyle(.roundedBorder)
                .accessibilityLabel("Search the commands of the keymap")
            let descriptors = keymap.current.descriptors(matching: query)
            if descriptors.isEmpty {
                Text("No command matches the search.")
                    .foregroundStyle(.secondary)
            }
            ForEach(descriptors) { descriptor in
                row(descriptor)
            }
        } header: {
            Text("Keys")
        } footer: {
            HStack(alignment: .firstTextBaseline) {
                Text("Click a shortcut, then press the new keys. Escape ends the recording.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Spacer()
                Button("Reset All") {
                    stopRecording()
                    refusal = nil
                    keymap.resetAll()
                }
                .disabled(keymap.current.overrides.isEmpty)
            }
        }
        // A grouped Form may take its rows off screen one by one while it
        // scrolls, so the recording ends with its window, not with a row.
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.willCloseNotification)) { note in
            if let window = note.object as? NSWindow, window.windowNumber == recordingWindowNumber {
                stopRecording()
            }
        }
    }

    private func row(_ descriptor: DamselCommandDescriptor) -> some View {
        let commandID = descriptor.id
        let isRecording = recordingID == commandID
        let isCustomized = keymap.current.isCustomized(commandID)
        let isFixed = KeymapRules.isFixed(commandID)
        let recordHelp: String = isFixed
            ? "Undo and Redo keep their shortcuts: the text fields use the same keys"
            : isRecording
            ? "Press the new keys, or Escape to end"
            : "Click to record a new shortcut"
        let shortcutName: String = descriptor.shortcut?.spokenText ?? "none"
        let recordLabel: String = isRecording
            ? "Recording a shortcut for \(descriptor.title)"
            : "Shortcut of \(descriptor.title): \(shortcutName)"
        return VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .center, spacing: 8) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(descriptor.title)
                        .lineLimit(1)
                    Text(descriptor.menuPath.joined(separator: " > "))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer(minLength: 8)
                Button {
                    if isRecording {
                        stopRecording()
                    } else {
                        startRecording(commandID)
                    }
                } label: {
                    Text(shortcutLabel(descriptor, isRecording: isRecording))
                        .font(.system(.caption, design: .monospaced))
                        .fontWeight(isCustomized ? .semibold : .regular)
                        .frame(minWidth: 116)
                }
                .disabled(isFixed)
                .help(recordHelp)
                .accessibilityLabel(recordLabel)
                Button {
                    stopRecording()
                    refusal = nil
                    keymap.clear(commandID)
                } label: {
                    Image(systemName: "xmark.circle")
                }
                .buttonStyle(.borderless)
                .disabled(descriptor.shortcut == nil || isFixed)
                .help("Clear the shortcut")
                .accessibilityLabel("Clear the shortcut of \(descriptor.title)")
                Button {
                    stopRecording()
                    resetShortcut(of: commandID)
                } label: {
                    Image(systemName: "arrow.uturn.backward.circle")
                }
                .buttonStyle(.borderless)
                .disabled(!isCustomized)
                .help("Reset to the default shortcut")
                .accessibilityLabel("Reset the shortcut of \(descriptor.title)")
            }
            if let refusal, refusal.commandID == commandID {
                refusalView(refusal)
            }
        }
    }

    private func refusalView(_ refusal: KeymapRefusal) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(refusal.conflict.message(for: refusal.shortcut))
                .font(.caption)
                .foregroundStyle(.orange)
                .fixedSize(horizontal: false, vertical: true)
            HStack(spacing: 8) {
                if refusal.conflict.canMove {
                    Button("Move \(refusal.shortcut.displayText) Here") {
                        let conflict = keymap.assign(refusal.shortcut, to: refusal.commandID, moving: true)
                        self.refusal = conflict.map {
                            KeymapRefusal(commandID: refusal.commandID, shortcut: refusal.shortcut, conflict: $0)
                        }
                    }
                }
                Button("Dismiss") {
                    self.refusal = nil
                }
            }
            .controlSize(.small)
        }
    }

    private func shortcutLabel(_ descriptor: DamselCommandDescriptor, isRecording: Bool) -> String {
        if isRecording {
            return "Type shortcut..."
        }
        return descriptor.shortcut?.displayText ?? "None"
    }

    private func resetShortcut(of commandID: DamselCommandID) {
        guard let conflict = keymap.reset(commandID) else {
            refusal = nil
            return
        }
        if let shortcut = Keymap.defaultShortcut(for: commandID) {
            refusal = KeymapRefusal(commandID: commandID, shortcut: shortcut, conflict: conflict)
        }
    }

    // MARK: Recording

    private func startRecording(_ commandID: DamselCommandID) {
        refusal = nil
        recordingID = commandID
        recordingWindowNumber = NSApp.keyWindow?.windowNumber
        installKeyMonitor()
    }

    private func stopRecording() {
        recordingID = nil
        recordingWindowNumber = nil
        removeKeyMonitor()
    }

    /// The monitor is there only while a command is recorded.
    private func installKeyMonitor() {
        guard keyMonitor == nil else {
            return
        }
        keyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
            // AppKit calls a local monitor on the main thread.
            let handled = MainActor.assumeIsolated {
                handleRecordedKey(event)
            }
            return handled ? nil : event
        }
    }

    private func removeKeyMonitor() {
        if let keyMonitor {
            NSEvent.removeMonitor(keyMonitor)
        }
        keyMonitor = nil
    }

    /// True when the key was taken for the recording.
    private func handleRecordedKey(_ event: NSEvent) -> Bool {
        guard let commandID = recordingID else {
            return false
        }
        guard let windowNumber = recordingWindowNumber,
              event.window?.windowNumber == windowNumber
        else {
            stopRecording()
            return false
        }
        let outcome = KeyRecording.outcome(
            characters: event.characters(byApplyingModifiers: []),
            modifiers: Self.modifiers(of: event.modifierFlags)
        )
        switch outcome {
        case .ignore:
            NSSound.beep()
        case .cancel:
            stopRecording()
        case .shortcut(let shortcut):
            stopRecording()
            if let conflict = keymap.assign(shortcut, to: commandID) {
                refusal = KeymapRefusal(commandID: commandID, shortcut: shortcut, conflict: conflict)
            } else {
                refusal = nil
            }
        }
        return true
    }

    private static func modifiers(of flags: NSEvent.ModifierFlags) -> Set<DamselCommandShortcut.Modifier> {
        var modifiers: Set<DamselCommandShortcut.Modifier> = []
        if flags.contains(.command) {
            modifiers.insert(.command)
        }
        if flags.contains(.option) {
            modifiers.insert(.option)
        }
        if flags.contains(.shift) {
            modifiers.insert(.shift)
        }
        if flags.contains(.control) {
            modifiers.insert(.control)
        }
        return modifiers
    }
}

/// A shortcut the keymap refused for a command, and why.
private struct KeymapRefusal: Equatable {
    let commandID: DamselCommandID
    let shortcut: DamselCommandShortcut
    let conflict: KeymapConflict
}

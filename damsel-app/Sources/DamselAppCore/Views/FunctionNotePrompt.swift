import AppKit

/// Asks for the new name or for the comment of a function of the open
/// project in a small dialog (MAC-F14). The store sends the answer to
/// the server, which keeps renames and comments in the project.
@MainActor
public enum FunctionNotePrompt {
    /// Renames the function that holds the selected instruction. When
    /// the project knows no function there, the store says so in the
    /// banner and no dialog opens.
    public static func renameFunctionOfSelection(in store: WorkbenchStore) {
        Task { @MainActor in
            guard let function = await store.functionOfSelection() else {
                return
            }
            FunctionNotePrompt.rename(function, in: store)
        }
    }

    /// Edits the comment of the function that holds the selected
    /// instruction.
    public static func editCommentOfSelection(in store: WorkbenchStore) {
        Task { @MainActor in
            guard let function = await store.functionOfSelection() else {
                return
            }
            FunctionNotePrompt.editComment(of: function, in: store)
        }
    }

    public static func rename(_ function: ProjectFunction, in store: WorkbenchStore) {
        // Another project can open while the dialog shows. The name was
        // typed for this one, so it is dropped then.
        let session = store.annotationSessionKey
        guard let name = newName(for: function), session == store.annotationSessionKey else {
            return
        }
        Task { await store.renameFunction(function.address, to: name) }
    }

    public static func editComment(of function: ProjectFunction, in store: WorkbenchStore) {
        Task { @MainActor in
            // The dialog starts with what the server has now, not with a
            // cache that may still be empty.
            guard let current = await store.commentForEditing(of: function.address) else {
                return
            }
            // Another project can open while the dialog shows. The text
            // was typed for this one, so it is dropped then.
            let session = store.annotationSessionKey
            guard let text = newComment(for: function, current: current.text, othersWrote: current.othersWrote),
                  text != current.text,
                  session == store.annotationSessionKey
            else {
                return
            }
            await store.setComment(text, on: function.address)
        }
    }

    /// The name the user typed, nil when the user cancelled, typed
    /// nothing or left the name as it was.
    private static func newName(for function: ProjectFunction) -> String? {
        let alert = NSAlert()
        alert.messageText = "Rename Function"
        alert.informativeText = "Type a name for \(ProjectNotes.displayName(of: function)) at "
            + "\(DamselFormat.address(function.address)). The project keeps the name."
        alert.addButton(withTitle: "Rename")
        alert.addButton(withTitle: "Cancel")

        let field = NSTextField(string: function.name ?? "")
        field.frame = NSRect(x: 0, y: 0, width: 300, height: 24)
        field.setAccessibilityLabel("Function name")
        alert.accessoryView = field
        alert.window.initialFirstResponder = field

        guard alert.runModal() == .alertFirstButtonReturn else {
            return nil
        }
        let name = ProjectNotes.cleanName(field.stringValue)
        guard !name.isEmpty, name != function.name else {
            return nil
        }
        return name
    }

    /// The comment the user typed, nil when the user cancelled. A
    /// comment can have several lines, so it is typed into a text view:
    /// Return starts a new line there and does not press Save. When the
    /// function has comments of others too, the dialog says that it
    /// does not edit those.
    private static func newComment(
        for function: ProjectFunction,
        current: String,
        othersWrote: Bool
    ) -> String? {
        let alert = NSAlert()
        alert.messageText = "Edit Comment"
        alert.informativeText = ProjectNotes.commentPromptText(for: function, othersWrote: othersWrote)
        alert.addButton(withTitle: "Save")
        alert.addButton(withTitle: "Cancel")

        let scrollView = NSTextView.scrollableTextView()
        scrollView.frame = NSRect(x: 0, y: 0, width: 360, height: 120)
        scrollView.borderType = .bezelBorder
        guard let textView = scrollView.documentView as? NSTextView else {
            return nil
        }
        textView.string = current
        textView.isRichText = false
        textView.allowsUndo = true
        textView.font = NSFont.monospacedSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        // The text is stored as it is typed.
        textView.isAutomaticQuoteSubstitutionEnabled = false
        textView.isAutomaticDashSubstitutionEnabled = false
        textView.isAutomaticTextReplacementEnabled = false
        textView.setAccessibilityLabel("Comment")
        alert.accessoryView = scrollView
        alert.window.initialFirstResponder = textView

        guard alert.runModal() == .alertFirstButtonReturn else {
            return nil
        }
        return textView.string
    }
}

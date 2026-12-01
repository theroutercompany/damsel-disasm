import AppKit

/// Asks for the new name of a bookmark in a small dialog (MAC-F11).
@MainActor
public enum BookmarkRenamePrompt {
    /// Renames the bookmark of the selected instruction. Beeps when the
    /// selected instruction has no bookmark.
    public static func renameSelectedBookmark(in store: WorkbenchStore) {
        guard let bookmark = store.selectedBookmark else {
            NSSound.beep()
            return
        }
        rename(bookmark, in: store)
    }

    /// Renames the bookmark at the address. Does nothing when the
    /// address has no bookmark.
    public static func renameBookmark(at address: UInt64, in store: WorkbenchStore) {
        guard let bookmark = store.bookmarks.bookmark(at: address) else {
            return
        }
        rename(bookmark, in: store)
    }

    private static func rename(_ bookmark: Bookmark, in store: WorkbenchStore) {
        guard let name = newName(for: bookmark) else {
            return
        }
        store.renameBookmark(at: bookmark.address, to: name)
    }

    /// The name the user typed, nil when the user cancelled.
    private static func newName(for bookmark: Bookmark) -> String? {
        let alert = NSAlert()
        alert.messageText = "Rename Bookmark"
        alert.informativeText = "Type a name for the bookmark at \(DamselFormat.address(bookmark.address))."
        alert.addButton(withTitle: "Rename")
        alert.addButton(withTitle: "Cancel")

        let field = NSTextField(string: bookmark.name)
        field.frame = NSRect(x: 0, y: 0, width: 300, height: 24)
        field.setAccessibilityLabel("Bookmark name")
        alert.accessoryView = field
        alert.window.initialFirstResponder = field

        guard alert.runModal() == .alertFirstButtonReturn else {
            return nil
        }
        return field.stringValue
    }
}

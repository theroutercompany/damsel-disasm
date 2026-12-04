import Combine
import Foundation

/// The shortcuts of the commands, as the user chose them in Settings
/// (MAC-F22). A change applies when it is made and is kept in the
/// defaults database. Nil keeps the keymap in memory only.
///
/// The menus, the palette and the tooltips read the shortcut of a
/// command here. A stored keymap that cannot be read gives the defaults
/// for the entries it cannot read, and never stops the launch.
@MainActor
public final class KeymapStore: ObservableObject {
    /// The key of the keymap in the defaults database.
    public static let defaultsKey = "DamselKeymap"

    @Published public private(set) var current = Keymap()

    private let defaults: UserDefaults?

    public init(defaults: UserDefaults? = nil) {
        self.defaults = defaults
        if let defaults {
            current = Keymap(storedValue: defaults.object(forKey: Self.defaultsKey))
        }
    }

    /// The shortcut the command has now. Nil when it has none.
    public func shortcut(for commandID: DamselCommandID) -> DamselCommandShortcut? {
        current.shortcut(for: commandID)
    }

    /// The descriptor of the command with the shortcut it has now.
    public func descriptor(for commandID: DamselCommandID) -> DamselCommandDescriptor {
        current.descriptor(for: commandID)
    }

    /// Every command with the shortcut it has now.
    public var descriptors: [DamselCommandDescriptor] {
        current.descriptors
    }

    /// Gives the command the shortcut. Returns the conflict that refused
    /// it, nil when the command has it now. `moving` takes the shortcut
    /// from another command that has it.
    @discardableResult
    public func assign(
        _ shortcut: DamselCommandShortcut,
        to commandID: DamselCommandID,
        moving: Bool = false
    ) -> KeymapConflict? {
        var next = current
        let conflict = next.assign(shortcut, to: commandID, moving: moving)
        if conflict == nil {
            apply(next)
        }
        return conflict
    }

    /// The command has no shortcut.
    public func clear(_ commandID: DamselCommandID) {
        var next = current
        next.clear(commandID)
        apply(next)
    }

    /// Gives the command its default shortcut back, like `assign`.
    @discardableResult
    public func reset(_ commandID: DamselCommandID, moving: Bool = false) -> KeymapConflict? {
        var next = current
        let conflict = next.reset(commandID, moving: moving)
        if conflict == nil {
            apply(next)
        }
        return conflict
    }

    /// Every command has its default shortcut, and nothing is stored.
    public func resetAll() {
        var next = current
        next.resetAll()
        apply(next)
        defaults?.removeObject(forKey: Self.defaultsKey)
    }

    private func apply(_ next: Keymap) {
        guard next != current else {
            return
        }
        current = next
        guard let defaults else {
            return
        }
        let value = next.storedValue
        if value.isEmpty {
            defaults.removeObject(forKey: Self.defaultsKey)
        } else {
            defaults.set(value, forKey: Self.defaultsKey)
        }
    }
}

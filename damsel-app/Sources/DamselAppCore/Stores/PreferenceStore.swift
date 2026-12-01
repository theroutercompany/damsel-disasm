import Combine
import Foundation

/// How high the rows of the listing are (MAC-F21).
public enum RowDensity: String, CaseIterable, Identifiable, Sendable {
    case compact
    case regular
    case roomy

    public var id: String {
        rawValue
    }

    public var title: String {
        switch self {
        case .compact:
            return "Compact"
        case .regular:
            return "Regular"
        case .roomy:
            return "Roomy"
        }
    }

    /// The room above and below the text of a row, in points.
    var rowPadding: Int {
        switch self {
        case .compact:
            return 10
        case .regular:
            return 18
        case .roomy:
            return 26
        }
    }
}

/// The light or dark look of the app (MAC-F21).
public enum AppearancePreference: String, CaseIterable, Identifiable, Sendable {
    case system
    case light
    case dark

    public var id: String {
        rawValue
    }

    public var title: String {
        switch self {
        case .system:
            return "System"
        case .light:
            return "Light"
        case .dark:
            return "Dark"
        }
    }
}

/// The case of the hex digits of a shown address (MAC-F21).
public enum AddressCase: String, CaseIterable, Identifiable, Sendable {
    case lower
    case upper

    public var id: String {
        rawValue
    }

    public var title: String {
        switch self {
        case .lower:
            return "0x1f (small)"
        case .upper:
            return "0x1F (capital)"
        }
    }

    /// The address as text for the screen.
    public func address(_ value: UInt64?) -> String {
        DamselFormat.displayAddress(value, case: self)
    }
}

/// The keys of the preferences in the defaults database.
public enum PreferenceKey {
    public static let listingFontSize = "DamselListingFontSize"
    public static let rowDensity = "DamselListingRowDensity"
    public static let appearance = "DamselAppearance"
    public static let decodeLimit = "DamselDefaultDecodeLimit"
    public static let addressCase = "DamselAddressCase"
    public static let reopenLastSession = "DamselReopenLastSession"

    public static let all = [listingFontSize, rowDensity, appearance, decodeLimit, addressCase, reopenLastSession]
}

/// The default of each preference and the range of each number. The
/// defaults are what the app did before it had preferences.
public enum PreferenceDefaults {
    /// The size of the text of the listing, in points.
    public static let listingFontSize = 13
    public static let listingFontSizeRange = 10...20
    public static let rowDensity = RowDensity.regular
    public static let appearance = AppearancePreference.dark
    /// How many instructions a new decode asks for.
    public static let decodeLimit = 1000
    /// The server decodes at most 4096 instructions for one request.
    public static let decodeLimitRange = 1...4096
    public static let addressCase = AddressCase.lower
    /// The app reopens what was open when it quit (MAC-F12).
    public static let reopenLastSession = true
}

/// How the listing draws its rows: the part of the preferences the
/// table follows.
public struct ListingStyle: Equatable, Sendable {
    public var fontSize: Int
    public var density: RowDensity
    public var addressCase: AddressCase

    public init(fontSize: Int, density: RowDensity, addressCase: AddressCase) {
        self.fontSize = fontSize
        self.density = density
        self.addressCase = addressCase
    }

    public static let standard = ListingStyle(
        fontSize: PreferenceDefaults.listingFontSize,
        density: PreferenceDefaults.rowDensity,
        addressCase: PreferenceDefaults.addressCase
    )

    /// The size of the text of the Address and the Opcode columns.
    public var secondaryFontSize: Int {
        fontSize - 2
    }

    /// The height of a row of the table, in points.
    public var rowHeight: Double {
        Double(fontSize + density.rowPadding)
    }
}

/// The preferences of the Settings window (MAC-F21). A choice applies
/// when it is made and is kept in the defaults database. Nil keeps the
/// choices in memory only.
@MainActor
public final class PreferenceStore: ObservableObject {
    @Published public private(set) var listingFontSize = PreferenceDefaults.listingFontSize
    @Published public private(set) var rowDensity = PreferenceDefaults.rowDensity
    @Published public private(set) var appearance = PreferenceDefaults.appearance
    @Published public private(set) var defaultDecodeLimit = PreferenceDefaults.decodeLimit
    @Published public private(set) var addressCase = PreferenceDefaults.addressCase
    @Published public private(set) var reopensLastSession = PreferenceDefaults.reopenLastSession

    private let defaults: UserDefaults?

    public init(defaults: UserDefaults? = nil) {
        self.defaults = defaults
        guard let defaults else {
            return
        }
        listingFontSize = Self.storedInteger(
            PreferenceKey.listingFontSize,
            in: defaults,
            range: PreferenceDefaults.listingFontSizeRange,
            fallback: PreferenceDefaults.listingFontSize
        )
        rowDensity = (defaults.object(forKey: PreferenceKey.rowDensity) as? String)
            .flatMap(RowDensity.init(rawValue:)) ?? PreferenceDefaults.rowDensity
        appearance = (defaults.object(forKey: PreferenceKey.appearance) as? String)
            .flatMap(AppearancePreference.init(rawValue:)) ?? PreferenceDefaults.appearance
        defaultDecodeLimit = Self.storedInteger(
            PreferenceKey.decodeLimit,
            in: defaults,
            range: PreferenceDefaults.decodeLimitRange,
            fallback: PreferenceDefaults.decodeLimit
        )
        addressCase = (defaults.object(forKey: PreferenceKey.addressCase) as? String)
            .flatMap(AddressCase.init(rawValue:)) ?? PreferenceDefaults.addressCase
        reopensLastSession = Self.storedFlag(
            PreferenceKey.reopenLastSession,
            in: defaults,
            fallback: PreferenceDefaults.reopenLastSession
        )
        followsSelection = Self.storedFlag(
            PreferenceKey.followsSelection,
            in: defaults,
            fallback: PreferenceDefaults.followsSelection
        )
    }

    /// A stored flag. Any other stored value, a number or a text too,
    /// counts as nothing stored.
    private static func storedFlag(_ key: String, in defaults: UserDefaults, fallback: Bool) -> Bool {
        guard let number = defaults.object(forKey: key) as? NSNumber,
              CFGetTypeID(number) == CFBooleanGetTypeID()
        else {
            return fallback
        }
        return number.boolValue
    }

    /// A stored number. A value that is not a whole number or is outside
    /// its range counts as nothing stored.
    private static func storedInteger(
        _ key: String,
        in defaults: UserDefaults,
        range: ClosedRange<Int>,
        fallback: Int
    ) -> Int {
        guard let stored = defaults.object(forKey: key) else {
            return fallback
        }
        // A flag reads as 0 or 1, but it is not a number the app stored.
        if let number = stored as? NSNumber, CFGetTypeID(number) == CFBooleanGetTypeID() {
            return fallback
        }
        guard let value = stored as? Int, range.contains(value) else {
            return fallback
        }
        return value
    }

    private static func clamp(_ value: Int, to range: ClosedRange<Int>) -> Int {
        min(max(value, range.lowerBound), range.upperBound)
    }

    /// A value outside its range that became the current value changes
    /// nothing. The change is announced all the same, so a field that
    /// shows the typed value shows the current one again.
    private func announceRejectedValue(_ value: Int, clampedTo clamped: Int) {
        if value != clamped {
            objectWillChange.send()
        }
    }

    /// How the listing draws its rows.
    public var listingStyle: ListingStyle {
        ListingStyle(fontSize: listingFontSize, density: rowDensity, addressCase: addressCase)
    }

    /// A size outside the range becomes the nearest allowed size.
    public func setListingFontSize(_ value: Int) {
        let size = Self.clamp(value, to: PreferenceDefaults.listingFontSizeRange)
        guard size != listingFontSize else {
            announceRejectedValue(value, clampedTo: size)
            return
        }
        listingFontSize = size
        defaults?.set(size, forKey: PreferenceKey.listingFontSize)
    }

    public func setRowDensity(_ value: RowDensity) {
        guard value != rowDensity else {
            return
        }
        rowDensity = value
        defaults?.set(value.rawValue, forKey: PreferenceKey.rowDensity)
    }

    public func setAppearance(_ value: AppearancePreference) {
        guard value != appearance else {
            return
        }
        appearance = value
        defaults?.set(value.rawValue, forKey: PreferenceKey.appearance)
    }

    /// A limit outside the range becomes the nearest allowed limit.
    public func setDefaultDecodeLimit(_ value: Int) {
        let limit = Self.clamp(value, to: PreferenceDefaults.decodeLimitRange)
        guard limit != defaultDecodeLimit else {
            announceRejectedValue(value, clampedTo: limit)
            return
        }
        defaultDecodeLimit = limit
        defaults?.set(limit, forKey: PreferenceKey.decodeLimit)
    }

    public func setAddressCase(_ value: AddressCase) {
        guard value != addressCase else {
            return
        }
        addressCase = value
        defaults?.set(value.rawValue, forKey: PreferenceKey.addressCase)
    }

    public func setReopensLastSession(_ value: Bool) {
        guard value != reopensLastSession else {
            return
        }
        reopensLastSession = value
        defaults?.set(value, forKey: PreferenceKey.reopenLastSession)
    }

    /// Puts every preference back to its default and stores nothing.
    public func restoreDefaults() {
        setListingFontSize(PreferenceDefaults.listingFontSize)
        setRowDensity(PreferenceDefaults.rowDensity)
        setAppearance(PreferenceDefaults.appearance)
        setDefaultDecodeLimit(PreferenceDefaults.decodeLimit)
        setAddressCase(PreferenceDefaults.addressCase)
        setReopensLastSession(PreferenceDefaults.reopenLastSession)
        for key in PreferenceKey.all {
            defaults?.removeObject(forKey: key)
        }
        setFollowsSelection(PreferenceDefaults.followsSelection)
        defaults?.removeObject(forKey: PreferenceKey.followsSelection)
    }

    // MARK: - Follow the selection (MAC-F08)

    /// True while the pseudocode and the graph on screen load the
    /// function of the selected instruction.
    @Published public private(set) var followsSelection = PreferenceDefaults.followsSelection

    public func setFollowsSelection(_ value: Bool) {
        guard value != followsSelection else {
            return
        }
        followsSelection = value
        defaults?.set(value, forKey: PreferenceKey.followsSelection)
    }
}

extension PreferenceKey {
    /// Whether the pseudocode and the graph follow the selection (MAC-F08).
    public static let followsSelection = "DamselFollowsSelection"
}

extension PreferenceDefaults {
    /// The pseudocode and the graph follow the selection until the user
    /// turns it off.
    public static let followsSelection = true
}

import Combine
import Foundation
import XCTest
@testable import DamselAppCore

/// The preferences of the Settings window (MAC-F21): the defaults, the
/// allowed ranges, what is stored, Restore Defaults, the row height of
/// the listing, the case of a shown address and the default limit of a
/// decode.
final class PreferenceTests: XCTestCase {
    private var defaults: UserDefaults!
    private var suiteName = ""

    override func setUp() {
        super.setUp()
        suiteName = "damsel.tests.preferences.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)
    }

    override func tearDown() {
        defaults?.removePersistentDomain(forName: suiteName)
        defaults = nil
        super.tearDown()
    }

    // MARK: - Defaults

    /// The defaults are what the app did before it had preferences.
    @MainActor
    func testDefaultsAreTheValuesFromBeforeTheSettings() {
        let preferences = PreferenceStore(defaults: defaults)

        XCTAssertEqual(preferences.listingFontSize, 13)
        XCTAssertEqual(preferences.rowDensity, .regular)
        XCTAssertEqual(preferences.appearance, .dark)
        XCTAssertEqual(preferences.defaultDecodeLimit, 1000)
        XCTAssertEqual(preferences.addressCase, .lower)

        XCTAssertEqual(PreferenceDefaults.listingFontSize, 13)
        XCTAssertEqual(PreferenceDefaults.listingFontSizeRange, 10...20)
        XCTAssertEqual(PreferenceDefaults.rowDensity, .regular)
        XCTAssertEqual(PreferenceDefaults.appearance, .dark)
        XCTAssertEqual(PreferenceDefaults.decodeLimit, 1000)
        XCTAssertEqual(PreferenceDefaults.decodeLimitRange, 1...4096)
        XCTAssertEqual(PreferenceDefaults.addressCase, .lower)
    }

    @MainActor
    func testStoreWithoutDefaultsKeepsTheChoicesInMemory() {
        let first = PreferenceStore()
        first.setListingFontSize(16)
        first.setAddressCase(.upper)
        XCTAssertEqual(first.listingFontSize, 16)
        XCTAssertEqual(first.addressCase, .upper)

        let second = PreferenceStore()
        XCTAssertEqual(second.listingFontSize, 13)
        XCTAssertEqual(second.addressCase, .lower)
    }

    // MARK: - Ranges

    @MainActor
    func testNewValueIsClampedToItsRange() {
        let preferences = PreferenceStore(defaults: defaults)

        preferences.setListingFontSize(4)
        XCTAssertEqual(preferences.listingFontSize, 10)
        preferences.setListingFontSize(64)
        XCTAssertEqual(preferences.listingFontSize, 20)
        XCTAssertEqual(defaults.object(forKey: PreferenceKey.listingFontSize) as? Int, 20)
        preferences.setListingFontSize(15)
        XCTAssertEqual(preferences.listingFontSize, 15)

        preferences.setDefaultDecodeLimit(0)
        XCTAssertEqual(preferences.defaultDecodeLimit, 1)
        preferences.setDefaultDecodeLimit(-5)
        XCTAssertEqual(preferences.defaultDecodeLimit, 1)
        preferences.setDefaultDecodeLimit(1_000_000)
        XCTAssertEqual(preferences.defaultDecodeLimit, 4096)
        XCTAssertEqual(defaults.object(forKey: PreferenceKey.decodeLimit) as? Int, 4096)
        preferences.setDefaultDecodeLimit(256)
        XCTAssertEqual(preferences.defaultDecodeLimit, 256)
    }

    /// A stored number outside its range counts as nothing stored.
    @MainActor
    func testStoredValueOutsideItsRangeFallsBackToTheDefault() {
        defaults.set(99, forKey: PreferenceKey.listingFontSize)
        defaults.set(0, forKey: PreferenceKey.decodeLimit)
        var preferences = PreferenceStore(defaults: defaults)
        XCTAssertEqual(preferences.listingFontSize, 13)
        XCTAssertEqual(preferences.defaultDecodeLimit, 1000)

        defaults.set(9, forKey: PreferenceKey.listingFontSize)
        defaults.set(4097, forKey: PreferenceKey.decodeLimit)
        preferences = PreferenceStore(defaults: defaults)
        XCTAssertEqual(preferences.listingFontSize, 13)
        XCTAssertEqual(preferences.defaultDecodeLimit, 1000)

        // The ends of the ranges are allowed.
        defaults.set(10, forKey: PreferenceKey.listingFontSize)
        defaults.set(4096, forKey: PreferenceKey.decodeLimit)
        preferences = PreferenceStore(defaults: defaults)
        XCTAssertEqual(preferences.listingFontSize, 10)
        XCTAssertEqual(preferences.defaultDecodeLimit, 4096)
    }

    /// A stored value of another type counts as nothing stored.
    @MainActor
    func testStoredValueOfTheWrongTypeFallsBackToTheDefault() {
        defaults.set("large", forKey: PreferenceKey.listingFontSize)
        defaults.set(7, forKey: PreferenceKey.rowDensity)
        defaults.set("sepia", forKey: PreferenceKey.appearance)
        defaults.set("many", forKey: PreferenceKey.decodeLimit)
        defaults.set(["upper"], forKey: PreferenceKey.addressCase)

        let preferences = PreferenceStore(defaults: defaults)
        XCTAssertEqual(preferences.listingFontSize, 13)
        XCTAssertEqual(preferences.rowDensity, .regular)
        XCTAssertEqual(preferences.appearance, .dark)
        XCTAssertEqual(preferences.defaultDecodeLimit, 1000)
        XCTAssertEqual(preferences.addressCase, .lower)
    }

    /// A stored flag is not a number, though it reads as 0 or 1.
    @MainActor
    func testStoredFlagIsNotANumber() {
        defaults.set(true, forKey: PreferenceKey.decodeLimit)
        defaults.set(true, forKey: PreferenceKey.listingFontSize)
        var preferences = PreferenceStore(defaults: defaults)
        XCTAssertEqual(preferences.defaultDecodeLimit, 1000)
        XCTAssertEqual(preferences.listingFontSize, 13)

        // The number 1 is a limit. The flag is removed first: the number 1
        // equals a true flag, so the store of the system can keep the flag.
        defaults.removeObject(forKey: PreferenceKey.decodeLimit)
        defaults.set(1, forKey: PreferenceKey.decodeLimit)
        preferences = PreferenceStore(defaults: defaults)
        XCTAssertEqual(preferences.defaultDecodeLimit, 1)
    }

    /// A field that shows a typed value outside the range must show the
    /// current value again, so the store announces a change.
    @MainActor
    func testValueClampedToTheCurrentOneIsAnnounced() {
        let preferences = PreferenceStore(defaults: defaults)
        preferences.setListingFontSize(20)
        preferences.setDefaultDecodeLimit(4096)
        var changes = 0
        let observation = preferences.objectWillChange.sink { _ in changes += 1 }
        defer { observation.cancel() }

        preferences.setListingFontSize(64)
        XCTAssertEqual(preferences.listingFontSize, 20)
        XCTAssertEqual(changes, 1)
        preferences.setDefaultDecodeLimit(99_999)
        XCTAssertEqual(preferences.defaultDecodeLimit, 4096)
        XCTAssertEqual(changes, 2)

        // The current value itself changes nothing.
        preferences.setListingFontSize(20)
        preferences.setDefaultDecodeLimit(4096)
        preferences.setRowDensity(.regular)
        XCTAssertEqual(changes, 2)
    }

    // MARK: - Persistence

    @MainActor
    func testChoicesPersist() {
        let first = PreferenceStore(defaults: defaults)
        first.setListingFontSize(17)
        first.setRowDensity(.compact)
        first.setAppearance(.light)
        first.setDefaultDecodeLimit(250)
        first.setAddressCase(.upper)

        XCTAssertEqual(defaults.object(forKey: PreferenceKey.listingFontSize) as? Int, 17)
        XCTAssertEqual(defaults.string(forKey: PreferenceKey.rowDensity), "compact")
        XCTAssertEqual(defaults.string(forKey: PreferenceKey.appearance), "light")
        XCTAssertEqual(defaults.object(forKey: PreferenceKey.decodeLimit) as? Int, 250)
        XCTAssertEqual(defaults.string(forKey: PreferenceKey.addressCase), "upper")

        let second = PreferenceStore(defaults: defaults)
        XCTAssertEqual(second.listingFontSize, 17)
        XCTAssertEqual(second.rowDensity, .compact)
        XCTAssertEqual(second.appearance, .light)
        XCTAssertEqual(second.defaultDecodeLimit, 250)
        XCTAssertEqual(second.addressCase, .upper)

        second.setRowDensity(.roomy)
        second.setAppearance(.system)
        let third = PreferenceStore(defaults: defaults)
        XCTAssertEqual(third.rowDensity, .roomy)
        XCTAssertEqual(third.appearance, .system)
    }

    @MainActor
    func testRestoreDefaultsResetsEveryChoice() {
        let preferences = PreferenceStore(defaults: defaults)
        preferences.setListingFontSize(18)
        preferences.setRowDensity(.roomy)
        preferences.setAppearance(.system)
        preferences.setDefaultDecodeLimit(64)
        preferences.setAddressCase(.upper)

        preferences.restoreDefaults()

        XCTAssertEqual(preferences.listingFontSize, 13)
        XCTAssertEqual(preferences.rowDensity, .regular)
        XCTAssertEqual(preferences.appearance, .dark)
        XCTAssertEqual(preferences.defaultDecodeLimit, 1000)
        XCTAssertEqual(preferences.addressCase, .lower)
        for key in PreferenceKey.all {
            XCTAssertNil(defaults.object(forKey: key), key)
        }

        let next = PreferenceStore(defaults: defaults)
        XCTAssertEqual(next.listingFontSize, 13)
        XCTAssertEqual(next.rowDensity, .regular)
        XCTAssertEqual(next.appearance, .dark)
        XCTAssertEqual(next.defaultDecodeLimit, 1000)
        XCTAssertEqual(next.addressCase, .lower)
    }

    // MARK: - The listing

    /// Regular rows at 13 points are as high as the rows were before.
    func testRowHeightFollowsTheDensityAndTheFontSize() {
        XCTAssertEqual(ListingStyle.standard.rowHeight, 31)
        XCTAssertEqual(ListingStyle.standard.fontSize, 13)
        XCTAssertEqual(ListingStyle.standard.secondaryFontSize, 11)

        func height(_ fontSize: Int, _ density: RowDensity) -> Double {
            ListingStyle(fontSize: fontSize, density: density, addressCase: .lower).rowHeight
        }
        XCTAssertEqual(height(13, .compact), 23)
        XCTAssertEqual(height(13, .regular), 31)
        XCTAssertEqual(height(13, .roomy), 39)
        XCTAssertEqual(height(10, .compact), 20)
        XCTAssertEqual(height(20, .regular), 38)
        XCTAssertEqual(height(20, .roomy), 46)
    }

    @MainActor
    func testListingStyleFollowsThePreferences() {
        let preferences = PreferenceStore(defaults: defaults)
        XCTAssertEqual(preferences.listingStyle, ListingStyle.standard)

        preferences.setListingFontSize(16)
        preferences.setRowDensity(.compact)
        preferences.setAddressCase(.upper)
        XCTAssertEqual(
            preferences.listingStyle,
            ListingStyle(fontSize: 16, density: .compact, addressCase: .upper)
        )
        XCTAssertEqual(preferences.listingStyle.rowHeight, 26)
    }

    // MARK: - Address case

    func testShownAddressFollowsTheCase() {
        XCTAssertEqual(DamselFormat.displayAddress(0x1000004bc, case: .lower), "0x1000004bc")
        XCTAssertEqual(DamselFormat.displayAddress(0x1000004bc, case: .upper), "0x1000004BC")
        XCTAssertEqual(DamselFormat.displayAddress(0xabcdef, case: .upper), "0xABCDEF", "the prefix stays small")
        XCTAssertEqual(DamselFormat.displayAddress(0, case: .upper), "0x0")
        XCTAssertEqual(DamselFormat.displayAddress(nil, case: .lower), "n/a")
        XCTAssertEqual(DamselFormat.displayAddress(nil, case: .upper), "n/a")

        XCTAssertEqual(AddressCase.lower.address(0xabcdef), "0xabcdef")
        XCTAssertEqual(AddressCase.upper.address(0xabcdef), "0xABCDEF")
        XCTAssertEqual(AddressCase.upper.address(nil), "n/a")

        // Small digits are the text the app showed before.
        XCTAssertEqual(DamselFormat.displayAddress(0xabcdef, case: .lower), DamselFormat.address(0xabcdef))
    }

    /// The case is for the screen only. What goes to the server, to the
    /// pasteboard and into a route keeps small digits.
    @MainActor
    func testRequestAndCopyFormsKeepSmallDigits() throws {
        let store = WorkbenchStore(client: nil, defaults: defaults)
        store.preferences.setAddressCase(.upper)

        let json = """
        {"address": 4294968508, "opcode": 3573751839, "mnemonic": "nop", "rendered": "nop", "references": []}
        """
        let row = try JSONDecoder().decode(InstructionRow.self, from: Data(json.utf8))

        XCTAssertEqual(DamselFormat.address(row.address), "0x1000004bc")
        XCTAssertEqual(AddressValue(row.address).requestString, "0x1000004bc")
        XCTAssertEqual(DamselFormat.instructionRow(row), "0x1000004bc  0xd503201f  nop")
        XCTAssertEqual(
            CopyFormatter.text(.listing, rows: [row], architecture: "arm64"),
            "0x1000004bc  0xd503201f  nop"
        )
        XCTAssertEqual(WorkbenchRoute(address: row.address).rawValue, "address:0x1000004bc")
        XCTAssertEqual(store.route(for: row).rawValue, "address:0x1000004bc")
    }

    // MARK: - The default limit of a decode

    @MainActor
    func testDefaultLimitReachesAStoreWithAnUneditedLimit() {
        let store = WorkbenchStore(client: nil, defaults: defaults)
        XCTAssertEqual(store.limitText, "1000")

        store.preferences.setDefaultDecodeLimit(250)
        XCTAssertEqual(store.limitText, "250")

        store.preferences.restoreDefaults()
        XCTAssertEqual(store.limitText, "1000")

        // The same text again is not an edit.
        store.limitText = "1000"
        store.preferences.setDefaultDecodeLimit(300)
        XCTAssertEqual(store.limitText, "300")
    }

    @MainActor
    func testDefaultLimitDoesNotOverwriteAnEditedLimit() {
        let store = WorkbenchStore(client: nil, defaults: defaults)
        store.setLimitText("64")

        store.preferences.setDefaultDecodeLimit(250)
        XCTAssertEqual(store.limitText, "64")

        // A limit the user removed stays removed.
        let cleared = WorkbenchStore(client: nil, defaults: defaults)
        XCTAssertEqual(cleared.limitText, "250")
        cleared.setBytesText("0x40")
        XCTAssertEqual(cleared.limitText, "")
        cleared.preferences.setDefaultDecodeLimit(500)
        XCTAssertEqual(cleared.limitText, "")
        XCTAssertEqual(cleared.bytesText, "0x40")
    }

    /// Both ways to make a store read the stored default.
    @MainActor
    func testNewStoreStartsWithTheStoredDefaultLimit() {
        defaults.set(512, forKey: PreferenceKey.decodeLimit)

        let injected = WorkbenchStore(client: nil, defaults: defaults)
        XCTAssertEqual(injected.preferences.defaultDecodeLimit, 512)
        XCTAssertEqual(injected.limitText, "512")

        let app = WorkbenchStore(defaults: defaults, bookmarkStore: nil)
        XCTAssertEqual(app.preferences.defaultDecodeLimit, 512)
        XCTAssertEqual(app.limitText, "512")

        // A store without a defaults database has the built-in default.
        let plain = WorkbenchStore(client: nil)
        XCTAssertEqual(plain.limitText, "1000")
    }

    /// A view that observes the store follows a changed preference.
    @MainActor
    func testStoreAnnouncesAChangedPreference() {
        let store = WorkbenchStore(client: nil, defaults: defaults)
        var changes = 0
        let observation = store.objectWillChange.sink { _ in changes += 1 }
        defer { observation.cancel() }

        store.preferences.setRowDensity(.roomy)
        XCTAssertGreaterThan(changes, 0)
    }
}

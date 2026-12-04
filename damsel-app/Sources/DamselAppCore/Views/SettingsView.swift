import AppKit
import SwiftUI

/// The content of the Settings window (MAC-F21). A choice applies when
/// it is made.
public struct SettingsView: View {
    @ObservedObject private var preferences: PreferenceStore
    /// The shortcuts of the commands (MAC-F22).
    private let keymap: KeymapStore

    public init(preferences: PreferenceStore, keymap: KeymapStore) {
        self.preferences = preferences
        self.keymap = keymap
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Form {
                Section("Listing") {
                    Stepper(
                        "Font size: \(preferences.listingFontSize) pt",
                        value: fontSizeBinding,
                        in: PreferenceDefaults.listingFontSizeRange
                    )
                    Picker("Row density", selection: rowDensityBinding) {
                        ForEach(RowDensity.allCases) { density in
                            Text(density.title).tag(density)
                        }
                    }
                    .pickerStyle(.segmented)
                    Picker("Address digits", selection: addressCaseBinding) {
                        ForEach(AddressCase.allCases) { addressCase in
                            Text(addressCase.title).tag(addressCase)
                        }
                    }
                    .pickerStyle(.segmented)
                }

                Section("Appearance") {
                    Picker("Appearance", selection: appearanceBinding) {
                        ForEach(AppearancePreference.allCases) { appearance in
                            Text(appearance.title).tag(appearance)
                        }
                    }
                    .pickerStyle(.segmented)
                }

                Section("Decode") {
                    LabeledContent("Default instruction limit") {
                        TextField("Limit", value: decodeLimitBinding, format: .number.grouping(.never))
                            .labelsHidden()
                            .multilineTextAlignment(.trailing)
                            .frame(width: 80)
                        Stepper(
                            "Limit",
                            value: decodeLimitBinding,
                            in: PreferenceDefaults.decodeLimitRange,
                            step: 100
                        )
                        .labelsHidden()
                    }
                    Text("A new decode starts with this limit. The server decodes at most \(String(PreferenceDefaults.decodeLimitRange.upperBound)) instructions.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }

                Section("Launch") {
                    Toggle("Reopen the last session at launch", isOn: reopenLastSessionBinding)
                    Text("Opens the binary or the project that was open, at the same place and view.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }

                followSection

                KeymapSettingsView(keymap: keymap)
            }
            .formStyle(.grouped)

            HStack {
                Spacer()
                Button("Restore Defaults") {
                    preferences.restoreDefaults()
                }
            }
            .padding(.horizontal, 20)
            .padding(.bottom, 16)
        }
        // The form scrolls if its rows need more room than this.
        .frame(width: 520, height: 620)
    }

    private var fontSizeBinding: Binding<Int> {
        Binding(
            get: { preferences.listingFontSize },
            set: { preferences.setListingFontSize($0) }
        )
    }

    private var rowDensityBinding: Binding<RowDensity> {
        Binding(
            get: { preferences.rowDensity },
            set: { preferences.setRowDensity($0) }
        )
    }

    private var addressCaseBinding: Binding<AddressCase> {
        Binding(
            get: { preferences.addressCase },
            set: { preferences.setAddressCase($0) }
        )
    }

    private var appearanceBinding: Binding<AppearancePreference> {
        Binding(
            get: { preferences.appearance },
            set: { preferences.setAppearance($0) }
        )
    }

    private var reopenLastSessionBinding: Binding<Bool> {
        Binding(
            get: { preferences.reopensLastSession },
            set: { preferences.setReopensLastSession($0) }
        )
    }

    private var decodeLimitBinding: Binding<Int> {
        Binding(
            get: { preferences.defaultDecodeLimit },
            set: { preferences.setDefaultDecodeLimit($0) }
        )
    }
}

// MARK: - Follow the selection (MAC-F08)

extension SettingsView {
    private var followSection: some View {
        Section("Pseudocode and graph") {
            Toggle("Follow the selection", isOn: followsSelectionBinding)
            Text("The pseudocode and the graph on screen load the function of the selected instruction.")
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    private var followsSelectionBinding: Binding<Bool> {
        Binding(
            get: { preferences.followsSelection },
            set: { preferences.setFollowsSelection($0) }
        )
    }
}

public extension AppearancePreference {
    /// The appearance for `NSApp.appearance`. Nil follows the system.
    var nsAppearance: NSAppearance? {
        switch self {
        case .system:
            return nil
        case .light:
            return NSAppearance(named: .aqua)
        case .dark:
            return NSAppearance(named: .darkAqua)
        }
    }
}

private struct AddressCaseKey: EnvironmentKey {
    static let defaultValue = PreferenceDefaults.addressCase
}

extension EnvironmentValues {
    /// The case of the hex digits of a shown address (MAC-F21).
    var addressCase: AddressCase {
        get { self[AddressCaseKey.self] }
        set { self[AddressCaseKey.self] = newValue }
    }
}

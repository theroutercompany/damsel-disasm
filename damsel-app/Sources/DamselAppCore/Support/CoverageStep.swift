import Foundation

/// Next Unexplored Range and Previous Unexplored Range (issue 538): the
/// range a step goes to, read from the unexplored ranges of the section
/// that holds the selected address (see `ProjectCoverageList`).
enum CoverageStep {
    static let needsProjectReason = "Open an analysed project first. Coverage is read from a project."
    static let noListingReason = "Decode a listing first."
    static let noNextMessage = "No unexplored range starts after the selected instruction."
    static let noPreviousMessage = "No unexplored range starts before the selected instruction."
    static let noSectionMessage = "No section holds the selected instruction."

    /// The section that holds `address`: it starts at or before it and
    /// ends after it. A section with no bytes holds nothing.
    static func section(holding address: UInt64, in sections: [ProjectCoverageSection]) -> ProjectCoverageSection? {
        sections.first { $0.size > 0 && $0.start <= address && address < $0.end }
    }

    /// The range that starts after `address` and nearest to it, nil when
    /// `gaps` has none. At the start of a range, and from inside one, that
    /// is the range after it. The order of `gaps` does not matter.
    static func next(after address: UInt64, in gaps: [ProjectCoverageGap]) -> ProjectCoverageGap? {
        gaps.filter { $0.start > address }.min { $0.start < $1.start }
    }

    /// The range that starts before `address` and nearest to it, nil when
    /// `gaps` has none. From inside a range, not at its start, that is
    /// the range itself; at its start it is the range before. The order
    /// of `gaps` does not matter.
    static func previous(before address: UInt64, in gaps: [ProjectCoverageGap]) -> ProjectCoverageGap? {
        gaps.filter { $0.start < address }.max { $0.start < $1.start }
    }
}

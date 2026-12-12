import Foundation

/// Next Unexplored Range and Previous Unexplored Range (issue 538): the
/// range a step goes to, read from the unexplored ranges of the section
/// that holds the selected address (see `ProjectCoverageList`).
enum CoverageStep {
    static let needsProjectReason = "Open an analysed project first. Coverage is read from a project."
    static let noNextMessage = "No unexplored range starts after the selected instruction."
    static let noPreviousMessage = "No unexplored range starts before the selected instruction."
    static let noSectionMessage = "No section holds the selected instruction."

    /// The section that holds `address`: it starts at or before it and
    /// ends after it. A section with no bytes holds nothing.
    static func section(holding address: UInt64, in sections: [ProjectCoverageSection]) -> ProjectCoverageSection? {
        sections.first { $0.size > 0 && $0.start <= address && address < $0.end }
    }

    /// The bytes an instruction takes at least, which is where a jump can
    /// land: 4 on arm64 and arm64e, 1 elsewhere.
    static func alignment(architecture: String?) -> UInt64 {
        architecture?.hasPrefix("arm64") == true ? 4 : 1
    }

    /// The address a step goes to for `gap`: its start, rounded up to a
    /// multiple of `alignment`. nil when the rounded address is not inside
    /// the range, so the range has no address to go to and a step skips
    /// it. An alignment of 0 counts as 1.
    static func targetStart(of gap: ProjectCoverageGap, alignment: UInt64 = 1) -> UInt64? {
        let step = max(alignment, 1)
        var start = gap.start
        let remainder = start % step
        if remainder != 0 {
            let (rounded, overflow) = start.addingReportingOverflow(step - remainder)
            if overflow {
                return nil
            }
            start = rounded
        }
        return start < gap.end ? start : nil
    }

    /// The address of the range that comes after `address` and nearest to
    /// it, nil when `gaps` has none. The addresses are those of
    /// `targetStart(of:alignment:)`, and the comparison is with them, so
    /// a step from the address of a range goes to the range after it. At
    /// the address of a range, and from inside one, that is the range
    /// after it. The order of `gaps` does not matter.
    static func nextStart(after address: UInt64, in gaps: [ProjectCoverageGap], alignment: UInt64 = 1) -> UInt64? {
        gaps.compactMap { targetStart(of: $0, alignment: alignment) }.filter { $0 > address }.min()
    }

    /// The address of the range that comes before `address` and nearest to
    /// it, nil when `gaps` has none. From inside a range, past its address,
    /// that is the range itself; at its address it is the range before.
    /// The order of `gaps` does not matter.
    static func previousStart(before address: UInt64, in gaps: [ProjectCoverageGap], alignment: UInt64 = 1) -> UInt64? {
        gaps.compactMap { targetStart(of: $0, alignment: alignment) }.filter { $0 < address }.max()
    }
}

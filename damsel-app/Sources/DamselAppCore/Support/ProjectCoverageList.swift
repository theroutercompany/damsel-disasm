import Foundation

/// The Coverage navigator of an open project (issue 531). It lists the
/// sections of the image with the share that functions cover. A section
/// that is opened is cut into `bucketCount` buckets by the server, and the
/// runs of buckets with no function and no string are its unexplored
/// ranges. A range is as coarse as a bucket.
enum ProjectCoverageList {
    /// How many buckets a section is cut into.
    static let bucketCount = 64

    static let noServerMessage = "The Damsel server is not running."
    static let loadingText = "Loading coverage..."
    static let emptyText = "The image has no sections."
    static let loadingRangesText = "Loading ranges..."
    static let sameNameMessage = "Another section has the same name; its ranges cannot be shown."
    static let noRangesText = "No unexplored range at this resolution."

    /// The part of the section that functions cover, from 0 to 1.
    static func fraction(of section: ProjectCoverageSection) -> Double {
        guard section.size > 0 else {
            return 0
        }
        return min(1, Double(section.functionBytes) / Double(section.size))
    }

    /// The share as a whole percent, cut down so that a section is not
    /// shown as whole before it is. A `~` says that some of the covered
    /// bytes are an estimate. A section with no bytes is `empty`.
    static func percentText(for section: ProjectCoverageSection) -> String {
        guard section.size > 0 else {
            return "empty"
        }
        let covered = min(section.functionBytes, section.size)
        // Whole numbers, so that 29 of 100 is 29 and not 28.
        let (scaled, overflow) = covered.multipliedReportingOverflow(by: 100)
        let percent = overflow ? Int(covered / (section.size / 100)) : Int(scaled / section.size)
        return section.estimatedBytes > 0 ? "~\(percent)%" : "\(percent)%"
    }

    /// The second line of a row: the range and what was recovered in it.
    static func detailText(for section: ProjectCoverageSection) -> String {
        let range = "\(DamselFormat.address(section.start))..\(DamselFormat.address(section.end))"
        return [
            range,
            count(section.functions, "function"),
            count(section.strings, "string"),
        ].joined(separator: " · ")
    }

    /// The row of a range: its addresses and its size.
    static func gapText(_ gap: ProjectCoverageGap) -> String {
        let range = "\(DamselFormat.address(gap.start))..\(DamselFormat.address(gap.end))"
        return "\(range) · \(count(Int(clamping: gap.bytes), "byte"))"
    }

    /// The count beside the title, empty before the first answer.
    static func countText(sections: Int) -> String {
        sections == 0 ? "" : count(sections, "section")
    }

    /// The strip and the unexplored ranges of an answer. A bucket is
    /// explored when a function covers a byte of it or starts in it, or a
    /// string starts in it; a target of a reference alone does not make it so. Buckets that
    /// do not touch do not make one range.
    static func detail(from answer: ProjectCoverageSectionResponse) -> ProjectCoverageDetail {
        var strip: [Bool] = []
        var gaps: [ProjectCoverageGap] = []
        var open: ProjectCoverageGap?
        for bucket in answer.buckets {
            let explored = bucket.functionBytes > 0 || bucket.functions > 0 || bucket.strings > 0
            strip.append(explored)
            if explored {
                if let run = open {
                    gaps.append(run)
                    open = nil
                }
            } else if let run = open, run.end == bucket.start {
                open = ProjectCoverageGap(start: run.start, end: bucket.end)
            } else {
                if let run = open {
                    gaps.append(run)
                }
                open = ProjectCoverageGap(start: bucket.start, end: bucket.end)
            }
        }
        if let run = open {
            gaps.append(run)
        }
        return ProjectCoverageDetail(sectionID: answer.section.id, strip: strip, gaps: gaps)
    }

    /// What the list says in place of rows, nil while it has rows or a
    /// refusal to show.
    static func statusText(for load: ProjectCoverageLoad, rowsShown: Int) -> String? {
        switch load {
        case .idle, .loading:
            return rowsShown == 0 ? loadingText : nil
        case .loaded:
            return rowsShown == 0 ? emptyText : nil
        case .failed(let message):
            return message
        }
    }

    /// What an opened section says in place of ranges.
    static func detailStatusText(for load: ProjectCoverageLoad, gaps: Int) -> String? {
        switch load {
        case .idle, .loading:
            return loadingRangesText
        case .loaded:
            return gaps == 0 ? noRangesText : nil
        case .failed(let message):
            return message
        }
    }

    private static func count(_ value: Int, _ noun: String) -> String {
        "\(value) \(noun)\(value == 1 ? "" : "s")"
    }
}

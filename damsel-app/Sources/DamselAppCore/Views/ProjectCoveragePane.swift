import SwiftUI

/// The Coverage list of the open project (issue 531): the sections of the
/// image, each with a bar for the share that functions cover and the
/// counts of what the analysis recovered in it, see `ProjectCoverageList`.
///
/// A click on a section opens its ranges: a strip of the buckets of the
/// section, explored or not, and the unexplored ranges below it. A click
/// on a range goes to its first address on the jump path, so Back returns.
struct ProjectCoveragePane: View {
    @ObservedObject var store: WorkbenchStore

    private static let refreshHelp: String =
        "Asks the server again, for the sections of the project as the analysis has them now."
    private static let sectionHelp: String =
        "Share of the section that functions cover. A ~ says that some of it is an estimate. "
        + "Click to list the ranges where no function and no string was recovered."

    var body: some View {
        let sections = store.projectCoverageSections
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                SectionTitle("Coverage")
                Spacer(minLength: 8)
                Text(ProjectCoverageList.countText(sections: sections.count))
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                Button("Refresh") {
                    Task { await store.loadProjectCoverage() }
                }
                .buttonStyle(.link)
                .font(.system(.caption, design: .monospaced))
                .help(Self.refreshHelp)
            }

            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(sections) { section in
                        ProjectCoverageRow(
                            section: section,
                            isExpanded: store.expandedCoverageSectionID == section.id,
                            toggle: {
                                Task { await store.toggleCoverageSection(section) }
                            }
                        )
                        .help(Self.sectionHelp)
                        if store.expandedCoverageSectionID == section.id {
                            ProjectCoverageRanges(
                                detail: store.coverageDetail,
                                load: store.coverageDetailLoad,
                                open: { gap in
                                    Task { await store.openCoverageGap(gap) }
                                }
                            )
                        }
                    }
                    if let status = ProjectCoverageList.statusText(
                        for: store.projectCoverageLoad,
                        rowsShown: sections.count
                    ) {
                        Text(status)
                            .font(.system(.caption, design: .monospaced))
                            .foregroundStyle(.secondary)
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.vertical, 5)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 12)
        .onAppear {
            loadIfNeeded()
        }
        .onChange(of: store.project?.id) { _, _ in
            // Another project starts with an empty list.
            loadIfNeeded()
        }
        .onChange(of: store.projectCoverageLoad) { _, load in
            // The same project opened again empties the list too, and
            // its id does not change.
            if load == .idle {
                loadIfNeeded()
            }
        }
    }

    /// Asks for the sections when the open project was not asked yet. The
    /// request is not tied to the view, so it is not cancelled when the
    /// navigator is switched while it runs.
    private func loadIfNeeded() {
        Task { await store.loadProjectCoverageIfNeeded() }
    }
}

private struct ProjectCoverageRow: View {
    let section: ProjectCoverageSection
    let isExpanded: Bool
    let toggle: () -> Void

    private var spokenText: String {
        "\(section.name), \(ProjectCoverageList.percentText(for: section)) covered by functions, "
            + ProjectCoverageList.detailText(for: section)
    }

    var body: some View {
        Button(action: toggle) {
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 8) {
                    Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                        .font(.system(.caption2))
                        .foregroundStyle(.secondary)
                        .frame(width: 10)
                        .accessibilityHidden(true)
                    Text(section.name)
                        .font(.system(.caption, design: .monospaced))
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Spacer(minLength: 8)
                    Text(ProjectCoverageList.percentText(for: section))
                        .font(.system(.caption2, design: .monospaced))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                ProjectCoverageBar(fraction: ProjectCoverageList.fraction(of: section))
                Text(ProjectCoverageList.detailText(for: section))
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            .padding(.vertical, 4)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(spokenText)
    }
}

/// A bar filled for `fraction` of its width.
private struct ProjectCoverageBar: View {
    let fraction: Double

    var body: some View {
        GeometryReader { geometry in
            ZStack(alignment: .leading) {
                Rectangle().fill(Color.secondary.opacity(0.2))
                Rectangle()
                    .fill(Color.accentColor)
                    .frame(width: geometry.size.width * fraction)
            }
        }
        .frame(height: 5)
        .accessibilityHidden(true)
    }
}

/// The ranges of the opened section: its strip, then one row for each
/// unexplored range, or the line that says why there are none.
private struct ProjectCoverageRanges: View {
    let detail: ProjectCoverageDetail?
    let load: ProjectCoverageLoad
    let open: (ProjectCoverageGap) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            if let detail {
                HStack(spacing: 1) {
                    ForEach(Array(detail.strip.enumerated()), id: \.offset) { _, explored in
                        Rectangle()
                            .fill(explored ? Color.accentColor : Color.secondary.opacity(0.2))
                    }
                }
                .frame(height: 8)
                .padding(.vertical, 3)
                .accessibilityHidden(true)
                ForEach(detail.gaps) { gap in
                    Button {
                        open(gap)
                    } label: {
                        Text(ProjectCoverageList.gapText(gap))
                            .font(.system(.caption2, design: .monospaced))
                            .lineLimit(1)
                            .truncationMode(.middle)
                            .padding(.vertical, 3)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .help("Jump to \(DamselFormat.address(gap.start))")
                    .accessibilityLabel("Unexplored range, \(ProjectCoverageList.gapText(gap))")
                }
            }
            if let status = ProjectCoverageList.detailStatusText(for: load, gaps: detail?.gaps.count ?? 0) {
                Text(status)
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(.leading, 18)
        .padding(.bottom, 6)
    }
}

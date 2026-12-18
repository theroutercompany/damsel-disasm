import Foundation
import XCTest
@testable import DamselAppCore

/// Next Unexplored Range and Previous Unexplored Range (issue 538): the
/// rule that picks the range, the section that holds an address, the
/// store flow against a stand-in server, the commands and their words in
/// the palette.
final class CoverageStepTests: XCTestCase {
    private static let helper: UInt64 = 0x100000460
    private static let firstGap: UInt64 = 0x10000047c
    // The second and the third range start at 0x1000004a6 and 0x1000004c2.
    // On arm64 a step goes to the next multiple of 4 inside them.
    private static let secondGap: UInt64 = 0x1000004a8
    private static let thirdGap: UInt64 = 0x1000004c4
    private static let stringGap: UInt64 = 0x1000016ec

    private static let refusedSection =
        "section_not_found: the image has no section named `__TEXT:__text`"

    // MARK: - The rule

    private let gaps = [
        ProjectCoverageGap(start: 0x10, end: 0x20),
        ProjectCoverageGap(start: 0x30, end: 0x40),
        ProjectCoverageGap(start: 0x50, end: 0x60),
    ]

    func testNextIsTheFirstRangeThatStartsAfterTheAddress() {
        // Before every range.
        XCTAssertEqual(CoverageStep.nextStart(after: 0x00, in: gaps), gaps[0].start)
        // At the start of a range, the following one.
        XCTAssertEqual(CoverageStep.nextStart(after: 0x10, in: gaps), gaps[1].start)
        // Inside a range, the following one.
        XCTAssertEqual(CoverageStep.nextStart(after: 0x15, in: gaps), gaps[1].start)
        XCTAssertEqual(CoverageStep.nextStart(after: 0x1f, in: gaps), gaps[1].start)
        // At the end of a range, which is explored, and between ranges.
        XCTAssertEqual(CoverageStep.nextStart(after: 0x20, in: gaps), gaps[1].start)
        XCTAssertEqual(CoverageStep.nextStart(after: 0x2f, in: gaps), gaps[1].start)
        XCTAssertEqual(CoverageStep.nextStart(after: 0x35, in: gaps), gaps[2].start)
        // None is left after the start of the last one.
        XCTAssertNil(CoverageStep.nextStart(after: 0x50, in: gaps))
        XCTAssertNil(CoverageStep.nextStart(after: 0x55, in: gaps))
        XCTAssertNil(CoverageStep.nextStart(after: 0x60, in: gaps))
        XCTAssertNil(CoverageStep.nextStart(after: 0x00, in: []))
        // The nearest one wins whatever the order of the ranges.
        XCTAssertEqual(CoverageStep.nextStart(after: 0x00, in: [gaps[2], gaps[0], gaps[1]]), gaps[0].start)
        XCTAssertNil(CoverageStep.nextStart(after: UInt64.max, in: gaps))
    }

    func testPreviousIsTheLastRangeThatStartsBeforeTheAddress() {
        // After every range.
        XCTAssertEqual(CoverageStep.previousStart(before: 0x70, in: gaps), gaps[2].start)
        XCTAssertEqual(CoverageStep.previousStart(before: 0x60, in: gaps), gaps[2].start)
        // Inside a range, the start of that range.
        XCTAssertEqual(CoverageStep.previousStart(before: 0x55, in: gaps), gaps[2].start)
        XCTAssertEqual(CoverageStep.previousStart(before: 0x51, in: gaps), gaps[2].start)
        // At the start of a range, the one before it.
        XCTAssertEqual(CoverageStep.previousStart(before: 0x50, in: gaps), gaps[1].start)
        XCTAssertEqual(CoverageStep.previousStart(before: 0x35, in: gaps), gaps[1].start)
        XCTAssertEqual(CoverageStep.previousStart(before: 0x30, in: gaps), gaps[0].start)
        XCTAssertEqual(CoverageStep.previousStart(before: 0x15, in: gaps), gaps[0].start)
        // None is left before the start of the first one.
        XCTAssertNil(CoverageStep.previousStart(before: 0x10, in: gaps))
        XCTAssertNil(CoverageStep.previousStart(before: 0x05, in: gaps))
        XCTAssertNil(CoverageStep.previousStart(before: 0x00, in: gaps))
        XCTAssertNil(CoverageStep.previousStart(before: 0x70, in: []))
        XCTAssertEqual(CoverageStep.previousStart(before: 0x70, in: [gaps[0], gaps[2], gaps[1]]), gaps[2].start)
    }

    func testTheTargetOfARangeIsItsStartRoundedUpInsideIt() {
        let range = ProjectCoverageGap(start: 0x4a6, end: 0x4b4)
        XCTAssertEqual(CoverageStep.targetStart(of: range), 0x4a6)
        XCTAssertEqual(CoverageStep.targetStart(of: range, alignment: 0), 0x4a6)
        XCTAssertEqual(CoverageStep.targetStart(of: range, alignment: 4), 0x4a8)
        XCTAssertEqual(CoverageStep.targetStart(of: ProjectCoverageGap(start: 0x4a8, end: 0x4b4), alignment: 4), 0x4a8)
        XCTAssertEqual(CoverageStep.targetStart(of: ProjectCoverageGap(start: 0x4a9, end: 0x4b4), alignment: 4), 0x4ac)
        // The last multiple of 4 is inside the range.
        XCTAssertEqual(CoverageStep.targetStart(of: ProjectCoverageGap(start: 0x4a6, end: 0x4a9), alignment: 4), 0x4a8)
        // The rounded address is not inside the range: it has no target.
        XCTAssertNil(CoverageStep.targetStart(of: ProjectCoverageGap(start: 0x4a6, end: 0x4a8), alignment: 4))
        XCTAssertNil(CoverageStep.targetStart(of: ProjectCoverageGap(start: 0x4a5, end: 0x4a7), alignment: 4))
        // The rounding does not wrap around.
        XCTAssertNil(CoverageStep.targetStart(of: ProjectCoverageGap(start: UInt64.max - 1, end: UInt64.max), alignment: 4))
    }

    func testTheAlignmentIsOfTheArchitecture() {
        XCTAssertEqual(CoverageStep.alignment(architecture: "arm64"), 4)
        XCTAssertEqual(CoverageStep.alignment(architecture: "arm64e"), 4)
        XCTAssertEqual(CoverageStep.alignment(architecture: "x86_64"), 1)
        XCTAssertEqual(CoverageStep.alignment(architecture: nil), 1)
    }

    /// Next always advances: the comparison is with the address a step
    /// went to, which is the rounded start, not the start.
    func testStepsOnArm64GoToRoundedStartsAndAlwaysAdvance() {
        let ranges = [
            ProjectCoverageGap(start: 0x47c, end: 0x498),
            ProjectCoverageGap(start: 0x4a6, end: 0x4b4),
            // Rounds to 0x4c0, which is its end: skipped.
            ProjectCoverageGap(start: 0x4be, end: 0x4c0),
            ProjectCoverageGap(start: 0x4c2, end: 0x4d0),
        ]
        var visited: [UInt64] = []
        var address: UInt64 = 0x460
        while let target = CoverageStep.nextStart(after: address, in: ranges, alignment: 4) {
            XCTAssertGreaterThan(target, address)
            XCTAssertEqual(target % 4, 0)
            visited.append(target)
            address = target
        }
        XCTAssertEqual(visited, [0x47c, 0x4a8, 0x4c4])

        var back: [UInt64] = []
        while let target = CoverageStep.previousStart(before: address, in: ranges, alignment: 4) {
            XCTAssertLessThan(target, address)
            back.append(target)
            address = target
        }
        XCTAssertEqual(back, [0x4a8, 0x47c])

        // At the unaligned start, Next goes to the rounded start, and
        // from inside the range past it Previous goes back to it.
        XCTAssertEqual(CoverageStep.nextStart(after: 0x4a6, in: ranges, alignment: 4), 0x4a8)
        XCTAssertEqual(CoverageStep.nextStart(after: 0x4a7, in: ranges, alignment: 4), 0x4a8)
        XCTAssertEqual(CoverageStep.nextStart(after: 0x4a8, in: ranges, alignment: 4), 0x4c4)
        XCTAssertEqual(CoverageStep.previousStart(before: 0x4ac, in: ranges, alignment: 4), 0x4a8)
        XCTAssertEqual(CoverageStep.previousStart(before: 0x4a8, in: ranges, alignment: 4), 0x47c)
        // Without alignment the start itself is the target.
        XCTAssertEqual(CoverageStep.nextStart(after: 0x47c, in: ranges), 0x4a6)
    }

    func testTheSectionThatHoldsAnAddress() {
        let sections = [
            ProjectCoverageSection(name: "a", start: 0x100, end: 0x200),
            ProjectCoverageSection(name: "empty", start: 0x300, end: 0x300),
            ProjectCoverageSection(name: "b", start: 0x400, end: 0x500),
        ]

        XCTAssertEqual(CoverageStep.section(holding: 0x100, in: sections), sections[0])
        XCTAssertEqual(CoverageStep.section(holding: 0x1ff, in: sections), sections[0])
        // The end is the first address after the section.
        XCTAssertNil(CoverageStep.section(holding: 0x200, in: sections))
        XCTAssertNil(CoverageStep.section(holding: 0xff, in: sections))
        // A section with no bytes holds nothing.
        XCTAssertNil(CoverageStep.section(holding: 0x300, in: sections))
        XCTAssertEqual(CoverageStep.section(holding: 0x4ff, in: sections), sections[2])
        XCTAssertNil(CoverageStep.section(holding: 0x100, in: []))
    }

    func testTheMessages() {
        XCTAssertEqual(CoverageStep.noNextMessage, "No unexplored range starts after the selected instruction.")
        XCTAssertEqual(CoverageStep.noPreviousMessage, "No unexplored range starts before the selected instruction.")
        XCTAssertEqual(CoverageStep.noSectionMessage, "No section holds the selected instruction.")
    }

    // MARK: - The store

    @MainActor
    func testNextAndPreviousStepThroughTheRangesOfTheSection() async throws {
        let (store, client) = try await openedStore()
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        XCTAssertEqual(store.projectCoverageLoad, .idle)

        let toFirst = await store.stepUnexploredRange(forward: true)
        XCTAssertTrue(toFirst)
        XCTAssertEqual(store.selectedInstruction?.address, Self.firstGap)
        XCTAssertEqual(store.backAddressRoutes, [Self.helper])

        let toSecond = await store.stepUnexploredRange(forward: true)
        XCTAssertTrue(toSecond)
        XCTAssertEqual(store.selectedInstruction?.address, Self.secondGap)
        let toThird = await store.stepUnexploredRange(forward: true)
        XCTAssertTrue(toThird)
        XCTAssertEqual(store.selectedInstruction?.address, Self.thirdGap)

        // The sections and the buckets were asked once for all steps.
        let sectionRequests = await client.sectionRequests
        XCTAssertEqual(sectionRequests, [stepProjectPath])
        let bucketRequests = await client.bucketRequests
        XCTAssertEqual(bucketRequests, [StepBucketsRequest(section: "__TEXT:__text", buckets: 64)])

        // After the last range there is none: the banner says so and
        // the selection stays.
        let past = await store.stepUnexploredRange(forward: true)
        XCTAssertFalse(past)
        XCTAssertEqual(store.selectedInstruction?.address, Self.thirdGap)
        XCTAssertEqual(store.bannerMessage, CoverageStep.noNextMessage)

        // From the start of a range, Previous goes to the range before.
        let backToSecond = await store.stepUnexploredRange(forward: false)
        XCTAssertTrue(backToSecond)
        XCTAssertEqual(store.selectedInstruction?.address, Self.secondGap)
        // A step that went to a range takes the banner of the one before.
        XCTAssertNil(store.bannerMessage)
        let backToFirst = await store.stepUnexploredRange(forward: false)
        XCTAssertTrue(backToFirst)
        XCTAssertEqual(store.selectedInstruction?.address, Self.firstGap)

        let before = await store.stepUnexploredRange(forward: false)
        XCTAssertFalse(before)
        XCTAssertEqual(store.selectedInstruction?.address, Self.firstGap)
        XCTAssertEqual(store.bannerMessage, CoverageStep.noPreviousMessage)

        let sectionsAfter = await client.sectionRequests
        let bucketsAfter = await client.bucketRequests
        XCTAssertEqual(sectionsAfter.count, 1)
        XCTAssertEqual(bucketsAfter.count, 1)
    }

    @MainActor
    func testFromInsideARangePreviousGoesToItsStartAndNextToTheOneAfterIt() async throws {
        let (store, _) = try await openedStore()
        // An address inside the first range, which starts at 0x10000047c.
        let inside = await store.openCoverageGap(ProjectCoverageGap(start: Self.firstGap + 4, end: Self.firstGap + 8))
        XCTAssertTrue(inside)
        XCTAssertEqual(store.selectedInstruction?.address, Self.firstGap + 4)

        let toStart = await store.stepUnexploredRange(forward: false)
        XCTAssertTrue(toStart)
        XCTAssertEqual(store.selectedInstruction?.address, Self.firstGap)

        let again = await store.openCoverageGap(ProjectCoverageGap(start: Self.firstGap + 4, end: Self.firstGap + 8))
        XCTAssertTrue(again)
        let toNext = await store.stepUnexploredRange(forward: true)
        XCTAssertTrue(toNext)
        XCTAssertEqual(store.selectedInstruction?.address, Self.secondGap)
        XCTAssertNil(store.bannerMessage)
    }

    /// The step takes the jump path, so Back returns.
    @MainActor
    func testBackReturnsFromAStep() async throws {
        let (store, _) = try await openedStore()

        let moved = await store.stepUnexploredRange(forward: true)
        XCTAssertTrue(moved)
        XCTAssertEqual(store.selectedInstruction?.address, Self.firstGap)
        XCTAssertEqual(store.backAddressRoutes, [Self.helper])

        await store.navigateBack()
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        XCTAssertEqual(store.forwardAddressRoutes, [Self.firstGap])
    }

    /// The step uses the section of the address: another section has its
    /// own buckets.
    @MainActor
    func testTheSectionOfTheAddressGivesTheRanges() async throws {
        let (store, client) = try await openedStore()
        let inStrings = await store.openCoverageGap(ProjectCoverageGap(start: 0x1000016e0, end: 0x1000016e4))
        XCTAssertTrue(inStrings)

        let moved = await store.stepUnexploredRange(forward: true)
        XCTAssertTrue(moved)
        XCTAssertEqual(store.selectedInstruction?.address, Self.stringGap)
        let requests = await client.bucketRequests
        XCTAssertEqual(requests.map(\.section), ["__TEXT:__cstring"])

        // The one range of that section starts here, so none is before.
        let before = await store.stepUnexploredRange(forward: false)
        XCTAssertFalse(before)
        XCTAssertEqual(store.bannerMessage, CoverageStep.noPreviousMessage)
        XCTAssertEqual(store.selectedInstruction?.address, Self.stringGap)

        // The section is open in the navigator now, and a step in the
        // code section replaces it.
        XCTAssertEqual(store.expandedCoverageSectionID, store.projectCoverageSections[1].id)
        let inCode = await store.openCoverageGap(ProjectCoverageGap(start: Self.helper, end: Self.helper + 4))
        XCTAssertTrue(inCode)
        let toCode = await store.stepUnexploredRange(forward: true)
        XCTAssertTrue(toCode)
        XCTAssertEqual(store.selectedInstruction?.address, Self.firstGap)
        let all = await client.bucketRequests
        XCTAssertEqual(all.map(\.section), ["__TEXT:__cstring", "__TEXT:__text"])
        let sectionRequests = await client.sectionRequests
        XCTAssertEqual(sectionRequests.count, 1)
    }

    @MainActor
    func testNoSectionHoldsTheAddress() async throws {
        let (store, client) = try await openedStore()
        // Between the code and the strings.
        let outside = await store.openCoverageGap(ProjectCoverageGap(start: 0x100001000, end: 0x100001004))
        XCTAssertTrue(outside)
        XCTAssertNil(store.bannerMessage)

        let next = await store.stepUnexploredRange(forward: true)
        let previous = await store.stepUnexploredRange(forward: false)

        XCTAssertFalse(next)
        XCTAssertFalse(previous)
        XCTAssertEqual(store.bannerMessage, CoverageStep.noSectionMessage)
        XCTAssertEqual(store.selectedInstruction?.address, 0x100001000)
        let buckets = await client.bucketRequests
        XCTAssertEqual(buckets, [], "no section was asked for its buckets")
    }

    @MainActor
    func testRefusalsShowTheServerMessageAndTheNextStepWorks() async throws {
        let (store, client) = try await openedStore()

        await client.refuseSections(stepRefusal(500, "store_error", "the project could not be read"))
        let noSections = await store.stepUnexploredRange(forward: true)
        XCTAssertFalse(noSections)
        XCTAssertEqual(store.bannerMessage, "store_error: the project could not be read")
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        let noBuckets = await client.bucketRequests
        XCTAssertEqual(noBuckets, [])

        await client.refuseSections(nil)
        await client.refuseBuckets(
            stepRefusal(404, "section_not_found", "the image has no section named `__TEXT:__text`")
        )
        let noRanges = await store.stepUnexploredRange(forward: true)
        XCTAssertFalse(noRanges)
        XCTAssertEqual(store.bannerMessage, Self.refusedSection)
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)

        // The buckets are asked again by the next step; the sections were
        // asked again by the step before.
        await client.refuseBuckets(nil)
        let worked = await store.stepUnexploredRange(forward: true)
        XCTAssertTrue(worked)
        XCTAssertEqual(store.selectedInstruction?.address, Self.firstGap)
        let sectionRequests = await client.sectionRequests
        XCTAssertEqual(sectionRequests.count, 2)
        let bucketRequests = await client.bucketRequests
        XCTAssertEqual(bucketRequests.count, 2)
    }

    @MainActor
    func testAStepWhileAnotherWaitsIsDropped() async throws {
        let (store, client) = try await openedStore()
        await client.holdNextBuckets()

        let first = Task { await store.stepUnexploredRange(forward: true) }
        let waiting = await stepWaitUntil { await client.isWaiting }
        XCTAssertTrue(waiting)

        // A held key repeats the command faster than the server answers.
        let second = await store.stepUnexploredRange(forward: true)
        let secondPrevious = await store.stepUnexploredRange(forward: false)
        XCTAssertFalse(second)
        XCTAssertFalse(secondPrevious)
        let during = await client.bucketRequests
        XCTAssertEqual(during.count, 1)

        await client.release()
        let moved = await first.value
        XCTAssertTrue(moved)
        XCTAssertEqual(store.selectedInstruction?.address, Self.firstGap)

        // The next step is not dropped.
        let again = await store.stepUnexploredRange(forward: true)
        XCTAssertTrue(again)
        XCTAssertEqual(store.selectedInstruction?.address, Self.secondGap)
    }

    /// The project is opened again while the buckets are on their way:
    /// the coverage state was reset, so the step ends without a jump and
    /// without a word.
    @MainActor
    func testAProjectOpenedWhileAStepWaitsEndsTheStepQuietly() async throws {
        let (store, client) = try await openedStore()
        await client.holdNextBuckets()

        let step = Task { await store.stepUnexploredRange(forward: true) }
        let waiting = await stepWaitUntil { await client.isWaiting }
        XCTAssertTrue(waiting)

        await store.openProject(URL(fileURLWithPath: stepProjectPath))
        XCTAssertNil(store.bannerMessage)
        await client.release()
        let moved = await step.value

        XCTAssertFalse(moved)
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        XCTAssertTrue(store.backAddressRoutes.isEmpty)
        // The late answer was dropped: nothing of it is in the navigator.
        XCTAssertNil(store.expandedCoverageSectionID)
        XCTAssertNil(store.coverageDetail)
        XCTAssertEqual(store.projectCoverageLoad, .idle)

        // The next step starts from the new state and asks again.
        let again = await store.stepUnexploredRange(forward: true)
        XCTAssertTrue(again)
        XCTAssertEqual(store.selectedInstruction?.address, Self.firstGap)
        let sectionRequests = await client.sectionRequests
        XCTAssertEqual(sectionRequests.count, 2)
        let bucketRequests = await client.bucketRequests
        XCTAssertEqual(bucketRequests.count, 2)
    }

    /// The selection moves to another row of the listing while the
    /// buckets are on their way: the step does not jump from an address
    /// that is no longer the selection, and says nothing.
    @MainActor
    func testASelectionMovedWhileAStepWaitsEndsTheStepQuietly() async throws {
        let (store, client) = try await openedStore()
        let rows = store.visibleInstructions
        XCTAssertEqual(rows.map(\.address), [Self.helper, Self.helper + 4, Self.helper + 8])
        await client.holdNextBuckets()

        let step = Task { await store.stepUnexploredRange(forward: true) }
        let waiting = await stepWaitUntil { await client.isWaiting }
        XCTAssertTrue(waiting)

        XCTAssertTrue(store.selectInstruction(rows[1]))
        await client.release()
        let moved = await step.value

        XCTAssertFalse(moved)
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper + 4)
        XCTAssertTrue(store.backAddressRoutes.isEmpty)
        // The answer is for the open project, so the navigator keeps it.
        XCTAssertEqual(store.coverageDetailLoad, .loaded)

        // The next step goes on from the new selection, with the buckets
        // that arrived.
        let again = await store.stepUnexploredRange(forward: true)
        XCTAssertTrue(again)
        XCTAssertEqual(store.selectedInstruction?.address, Self.firstGap)
        let bucketRequests = await client.bucketRequests
        XCTAssertEqual(bucketRequests.count, 1)
    }

    @MainActor
    func testWithoutAProjectNothingIsAskedAndTheCommandsAreDisabled() async {
        let client = StepCoverageClient(projectId: nil)
        let store = WorkbenchStore(client: client, loadedImage: stepCoverageImage())

        let moved = await store.stepUnexploredRange(forward: true)
        let movedBack = await store.stepUnexploredRange(forward: false)

        XCTAssertFalse(moved)
        XCTAssertFalse(movedBack)
        let sections = await client.sectionRequests
        XCTAssertEqual(sections, [])
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(
            store.commandAvailability(for: .nextUnexploredRange),
            .disabled(CoverageStep.needsProjectReason)
        )
        XCTAssertEqual(
            store.commandAvailability(for: .previousUnexploredRange),
            .disabled(CoverageStep.needsProjectReason)
        )
    }

    @MainActor
    func testCommandsAreEnabledWithAProjectAndAListing() async throws {
        let (store, _) = try await openedStore()

        XCTAssertEqual(store.commandAvailability(for: .nextUnexploredRange), .enabled)
        XCTAssertEqual(store.commandAvailability(for: .previousUnexploredRange), .enabled)
    }

    // MARK: - Commands

    func testCommandsAreInTheNavigateMenuWithoutShortcuts() {
        let next = DamselCommandRegistry.descriptor(for: .nextUnexploredRange)
        XCTAssertEqual(DamselCommandID.nextUnexploredRange.rawValue, "navigation.next_unexplored_range")
        XCTAssertEqual(next.title, "Next Unexplored Range")
        XCTAssertEqual(next.menuPath, ["Navigate"])
        XCTAssertNil(next.shortcut)

        let previous = DamselCommandRegistry.descriptor(for: .previousUnexploredRange)
        XCTAssertEqual(DamselCommandID.previousUnexploredRange.rawValue, "navigation.previous_unexplored_range")
        XCTAssertEqual(previous.title, "Previous Unexplored Range")
        XCTAssertEqual(previous.menuPath, ["Navigate"])
        XCTAssertNil(previous.shortcut)
    }

    // MARK: - The palette

    func testPaletteFindsTheCommandsAndTheOthersAreFoundAsBefore() {
        let alwaysEnabled: (DamselCommandID) -> DamselCommandAvailability = { _ in .enabled }
        func found(_ query: String) -> [DamselCommandID] {
            DamselCommandPalette.results(matching: query, availability: alwaysEnabled).map(\.id)
        }

        XCTAssertEqual(found("next unexplored range"), [.nextUnexploredRange])
        XCTAssertEqual(found("previous unexplored range"), [.previousUnexploredRange])
        // The titles tie, so they come in the order of their titles.
        XCTAssertEqual(found("unexplored"), [.nextUnexploredRange, .previousUnexploredRange])
        XCTAssertEqual(found("range"), [.nextUnexploredRange, .previousUnexploredRange])
        XCTAssertTrue(found("next").contains(.nextUnexploredRange))
        XCTAssertTrue(found("previous").contains(.previousUnexploredRange))

        // The lists of the neighbouring commands are as they were.
        XCTAssertEqual(found("next function"), [.nextFunction])
        XCTAssertEqual(found("previous function"), [.previousFunction])
        XCTAssertEqual(found("function"), [.exportFunctionListing, .nextFunction, .previousFunction, .renameFunction])
        XCTAssertEqual(found("next reference"), [.nextReference])
        XCTAssertEqual(found("previous reference"), [.previousReference])
        XCTAssertEqual(found("reference"), [.showReferences, .nextReference, .previousReference])
        XCTAssertEqual(found("rename function"), [.renameFunction])
        XCTAssertEqual(found("rename"), [.renameBookmark, .renameFunction])
        XCTAssertEqual(found("comment"), [.editFunctionComment])
        XCTAssertEqual(found("undo"), [.undoAnnotation])

        let added: Set<DamselCommandID> = [.nextUnexploredRange, .previousUnexploredRange]
        let others = [
            "diag", "app show", "copy", "copy selected", "back", "route", "loop", "disassembly", "split",
            "listing", "pseudo", "label", "symbol", "comment", "undo", "redo", "references", "references to",
            "project", "open", "bookmark", "boo", "mark", "toggle", "selection", "layer", "go to block",
            "hex", "navigator", "list", "strings", "xrefs", "callers", "callees", "call", "find",
            "successor", "predecessor", "follow the selection", "toggle bookmark", "hex bytes", "c array",
            "function", "reference", "rename", "coverage", "bytes", "search",
        ]
        for query in others {
            XCTAssertTrue(Set(found(query)).isDisjoint(with: added), query)
        }
    }

    func testReturnOnTheWordsOfACommandRunsIt() {
        let alwaysEnabled: (DamselCommandID) -> DamselCommandAvailability = { _ in .enabled }

        for (query, command) in [
            ("next unexplored range", DamselCommandID.nextUnexploredRange),
            ("previous unexplored range", .previousUnexploredRange),
        ] {
            let entries = DamselCommandPalette.entries(
                matching: query,
                recentRoutes: [],
                sections: [],
                instructions: [],
                analysis: nil,
                availability: alwaysEnabled
            )
            XCTAssertEqual(entries.map(\.id), ["command:\(command.rawValue)"], query)
            XCTAssertEqual(DamselCommandPalette.defaultEntry(matching: query, in: entries)?.commandID, command, query)
        }
    }

    // MARK: - Fixtures

    /// A store with the sample project open, and the stand-in client of
    /// that project. Its listing starts at the start of the code section.
    @MainActor
    private func openedStore() async throws -> (WorkbenchStore, StepCoverageClient) {
        let client = StepCoverageClient(projectId: stepProjectPath)
        let store = WorkbenchStore(
            serverProcess: StepCoverageServer(),
            client: nil,
            makeServerProcess: { StepCoverageServer() },
            makeClient: { _ in client }
        )
        await store.openProject(URL(fileURLWithPath: stepProjectPath))
        XCTAssertEqual(store.project?.id, stepProjectPath)
        XCTAssertNil(store.bannerMessage)
        return (store, client)
    }
}

// MARK: - Stand-ins

private let stepProjectPath = "/damsel-tests/projects/gaps.damsel"

/// The sections of the sample project: code with two functions, C
/// strings, and a section with no bytes.
private func stepCoverageSections() -> [ProjectCoverageSection] {
    [
        ProjectCoverageSection(
            name: "__TEXT:__text",
            start: 0x100000460,
            end: 0x1000004d0,
            functions: 2,
            functionBytes: 48,
            estimatedBytes: 16,
            xrefTargets: 3,
            strings: 0
        ),
        ProjectCoverageSection(
            name: "__TEXT:__cstring",
            start: 0x1000016dc,
            end: 0x1000016f4,
            functions: 0,
            functionBytes: 0,
            estimatedBytes: 0,
            xrefTargets: 1,
            strings: 2
        ),
        ProjectCoverageSection(name: "__DATA:__bss", start: 0x100004000, end: 0x100004000),
    ]
}

/// The eight buckets of 14 bytes of the code section. Functions cover
/// the first, the second and the fifth, a string the seventh. The ranges
/// start at 0x10000047c, 0x1000004a6 and 0x1000004c2 and end at 0x100000498,
/// 0x1000004b4 and 0x1000004d0. The C strings have one range, from
/// 0x1000016ec.
private func stepCoverageBuckets(of section: ProjectCoverageSection) -> ProjectCoverageSectionResponse {
    if section.name == "__TEXT:__cstring" {
        return ProjectCoverageSectionResponse(
            section: section,
            bucketBytes: 8,
            buckets: [
                ProjectCoverageBucket(start: 0x1000016dc, end: 0x1000016e4, xrefTargets: 1, strings: 1),
                ProjectCoverageBucket(start: 0x1000016e4, end: 0x1000016ec, strings: 1),
                ProjectCoverageBucket(start: 0x1000016ec, end: 0x1000016f4),
            ]
        )
    }
    let first: UInt64 = 0x100000460
    func bucket(_ index: UInt64, functions: Int = 0, functionBytes: UInt64 = 0, strings: Int = 0) -> ProjectCoverageBucket {
        ProjectCoverageBucket(
            start: first + 14 * index,
            end: first + 14 * (index + 1),
            functions: functions,
            functionBytes: functionBytes,
            strings: strings
        )
    }
    return ProjectCoverageSectionResponse(
        section: section,
        bucketBytes: 14,
        buckets: [
            bucket(0, functions: 1, functionBytes: 14),
            bucket(1, functionBytes: 14),
            bucket(2),
            bucket(3),
            bucket(4, functions: 1, functionBytes: 12),
            bucket(5),
            bucket(6, strings: 1),
            bucket(7),
        ]
    )
}

private func stepCoverageImage() -> ImageUploadResponse {
    ImageUploadResponse(
        imageId: "1",
        fileName: "sample",
        architecture: "arm64",
        entryPoint: 0x1000004b8,
        sections: [
            SectionSummary(
                name: "__TEXT:__text",
                shortName: "__text",
                segmentName: "__TEXT",
                address: 0x100000460,
                size: 0x70,
                executable: true
            ),
        ],
        defaultSection: "__TEXT:__text"
    )
}

/// What the server answers when it refuses a request.
private func stepRefusal(_ status: Int, _ code: String, _ message: String) -> DamselClientError {
    .httpStatus(status, DamselAPIErrorResponse(code: code, message: message, details: nil))
}

/// Waits until `condition` holds, for about two seconds at most.
private func stepWaitUntil(_ condition: @MainActor () async -> Bool) async -> Bool {
    for _ in 0..<2000 {
        if await condition() {
            return true
        }
        try? await Task.sleep(nanoseconds: 1_000_000)
    }
    return await condition()
}

/// A server that starts at once.
private final class StepCoverageServer: DamselServerStarting, @unchecked Sendable {
    private let url = URL(string: "http://127.0.0.1:33600/")!

    func start() async throws -> URL {
        url
    }

    func start(project: URL?) async throws -> URL {
        url
    }

    func stop() {}
}

/// What the buckets route was asked for.
private struct StepBucketsRequest: Equatable {
    let section: String
    let buckets: Int
}

/// Answers as the server of one project does: the sections of
/// `stepCoverageSections` and the buckets of `stepCoverageBuckets`. The
/// next buckets request can be made to wait until it is released. A
/// refusal that was set is thrown in place of the answer. Every request
/// is kept. A listing decodes the three rows of the code section, or the
/// one row of an address.
private actor StepCoverageClient: WorkbenchAPIClient {
    private let projectId: String?
    private var holdsNextBuckets = false
    private var waiters: [CheckedContinuation<Void, Never>] = []
    private var sectionsRefusal: DamselClientError?
    private var bucketsRefusal: DamselClientError?
    private(set) var sectionRequests: [String] = []
    private(set) var bucketRequests: [StepBucketsRequest] = []

    init(projectId: String?) {
        self.projectId = projectId
    }

    /// Makes the next buckets request wait until `release` is called.
    func holdNextBuckets() {
        holdsNextBuckets = true
    }

    func release() {
        holdsNextBuckets = false
        let released = waiters
        waiters = []
        for continuation in released {
            continuation.resume()
        }
    }

    var isWaiting: Bool {
        !waiters.isEmpty
    }

    /// Refuses the sections requests with `error`, or answers them again
    /// for nil.
    func refuseSections(_ error: DamselClientError?) {
        sectionsRefusal = error
    }

    /// Refuses the buckets requests with `error`, or answers them again
    /// for nil.
    func refuseBuckets(_ error: DamselClientError?) {
        bucketsRefusal = error
    }

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        stepCoverageImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        let rows: [UInt64]
        if payload.target.kind == .address,
           let address = AddressValue(text: payload.target.value)?.rawValue {
            rows = [address]
        } else {
            rows = [0x100000460, 0x100000464, 0x100000468]
        }
        let instructions = rows
            .map { address in
                "{\"address\": \(address), \"opcode\": 3573751839, \"mnemonic\": \"nop\", "
                    + "\"rendered\": \"nop\", \"references\": []}"
            }
            .joined(separator: ",")
        let json = """
        {
          "target": "\(payload.target.value)",
          "start_address": \(rows[0]),
          "end_address": \(rows[rows.count - 1] + 4),
          "instruction_count": \(rows.count),
          "stop_reason": "limit",
          "instructions": [\(instructions)]
        }
        """
        return try JSONDecoder().decode(DisassemblyResponse.self, from: Data(json.utf8))
    }

    func serverSession() async throws -> SessionResponse {
        guard let projectId else {
            return SessionResponse(project: nil)
        }
        return SessionResponse(
            project: ProjectSession(id: projectId, name: "sample", sources: [], image: stepCoverageImage())
        )
    }

    func projectFunctions(projectId: String, query: ProjectFunctionsQuery) async throws -> [ProjectFunction] {
        []
    }

    func projectCoverage(projectId: String) async throws -> ProjectCoverageResponse {
        sectionRequests.append(projectId)
        guard projectId == self.projectId else {
            throw stepRefusal(404, "project_not_found", "no analysed project with this id")
        }
        if let sectionsRefusal {
            throw sectionsRefusal
        }
        return ProjectCoverageResponse(sections: stepCoverageSections())
    }

    func projectCoverageBuckets(
        projectId: String,
        section: String,
        buckets: Int
    ) async throws -> ProjectCoverageSectionResponse {
        bucketRequests.append(StepBucketsRequest(section: section, buckets: buckets))
        if holdsNextBuckets {
            holdsNextBuckets = false
            await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
                waiters.append(continuation)
            }
        }
        guard projectId == self.projectId else {
            throw stepRefusal(404, "project_not_found", "no analysed project with this id")
        }
        if let bucketsRefusal {
            throw bucketsRefusal
        }
        guard let found = stepCoverageSections().first(where: { $0.name == section }) else {
            throw stepRefusal(404, "section_not_found", "the image has no section named `\(section)`")
        }
        return stepCoverageBuckets(of: found)
    }
}

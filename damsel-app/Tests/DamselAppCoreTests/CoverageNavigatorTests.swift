import Foundation
import XCTest
@testable import DamselAppCore

/// The Coverage navigator of an open project (issue 531): the two
/// answers of the coverage route, the request of the client, the rules of
/// the list, and the store flow against a stand-in server.
final class CoverageNavigatorTests: XCTestCase {
    private static let helper: UInt64 = 0x100000460

    private static let refusedSection =
        "section_not_found: the image has no section named `__TEXT:__text`"

    override func tearDown() {
        CoverageURLProtocol.handler = nil
        super.tearDown()
    }

    // MARK: - Answers of the server

    func testSectionsAnswer() throws {
        let answer = try JSONDecoder().decode(ProjectCoverageResponse.self, from: Data(coverageSectionsJSON.utf8))

        XCTAssertEqual(
            answer,
            ProjectCoverageResponse(
                sections: [
                    ProjectCoverageSection(
                        name: "__TEXT:__text",
                        start: 0x100000460,
                        end: 0x1000004f4,
                        functions: 3,
                        functionBytes: 148,
                        estimatedBytes: 0,
                        xrefTargets: 2,
                        strings: 0
                    ),
                    // A section above 2^53 arrives as exact hex strings.
                    ProjectCoverageSection(
                        name: ".data",
                        start: 0xffff_fff0_0700_4000,
                        end: 0xffff_fff0_0700_4010,
                        functions: 0,
                        functionBytes: 0,
                        estimatedBytes: 0,
                        xrefTargets: 1,
                        strings: 2
                    ),
                ]
            )
        )

        let none = try JSONDecoder().decode(ProjectCoverageResponse.self, from: Data(#"{"sections":[]}"#.utf8))
        XCTAssertEqual(none, ProjectCoverageResponse(sections: []))
    }

    func testBucketsAnswer() throws {
        let answer = try JSONDecoder().decode(
            ProjectCoverageSectionResponse.self,
            from: Data(coverageBucketsJSON.utf8)
        )

        XCTAssertEqual(answer.section.name, "__TEXT:__text")
        XCTAssertEqual(answer.section.start, 0x100000460)
        XCTAssertEqual(answer.bucketBytes, 37)
        XCTAssertEqual(
            answer.buckets,
            [
                ProjectCoverageBucket(
                    start: 0x100000460,
                    end: 0x100000485,
                    functions: 1,
                    functionBytes: 37,
                    estimatedBytes: 0,
                    xrefTargets: 1,
                    strings: 0
                ),
                ProjectCoverageBucket(start: 0x100000485, end: 0x1000004aa),
            ]
        )

        // A section with no bytes has no buckets.
        let empty = try JSONDecoder().decode(
            ProjectCoverageSectionResponse.self,
            from: Data(
                (#"{"section":{"name":"__DATA:__bss","start":"0x100004000","end":"0x100004000","functions":0,"#
                    + #""function_bytes":0,"estimated_bytes":0,"xref_targets":0,"strings":0},"#
                    + #""bucket_bytes":0,"buckets":[]}"#).utf8
            )
        )
        XCTAssertEqual(empty.buckets, [])
        XCTAssertEqual(empty.section.size, 0)
    }

    // MARK: - Request of the client

    func testCoveragePathKeepsTheProjectIdInOneSegment() throws {
        XCTAssertEqual(
            try DamselAPIClient.projectCoveragePath(projectId: coverageProjectPath, section: nil, buckets: nil),
            "api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel/coverage"
        )
        // The name of a section has a colon, which is escaped.
        XCTAssertEqual(
            try DamselAPIClient.projectCoveragePath(
                projectId: coverageProjectPath,
                section: "__TEXT:__text",
                buckets: 64
            ),
            "api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel/coverage?section=__TEXT%3A__text&buckets=64"
        )
        XCTAssertEqual(
            try DamselAPIClient.projectCoveragePath(projectId: "/work/a b.damsel", section: ".text", buckets: nil),
            "api/projects/%2Fwork%2Fa%20b.damsel/coverage?section=.text"
        )
        XCTAssertThrowsError(
            try DamselAPIClient.projectCoveragePath(projectId: "", section: nil, buckets: nil)
        ) { error in
            XCTAssertEqual(error as? DamselClientError, .invalidURL("project id"))
        }
    }

    func testClientAsksTheCoverageRoute() async throws {
        var captured: [CapturedCoverageRequest] = []
        CoverageURLProtocol.handler = { request in
            let url = try XCTUnwrap(request.url)
            captured.append(
                CapturedCoverageRequest(
                    method: request.httpMethod ?? "missing method",
                    url: url.absoluteString,
                    token: request.value(forHTTPHeaderField: "X-Damsel-Token")
                )
            )
            let response = HTTPURLResponse(
                url: url,
                statusCode: 200,
                httpVersion: nil,
                headerFields: ["Content-Type": "application/json"]
            )
            let body = url.query == nil ? coverageSectionsJSON : coverageBucketsJSON
            return (try XCTUnwrap(response), Data(body.utf8))
        }
        let printedLine = "UI available at http://127.0.0.1:31337/#token=0a1b2c3d\n"
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(DamselServerProcess.parseReadyURL(from: printedLine)),
            session: Self.stubbedSession()
        )

        let sections = try await client.projectCoverage(projectId: coverageProjectPath)
        let detail = try await client.projectCoverageBuckets(
            projectId: coverageProjectPath,
            section: "__TEXT:__text",
            buckets: 64
        )

        XCTAssertEqual(sections.sections.map(\.name), ["__TEXT:__text", ".data"])
        XCTAssertEqual(detail.buckets.count, 2)
        XCTAssertEqual(captured.map(\.method), ["GET", "GET"])
        XCTAssertEqual(
            captured.map(\.url),
            [
                "http://127.0.0.1:31337/api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel/coverage",
                "http://127.0.0.1:31337/api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel"
                    + "/coverage?section=__TEXT%3A__text&buckets=64",
            ]
        )
        XCTAssertEqual(captured.map(\.token), ["0a1b2c3d", "0a1b2c3d"])
    }

    func testClientReportsARefusedSection() async throws {
        CoverageURLProtocol.handler = { request in
            let response = HTTPURLResponse(
                url: try XCTUnwrap(request.url),
                statusCode: 404,
                httpVersion: nil,
                headerFields: ["Content-Type": "application/json"]
            )
            return (
                try XCTUnwrap(response),
                Data(
                    #"{"code":"section_not_found","message":"the image has no section named `__TEXT:__text`","details":null}"#
                        .utf8
                )
            )
        }
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(URL(string: "http://127.0.0.1:31337/")),
            session: Self.stubbedSession()
        )

        do {
            _ = try await client.projectCoverageBuckets(
                projectId: coverageProjectPath,
                section: "__TEXT:__text",
                buckets: 64
            )
            XCTFail("A refused request must throw.")
        } catch {
            XCTAssertEqual(error.localizedDescription, Self.refusedSection)
        }
    }

    /// A client that has no coverage route refuses, so the fakes of the
    /// other tests need no change.
    func testClientWithoutTheRouteRefuses() async {
        let client = MinimalCoverageClient()
        do {
            _ = try await client.projectCoverage(projectId: coverageProjectPath)
            XCTFail("A client without the route must throw.")
        } catch {
            XCTAssertEqual(error as? DamselClientError, .invalidResponse)
        }
        do {
            _ = try await client.projectCoverageBuckets(projectId: coverageProjectPath, section: "a", buckets: 1)
            XCTFail("A client without the route must throw.")
        } catch {
            XCTAssertEqual(error as? DamselClientError, .invalidResponse)
        }
    }

    // MARK: - Rules of the list

    func testNavigatorHasACoverageChoice() {
        XCTAssertEqual(ProjectNavigator.allCases.map(\.title), ["Functions", "Strings", "Search", "Coverage", "Bytes", "Imports", "Sections"])
        XCTAssertEqual(ProjectNavigator.coverage.rawValue, "coverage")
        XCTAssertEqual(ProjectNavigator.coverage.title, "Coverage")
        XCTAssertEqual(ProjectCoverageList.bucketCount, 64)
    }

    func testShareOfASection() {
        let text = sampleCoverageSections()[0]
        XCTAssertEqual(text.size, 0x70)
        XCTAssertEqual(ProjectCoverageList.fraction(of: text), 48.0 / 112.0, accuracy: 0.0001)
        // Some of the covered bytes are an estimate: the share says so.
        XCTAssertEqual(ProjectCoverageList.percentText(for: text), "~42%")

        func section(size: UInt64, covered: UInt64, estimated: UInt64 = 0) -> ProjectCoverageSection {
            ProjectCoverageSection(
                name: "s",
                start: 0x100,
                end: 0x100 + size,
                functionBytes: covered,
                estimatedBytes: estimated
            )
        }
        XCTAssertEqual(ProjectCoverageList.percentText(for: section(size: 100, covered: 100)), "100%")
        XCTAssertEqual(ProjectCoverageList.percentText(for: section(size: 100, covered: 0)), "0%")
        // The share is cut down, so a section is not shown as whole
        // before it is.
        XCTAssertEqual(ProjectCoverageList.percentText(for: section(size: 3, covered: 2)), "66%")
        XCTAssertEqual(ProjectCoverageList.percentText(for: section(size: 1000, covered: 999)), "99%")
        // More covered bytes than the section holds cannot show above all.
        XCTAssertEqual(ProjectCoverageList.fraction(of: section(size: 10, covered: 12)), 1.0)
        XCTAssertEqual(ProjectCoverageList.percentText(for: section(size: 10, covered: 12)), "100%")
        // A section with no bytes has no share.
        let empty = sampleCoverageSections()[2]
        XCTAssertEqual(empty.size, 0)
        XCTAssertEqual(ProjectCoverageList.fraction(of: empty), 0)
        XCTAssertEqual(ProjectCoverageList.percentText(for: empty), "empty")
        // An end before the start is no size.
        XCTAssertEqual(
            ProjectCoverageSection(name: "odd", start: 0x20, end: 0x10).size,
            0
        )
    }

    func testRowTexts() {
        let sections = sampleCoverageSections()
        XCTAssertEqual(
            ProjectCoverageList.detailText(for: sections[0]),
            "0x100000460..0x1000004d0 · 2 functions · 0 strings"
        )
        XCTAssertEqual(
            ProjectCoverageList.detailText(for: sections[1]),
            "0x1000016dc..0x1000016f4 · 0 functions · 2 strings"
        )
        XCTAssertEqual(
            ProjectCoverageList.detailText(
                for: ProjectCoverageSection(name: "s", start: 0x10, end: 0x20, functions: 1, strings: 1)
            ),
            "0x10..0x20 · 1 function · 1 string"
        )
        XCTAssertEqual(ProjectCoverageList.gapText(ProjectCoverageGap(start: 0x1000004a6, end: 0x1000004b4)), "0x1000004a6..0x1000004b4 · 14 bytes")
        XCTAssertEqual(ProjectCoverageList.gapText(ProjectCoverageGap(start: 0x10, end: 0x11)), "0x10..0x11 · 1 byte")
        XCTAssertEqual(ProjectCoverageGap(start: 0x10, end: 0x30).bytes, 0x20)
        XCTAssertEqual(ProjectCoverageGap(start: 0x10, end: 0x30).id, 0x10)

        XCTAssertEqual(ProjectCoverageList.countText(sections: 0), "")
        XCTAssertEqual(ProjectCoverageList.countText(sections: 1), "1 section")
        XCTAssertEqual(ProjectCoverageList.countText(sections: 3), "3 sections")
    }

    func testGapsAreRunsOfBucketsWithNoFunctionAndNoString() {
        let detail = ProjectCoverageList.detail(from: sampleCoverageBuckets(of: sampleCoverageSections()[0]))

        XCTAssertEqual(detail.sectionID, sampleCoverageSections()[0].id)
        // A function covers a bucket, and so does a string. A target of
        // a reference alone does not: nothing was recovered there.
        XCTAssertEqual(detail.strip, [true, true, false, false, true, false, true, false])
        XCTAssertEqual(
            detail.gaps,
            [
                ProjectCoverageGap(start: 0x10000047c, end: 0x100000498),
                ProjectCoverageGap(start: 0x1000004a6, end: 0x1000004b4),
                ProjectCoverageGap(start: 0x1000004c2, end: 0x1000004d0),
            ]
        )
        XCTAssertEqual(detail.gaps.map(\.bytes), [28, 14, 14])

        // Buckets that do not touch do not make one range.
        let section = ProjectCoverageSection(name: "s", start: 0x10, end: 0x50)
        let split = ProjectCoverageList.detail(
            from: ProjectCoverageSectionResponse(
                section: section,
                bucketBytes: 0x10,
                buckets: [
                    ProjectCoverageBucket(start: 0x10, end: 0x20),
                    ProjectCoverageBucket(start: 0x30, end: 0x40),
                ]
            )
        )
        XCTAssertEqual(
            split.gaps,
            [ProjectCoverageGap(start: 0x10, end: 0x20), ProjectCoverageGap(start: 0x30, end: 0x40)]
        )

        // A section that is all covered has no range, and one with no
        // buckets has neither.
        let covered = ProjectCoverageList.detail(
            from: ProjectCoverageSectionResponse(
                section: section,
                bucketBytes: 0x10,
                buckets: [ProjectCoverageBucket(start: 0x10, end: 0x20, functions: 1, functionBytes: 0x10)]
            )
        )
        XCTAssertEqual(covered.strip, [true])
        XCTAssertEqual(covered.gaps, [])
        // A function that starts in a bucket makes it explored, whatever
        // its bytes say.
        let started = ProjectCoverageList.detail(
            from: ProjectCoverageSectionResponse(
                section: section,
                bucketBytes: 0x10,
                buckets: [ProjectCoverageBucket(start: 0x10, end: 0x20, functions: 1)]
            )
        )
        XCTAssertEqual(started.strip, [true])
        XCTAssertEqual(started.gaps, [])
        let none = ProjectCoverageList.detail(
            from: ProjectCoverageSectionResponse(section: section, bucketBytes: 0, buckets: [])
        )
        XCTAssertEqual(none.strip, [])
        XCTAssertEqual(none.gaps, [])
    }

    func testStatusTexts() {
        XCTAssertEqual(ProjectCoverageList.statusText(for: .idle, rowsShown: 0), "Loading coverage...")
        XCTAssertEqual(ProjectCoverageList.statusText(for: .loading, rowsShown: 0), "Loading coverage...")
        XCTAssertEqual(ProjectCoverageList.statusText(for: .loaded, rowsShown: 0), "The image has no sections.")
        XCTAssertNil(ProjectCoverageList.statusText(for: .loaded, rowsShown: 3))
        XCTAssertEqual(ProjectCoverageList.statusText(for: .failed("refused"), rowsShown: 0), "refused")

        XCTAssertEqual(ProjectCoverageList.detailStatusText(for: .loading, gaps: 0), "Loading ranges...")
        XCTAssertEqual(
            ProjectCoverageList.detailStatusText(for: .loaded, gaps: 0),
            "No unexplored range at this resolution."
        )
        XCTAssertNil(ProjectCoverageList.detailStatusText(for: .loaded, gaps: 2))
        XCTAssertEqual(ProjectCoverageList.detailStatusText(for: .failed("refused"), gaps: 0), "refused")
    }

    // MARK: - Store flow

    @MainActor
    func testSectionsAreAskedOnceWhenShown() async throws {
        let servers = CoverageServers()
        let (store, client) = try await openedStore(servers)
        XCTAssertEqual(store.projectCoverageLoad, .idle)
        let before = await client.sectionRequests
        XCTAssertEqual(before, [], "nothing is asked before the navigator shows")

        store.projectNavigator = .coverage
        await store.loadProjectCoverageIfNeeded()

        XCTAssertEqual(store.projectCoverageLoad, .loaded)
        XCTAssertEqual(store.projectCoverageSections, sampleCoverageSections())
        XCTAssertNil(store.expandedCoverageSectionID)
        XCTAssertNil(store.coverageDetail)

        // Asked once: loaded, the list is not asked again.
        await store.loadProjectCoverageIfNeeded()
        let after = await client.sectionRequests
        XCTAssertEqual(after, [coverageProjectPath])

        // Refresh asks again.
        await store.loadProjectCoverage()
        let refreshed = await client.sectionRequests
        XCTAssertEqual(refreshed.count, 2)
        XCTAssertEqual(store.projectCoverageLoad, .loaded)
    }

    @MainActor
    func testWithoutAProjectNothingIsAsked() async {
        let client = MinimalCoverageClient()
        let store = WorkbenchStore(client: client, loadedImage: sampleCoverageImage())

        await store.loadProjectCoverageIfNeeded()
        await store.loadProjectCoverage()

        XCTAssertEqual(store.projectCoverageLoad, .idle)
        XCTAssertEqual(store.projectCoverageSections, [])
    }

    @MainActor
    func testExpandingASectionListsItsRanges() async throws {
        let servers = CoverageServers()
        let (store, client) = try await openedStore(servers)
        await store.loadProjectCoverageIfNeeded()
        let sections = store.projectCoverageSections

        await store.toggleCoverageSection(sections[0])

        XCTAssertEqual(store.expandedCoverageSectionID, sections[0].id)
        XCTAssertEqual(store.coverageDetailLoad, .loaded)
        XCTAssertEqual(store.coverageDetail?.sectionID, sections[0].id)
        XCTAssertEqual(store.coverageDetail?.gaps.count, 3)
        XCTAssertEqual(store.coverageDetail?.gaps.first, ProjectCoverageGap(start: 0x10000047c, end: 0x100000498))
        var requests = await client.bucketRequests
        XCTAssertEqual(requests, [CoverageBucketsRequest(section: "__TEXT:__text", buckets: 64)])

        // Another section takes the place of the first.
        await store.toggleCoverageSection(sections[1])
        XCTAssertEqual(store.expandedCoverageSectionID, sections[1].id)
        XCTAssertEqual(store.coverageDetail?.gaps, [ProjectCoverageGap(start: 0x1000016ec, end: 0x1000016f4)])
        XCTAssertEqual(store.coverageDetail?.strip, [true, true, false])

        // The same section again closes it and asks nothing.
        await store.toggleCoverageSection(sections[1])
        XCTAssertNil(store.expandedCoverageSectionID)
        XCTAssertNil(store.coverageDetail)
        XCTAssertEqual(store.coverageDetailLoad, .idle)

        // A section with no bytes has no ranges and asks nothing.
        await store.toggleCoverageSection(sections[2])
        XCTAssertNil(store.expandedCoverageSectionID)
        XCTAssertNil(store.coverageDetail)

        requests = await client.bucketRequests
        XCTAssertEqual(requests.map(\.section), ["__TEXT:__text", "__TEXT:__cstring"])
    }

    /// A click on a range goes to its first address on the jump path, and
    /// Back returns. On arm64 the address is rounded up to a multiple of 4
    /// inside the range (0x1000004a6 goes to 0x1000004a8).
    @MainActor
    func testJumpToTheStartOfARangeAndBackReturns() async throws {
        let servers = CoverageServers()
        let (store, _) = try await openedStore(servers)
        await store.loadProjectCoverageIfNeeded()
        await store.toggleCoverageSection(store.projectCoverageSections[0])
        let gap = try XCTUnwrap(store.coverageDetail?.gaps[1])
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        XCTAssertEqual(store.backAddressRoutes, [])

        let opened = await store.openCoverageGap(gap)

        XCTAssertTrue(opened)
        XCTAssertEqual(gap.start, 0x1000004a6)
        XCTAssertEqual(store.selectedInstruction?.address, 0x1000004a8)
        XCTAssertEqual(store.backAddressRoutes, [Self.helper])

        await store.navigateBack()
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        XCTAssertEqual(store.forwardAddressRoutes, [0x1000004a8])
        XCTAssertEqual(store.coverageDetail?.gaps.count, 3, "Back keeps the ranges")
        XCTAssertEqual(store.projectCoverageSections.count, 3, "Back keeps the sections")
    }

    // MARK: - Stale answers and refusals

    @MainActor
    func testClosingASectionWhileItLoadsDropsTheAnswer() async throws {
        let servers = CoverageServers()
        let (store, client) = try await openedStore(servers)
        await store.loadProjectCoverageIfNeeded()
        let section = store.projectCoverageSections[0]

        await client.holdNext(.buckets)
        let opening = Task { await store.toggleCoverageSection(section) }
        let waiting = await coverageWaitUntil { await client.isWaiting }
        XCTAssertTrue(waiting)
        XCTAssertEqual(store.coverageDetailLoad, .loading)
        XCTAssertEqual(store.expandedCoverageSectionID, section.id)

        // The same section again closes it.
        await store.toggleCoverageSection(section)
        XCTAssertNil(store.expandedCoverageSectionID)

        await client.release()
        await opening.value

        XCTAssertNil(store.coverageDetail, "the answer of the closed section is dropped")
        XCTAssertNil(store.expandedCoverageSectionID)
        XCTAssertEqual(store.coverageDetailLoad, .idle)
    }

    @MainActor
    func testAnswerForAnotherProjectIsDropped() async throws {
        let servers = CoverageServers()
        let (store, client) = try await openedStore(servers)

        await client.holdNext(.sections)
        let shown = Task { await store.loadProjectCoverageIfNeeded() }
        let waiting = await coverageWaitUntil { await client.isWaiting }
        XCTAssertTrue(waiting)
        XCTAssertEqual(store.projectCoverageLoad, .loading)

        await store.openProject(URL(fileURLWithPath: otherCoverageProjectPath))
        XCTAssertEqual(store.project?.id, otherCoverageProjectPath)
        await client.release()
        await shown.value

        XCTAssertEqual(store.projectCoverageSections, [], "the answer for the first project is dropped")
        XCTAssertEqual(store.projectCoverageLoad, .idle, "the other project was not asked yet")

        // The other project lists its own sections.
        await store.loadProjectCoverageIfNeeded()
        let other = try XCTUnwrap(servers.client(ofProject: otherCoverageProjectPath))
        let otherRequests = await other.sectionRequests
        XCTAssertEqual(otherRequests, [otherCoverageProjectPath])
        XCTAssertEqual(store.projectCoverageSections.count, 3)
        XCTAssertEqual(store.projectCoverageLoad, .loaded)
    }

    @MainActor
    func testRefusalShowsTheServerMessageAndTryAgainAsksAgain() async throws {
        let servers = CoverageServers()
        let (store, client) = try await openedStore(servers)

        await client.refuseSections(coverageRefusal(500, "store_error", "the project could not be read"))
        await store.loadProjectCoverageIfNeeded()

        XCTAssertEqual(store.projectCoverageLoad, .failed("store_error: the project could not be read"))
        XCTAssertEqual(store.projectCoverageSections, [])
        XCTAssertEqual(
            ProjectCoverageList.statusText(for: store.projectCoverageLoad, rowsShown: 0),
            "store_error: the project could not be read"
        )
        XCTAssertNil(store.bannerMessage, "the navigator says it")

        await client.refuseSections(nil)
        await store.loadProjectCoverage()
        XCTAssertEqual(store.projectCoverageLoad, .loaded)
        XCTAssertEqual(store.projectCoverageSections.count, 3)

        // A refused section says so under its row, and keeps the list.
        await client.refuseBuckets(coverageRefusal(404, "section_not_found", "the image has no section named `__TEXT:__text`"))
        await store.toggleCoverageSection(store.projectCoverageSections[0])
        XCTAssertEqual(store.coverageDetailLoad, .failed(Self.refusedSection))
        XCTAssertNil(store.coverageDetail)
        XCTAssertEqual(store.expandedCoverageSectionID, store.projectCoverageSections[0].id)
        XCTAssertEqual(store.projectCoverageSections.count, 3)

        // Closing and opening it again asks again.
        await client.refuseBuckets(nil)
        await store.toggleCoverageSection(store.projectCoverageSections[0])
        XCTAssertNil(store.expandedCoverageSectionID)
        await store.toggleCoverageSection(store.projectCoverageSections[0])
        XCTAssertEqual(store.coverageDetailLoad, .loaded)
        XCTAssertEqual(store.coverageDetail?.gaps.count, 3)
    }

    /// The server answers the first section of a name. An answer for
    /// another range is no answer for the row that was opened.
    @MainActor
    func testAnswerForAnotherSectionOfTheSameNameIsAFailure() async throws {
        let servers = CoverageServers()
        let (store, client) = try await openedStore(servers)
        store.projectNavigator = .coverage
        await store.loadProjectCoverageIfNeeded()
        let row = store.projectCoverageSections[0]
        await client.answerBuckets(
            of: ProjectCoverageSection(name: row.name, start: row.start + 0x1000, end: row.end + 0x1000)
        )

        await store.toggleCoverageSection(row)

        XCTAssertEqual(store.coverageDetailLoad, .failed(ProjectCoverageList.sameNameMessage))
        XCTAssertEqual(
            ProjectCoverageList.sameNameMessage,
            "Another section has the same name; its ranges cannot be shown."
        )
        XCTAssertNil(store.coverageDetail)
        XCTAssertEqual(store.expandedCoverageSectionID, row.id)
    }

    /// The same project opened again empties the list. The navigator
    /// asks again when the list is back to not asked, also when the
    /// project id did not change.
    @MainActor
    func testSameProjectOpenedAgainListsItsCoverageAgain() async throws {
        let servers = CoverageServers()
        let (store, _) = try await openedStore(servers)
        store.projectNavigator = .coverage
        await store.loadProjectCoverageIfNeeded()
        await store.toggleCoverageSection(store.projectCoverageSections[0])
        XCTAssertNotNil(store.coverageDetail)

        await store.openProject(URL(fileURLWithPath: coverageProjectPath))

        XCTAssertEqual(store.project?.id, coverageProjectPath)
        XCTAssertEqual(store.projectCoverageLoad, .idle)
        XCTAssertEqual(store.projectCoverageSections, [])
        XCTAssertNil(store.expandedCoverageSectionID)
        XCTAssertNil(store.coverageDetail)
        XCTAssertEqual(store.coverageDetailLoad, .idle)
        XCTAssertEqual(store.projectNavigator, .coverage, "the navigator stays")

        await store.loadProjectCoverageIfNeeded()
        let reopened = try XCTUnwrap(servers.client(ofProject: coverageProjectPath))
        let requests = await reopened.sectionRequests
        XCTAssertEqual(requests, [coverageProjectPath])
        XCTAssertEqual(store.projectCoverageLoad, .loaded)
    }

    // MARK: - Fixtures

    /// A store with the project at `path` open, and the stand-in client
    /// of that project. Its first server is not started, as at the launch
    /// of the app.
    @MainActor
    private func openedStore(
        _ servers: CoverageServers,
        project path: String = coverageProjectPath
    ) async throws -> (WorkbenchStore, CoverageClient) {
        let store = WorkbenchStore(
            serverProcess: servers.makeServer(),
            client: nil,
            makeServerProcess: { servers.makeServer() },
            makeClient: { servers.makeClient(for: $0) }
        )
        await store.openProject(URL(fileURLWithPath: path))
        XCTAssertEqual(store.project?.id, path)
        XCTAssertNil(store.bannerMessage)
        return (store, try XCTUnwrap(servers.client(ofProject: path)))
    }

    private static func stubbedSession() -> URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [CoverageURLProtocol.self]
        return URLSession(configuration: configuration)
    }
}

// MARK: - Sample answers

/// The ids of the sample projects: the full paths of their folders.
private let coverageProjectPath = "/damsel-tests/projects/sample.damsel"
private let otherCoverageProjectPath = "/damsel-tests/projects/other.damsel"

/// The answer of `GET /api/projects/{id}/coverage` without a section: a
/// code section, then a data section above 2^53.
private let coverageSectionsJSON = #"""
{
  "sections": [
    {"name": "__TEXT:__text", "start": "0x100000460", "end": "0x1000004f4",
     "functions": 3, "function_bytes": 148, "estimated_bytes": 0, "xref_targets": 2, "strings": 0},
    {"name": ".data", "start": "0xfffffff007004000", "end": "0xfffffff007004010",
     "functions": 0, "function_bytes": 0, "estimated_bytes": 0, "xref_targets": 1, "strings": 2}
  ]
}
"""#

/// The answer with `section`: two buckets of 37 bytes, the second with
/// nothing recovered.
private let coverageBucketsJSON = #"""
{
  "section": {"name": "__TEXT:__text", "start": "0x100000460", "end": "0x1000004aa",
              "functions": 1, "function_bytes": 37, "estimated_bytes": 0, "xref_targets": 1, "strings": 0},
  "bucket_bytes": 37,
  "buckets": [
    {"start": "0x100000460", "end": "0x100000485", "functions": 1, "function_bytes": 37,
     "estimated_bytes": 0, "xref_targets": 1, "strings": 0},
    {"start": "0x100000485", "end": "0x1000004aa", "functions": 0, "function_bytes": 0,
     "estimated_bytes": 0, "xref_targets": 0, "strings": 0}
  ]
}
"""#

/// The sections of the sample project: code with two functions, 16 of
/// the 48 covered bytes an estimate; C strings; and a section with no
/// bytes.
private func sampleCoverageSections() -> [ProjectCoverageSection] {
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
/// the first, the second and the fifth, a string the seventh, and a
/// target of a reference alone the sixth.
private func sampleCoverageBuckets(of section: ProjectCoverageSection) -> ProjectCoverageSectionResponse {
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
    func bucket(
        _ index: UInt64,
        functions: Int = 0,
        functionBytes: UInt64 = 0,
        xrefTargets: Int = 0,
        strings: Int = 0
    ) -> ProjectCoverageBucket {
        ProjectCoverageBucket(
            start: first + 14 * index,
            end: first + 14 * (index + 1),
            functions: functions,
            functionBytes: functionBytes,
            xrefTargets: xrefTargets,
            strings: strings
        )
    }
    return ProjectCoverageSectionResponse(
        section: section,
        bucketBytes: 14,
        buckets: [
            bucket(0, functions: 1, functionBytes: 14, xrefTargets: 1),
            bucket(1, functionBytes: 14),
            bucket(2),
            bucket(3),
            bucket(4, functions: 1, functionBytes: 12),
            bucket(5, xrefTargets: 1),
            bucket(6, strings: 1),
            bucket(7),
        ]
    )
}

private func sampleCoverageImage() -> ImageUploadResponse {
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
private func coverageRefusal(_ status: Int, _ code: String, _ message: String) -> DamselClientError {
    .httpStatus(status, DamselAPIErrorResponse(code: code, message: message, details: nil))
}

// MARK: - Stand-ins

/// Waits until `condition` holds, for about two seconds at most.
private func coverageWaitUntil(_ condition: @MainActor () async -> Bool) async -> Bool {
    for _ in 0..<2000 {
        if await condition() {
            return true
        }
        try? await Task.sleep(nanoseconds: 1_000_000)
    }
    return await condition()
}

/// Makes the servers and the clients of a store and keeps them. The
/// client of a server answers for the project that server was started
/// with.
private final class CoverageServers {
    private(set) var servers: [CoverageServer] = []
    private var clients: [String: CoverageClient] = [:]

    func makeServer() -> CoverageServer {
        let url = URL(string: "http://127.0.0.1:\(38_000 + servers.count)/")!
        let server = CoverageServer(url: url)
        servers.append(server)
        return server
    }

    func makeClient(for url: URL) -> CoverageClient {
        var bound: String?
        if let server = servers.first(where: { $0.url == url }), let last = server.startedProjects.last {
            bound = last
        }
        let client = CoverageClient(projectId: bound)
        clients[bound ?? ""] = client
        return client
    }

    /// The client of the server that was started with the folder `path`.
    func client(ofProject path: String) -> CoverageClient? {
        clients[path]
    }
}

/// A server that starts at once and keeps the project of each start.
private final class CoverageServer: DamselServerStarting, @unchecked Sendable {
    let url: URL
    private let lock = NSLock()
    private var projects: [String?] = []

    init(url: URL) {
        self.url = url
    }

    /// The project folder of each start, nil for a start without one.
    var startedProjects: [String?] {
        lock.withLock { projects }
    }

    func start() async throws -> URL {
        try await start(project: nil)
    }

    func start(project: URL?) async throws -> URL {
        let path = project?.path
        lock.withLock { projects.append(path) }
        return url
    }

    func stop() {}
}

/// The two shapes of the coverage route.
private enum CoverageRoute {
    case sections
    case buckets
}

/// What the buckets route was asked for.
private struct CoverageBucketsRequest: Equatable {
    let section: String
    let buckets: Int
}

/// Answers as the server of one project does: the sections of
/// `sampleCoverageSections`, and the buckets of `sampleCoverageBuckets`
/// for the section of the request. The next request of a route can be
/// made to wait until it is released. A refusal that was set is thrown in
/// place of the answer. Every request is kept.
private actor CoverageClient: WorkbenchAPIClient {
    private let projectId: String?
    private var heldRoute: CoverageRoute?
    private var waiters: [CheckedContinuation<Void, Never>] = []
    private var sectionsRefusal: DamselClientError?
    private var bucketsRefusal: DamselClientError?
    private var bucketsSectionOverride: ProjectCoverageSection?
    private(set) var sectionRequests: [String] = []
    private(set) var bucketRequests: [CoverageBucketsRequest] = []

    init(projectId: String?) {
        self.projectId = projectId
    }

    /// Makes the next request of `route` wait until `release` is called.
    func holdNext(_ route: CoverageRoute) {
        heldRoute = route
    }

    func release() {
        heldRoute = nil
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
    /// Makes the buckets answer name this section in place of the one asked.
    func answerBuckets(of section: ProjectCoverageSection?) {
        bucketsSectionOverride = section
    }

    func refuseBuckets(_ error: DamselClientError?) {
        bucketsRefusal = error
    }

    private func waitIfHeld(_ route: CoverageRoute) async {
        guard heldRoute == route else {
            return
        }
        heldRoute = nil
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            waiters.append(continuation)
        }
    }

    // MARK: Image routes

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        sampleCoverageImage()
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

    // MARK: Project routes

    func serverSession() async throws -> SessionResponse {
        guard let projectId else {
            return SessionResponse(project: nil)
        }
        return SessionResponse(
            project: ProjectSession(id: projectId, name: "sample", sources: [], image: sampleCoverageImage())
        )
    }

    func projectFunctions(projectId: String, query: ProjectFunctionsQuery) async throws -> [ProjectFunction] {
        []
    }

    func projectCoverage(projectId: String) async throws -> ProjectCoverageResponse {
        sectionRequests.append(projectId)
        await waitIfHeld(.sections)
        guard projectId == self.projectId else {
            throw coverageRefusal(404, "project_not_found", "no analysed project with this id")
        }
        if let sectionsRefusal {
            throw sectionsRefusal
        }
        return ProjectCoverageResponse(sections: sampleCoverageSections())
    }

    func projectCoverageBuckets(
        projectId: String,
        section: String,
        buckets: Int
    ) async throws -> ProjectCoverageSectionResponse {
        bucketRequests.append(CoverageBucketsRequest(section: section, buckets: buckets))
        await waitIfHeld(.buckets)
        guard projectId == self.projectId else {
            throw coverageRefusal(404, "project_not_found", "no analysed project with this id")
        }
        if let bucketsRefusal {
            throw bucketsRefusal
        }
        guard let found = sampleCoverageSections().first(where: { $0.name == section }) else {
            throw coverageRefusal(404, "section_not_found", "the image has no section named `\(section)`")
        }
        if let bucketsSectionOverride {
            return sampleCoverageBuckets(of: bucketsSectionOverride)
        }
        return sampleCoverageBuckets(of: found)
    }
}

/// A client with the routes every client has and nothing more.
private final class MinimalCoverageClient: WorkbenchAPIClient {
    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        sampleCoverageImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        throw DamselClientError.invalidResponse
    }
}

/// One request as the stand-in URL protocol saw it.
private struct CapturedCoverageRequest {
    let method: String
    let url: String
    let token: String?
}

private final class CoverageURLProtocol: URLProtocol {
    static var handler: ((URLRequest) throws -> (HTTPURLResponse, Data))?

    override class func canInit(with request: URLRequest) -> Bool {
        true
    }

    override class func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        guard let handler = Self.handler else {
            client?.urlProtocol(self, didFailWithError: URLError(.badServerResponse))
            return
        }

        do {
            let (response, data) = try handler(request)
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: data)
            client?.urlProtocolDidFinishLoading(self)
        } catch {
            client?.urlProtocol(self, didFailWithError: error)
        }
    }

    override func stopLoading() {}
}

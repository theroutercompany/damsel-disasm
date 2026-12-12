import Foundation
import XCTest
@testable import DamselAppCore

/// Export Function Listing (issue 544): the text and Markdown forms, the
/// escapes, the fence, the bound, the name of the file, the extent of a
/// function, the store flow against a stand-in server, and the command in
/// the palette.
final class ListingExportTests: XCTestCase {
    private static let helper: UInt64 = 0x100000460
    private static let unnamed: UInt64 = 0x1000004a0

    // MARK: - Escapes

    func testEscapesLineEndsTabsAndOtherControlCharacters() {
        XCTAssertEqual(ListingExport.escaped("a\nb\tc\r\nd\re"), "a\\nb\\tc\\r\\nd\\re")
        XCTAssertEqual(ListingExport.escaped("x\u{1}y\u{7f}z"), "x\u{FFFD}y\u{FFFD}z")
        XCTAssertEqual(ListingExport.escaped("c1\u{85}"), "c1\u{FFFD}")
        XCTAssertEqual(ListingExport.escaped("zero\u{200B}width"), "zero\u{FFFD}width")
        XCTAssertEqual(ListingExport.escaped("line\u{2028}sep"), "line\u{FFFD}sep")
        XCTAssertEqual(ListingExport.escaped("-[NSObject init] _$s4main caf\u{e9}"), "-[NSObject init] _$s4main caf\u{e9}")
        XCTAssertEqual(ListingExport.escaped(""), "")
    }

    // MARK: - The text

    func testTextHasAHeaderLabelsBytesAndComments() throws {
        let rows = [
            try exportRow(0x100000460, labels: ["_helper"]),
            try exportRow(0x100000464, rendered: "bl _puts", note: "prints\nhello"),
            try exportRow(0x100000468),
        ]

        let text = try XCTUnwrap(ListingExport.document(
            format: .text,
            file: "sample",
            architecture: "arm64",
            function: "_helper",
            rows: rows
        ))

        XCTAssertEqual(
            text,
            """
            ; file: sample
            ; architecture: arm64
            ; function: _helper (3 instructions)

            _helper:
            0x100000460  1f 20 03 d5  nop
            0x100000464  1f 20 03 d5  bl _puts  ; prints\\nhello
            0x100000468  1f 20 03 d5  nop

            """
        )
    }

    func testOneInstructionIsSingular() throws {
        let text = try XCTUnwrap(ListingExport.document(
            format: .text,
            file: "",
            architecture: "",
            function: "f",
            rows: [try exportRow(0x1000)]
        ))

        XCTAssertTrue(text.contains("; function: f (1 instruction)\n"), text)
        // A header line without a value has no trailing space.
        XCTAssertTrue(text.hasPrefix("; file:\n; architecture:\n; function:"), text)
    }

    func testAddressesAndBytesAreAligned() throws {
        let rows = [
            try exportRow(0x1000),
            try exportRow(0x10000, rendered: "ret"),
        ]

        let lines = ListingExport.lines(file: "f", architecture: "arm64", function: "g", rows: rows)

        XCTAssertEqual(Array(lines.suffix(2)), [
            "0x1000   1f 20 03 d5  nop",
            "0x10000  1f 20 03 d5  ret",
        ])
    }

    func testRowsWithoutKnownBytesShowDashesAndX86BytesAreTheirOwn() throws {
        let rows = [
            try exportRow(0x1000, rendered: "push rbp", opcode: 0, bytes: "55"),
            try exportRow(0x1001, rendered: "mov rbp, rsp", opcode: 0, bytes: "4889e5"),
            try exportRow(0x1004, rendered: "nop", opcode: 0, bytes: nil),
        ]

        let lines = ListingExport.lines(file: "f", architecture: "x86_64", function: "g", rows: rows)

        XCTAssertEqual(Array(lines.suffix(3)), [
            "0x1000  55        push rbp",
            "0x1001  48 89 e5  mov rbp, rsp",
            "0x1004  --        nop",
        ])
    }

    func testNoBytesColumnWhenNoRowHasBytes() throws {
        let rows = [try exportRow(0x1000, rendered: "nop", opcode: nil, bytes: nil)]

        let lines = ListingExport.lines(file: "f", architecture: "arm64", function: "g", rows: rows)

        XCTAssertEqual(lines.last, "0x1000  nop")
    }

    func testNamesAndCommentsAreEscapedAndBlankNamesAreDropped() throws {
        let rows = [
            try exportRow(
                0x1000,
                rendered: "nop\u{1}",
                labels: ["evil\nname", "  ", "ok"],
                note: "two\r\nlines"
            ),
        ]

        let text = try XCTUnwrap(ListingExport.document(
            format: .text,
            file: "a\tb",
            architecture: "arm64",
            function: "f\nunc",
            rows: rows
        ))
        let lines = text.components(separatedBy: "\n")

        XCTAssertEqual(lines[0], "; file: a\\tb")
        XCTAssertEqual(lines[2], "; function: f\\nunc (1 instruction)")
        XCTAssertEqual(lines[4], "evil\\nname, ok:")
        XCTAssertEqual(lines[5], "0x1000  1f 20 03 d5  nop\u{FFFD}  ; two\\r\\nlines")
        XCTAssertEqual(lines.count, 7, "no raw line end inside a line")
    }

    // MARK: - Markdown

    func testMarkdownWrapsTheSameLinesInAFence() throws {
        let rows = [try exportRow(0x1000)]
        let text = try XCTUnwrap(ListingExport.document(
            format: .text, file: "f", architecture: "arm64", function: "g", rows: rows
        ))
        let markdown = try XCTUnwrap(ListingExport.document(
            format: .markdown, file: "f", architecture: "arm64", function: "g", rows: rows
        ))

        XCTAssertEqual(markdown, "```asm\n" + text + "```\n")
    }

    func testTheFenceIsLongerThanAnyRunOfBackticks() throws {
        XCTAssertEqual(ListingExport.fence(for: ["plain"]), "```")
        XCTAssertEqual(ListingExport.fence(for: ["a``b", "`"]), "```")
        XCTAssertEqual(ListingExport.fence(for: ["x```y", "`"]), "````")
        XCTAssertEqual(ListingExport.fence(for: ["``````"]), "```````")

        let markdown = try XCTUnwrap(ListingExport.document(
            format: .markdown,
            file: "f",
            architecture: "arm64",
            function: "x```y",
            rows: [try exportRow(0x1000)]
        ))
        let lines = markdown.components(separatedBy: "\n")
        XCTAssertEqual(lines.first, "````asm")
        XCTAssertEqual(lines[lines.count - 2], "````")
        XCTAssertEqual(lines.last, "")
    }

    // MARK: - The bound

    func testNoRowsAndTooManyRowsGiveNoText() throws {
        let rows = [try exportRow(0x1000), try exportRow(0x1004), try exportRow(0x1008)]

        XCTAssertNil(ListingExport.document(format: .text, file: "f", architecture: "a", function: "g", rows: []))
        XCTAssertNil(ListingExport.document(
            format: .text, file: "f", architecture: "a", function: "g", rows: rows, limit: 2
        ))
        XCTAssertNotNil(ListingExport.document(
            format: .text, file: "f", architecture: "a", function: "g", rows: rows, limit: 3
        ))
        XCTAssertEqual(ListingExport.instructionLimit, 20_000)
    }

    func testMessages() {
        XCTAssertEqual(
            ListingExport.tooLargeMessage(for: "_main"),
            "_main has more than 20000 instructions: too many to export. Nothing was built."
        )
        XCTAssertEqual(
            ListingExport.tooLargeMessage(for: "a\nb", limit: 10),
            "a\\nb has more than 10 instructions: too many to export. Nothing was built."
        )
        XCTAssertEqual(ListingExport.noRowsMessage(for: "_main"), "There are no instructions to export for _main.")
    }

    func testTheSubtitleHasTheEscapedNameAndTheCount() {
        XCTAssertEqual(ListingExport.subtitle(function: "_main", count: 1), "_main \u{B7} 1 instruction")
        XCTAssertEqual(ListingExport.subtitle(function: "a\nb", count: 16), "a\\nb \u{B7} 16 instructions")
        XCTAssertEqual(ListingExport.subtitle(function: "f", count: 0), "f \u{B7} 0 instructions")
    }

    func testTheRequestsAllowedGrowWithTheBound() {
        XCTAssertEqual(ListingExport.maxRequests(limit: 20_000), 28)
        XCTAssertEqual(ListingExport.maxRequests(limit: 10), 8)
    }

    // MARK: - The preview

    func testPreviewKeepsTheFirstLinesAndCountsTheRest() {
        let text = "l1\nl2\nl3\nl4\nl5\n"

        XCTAssertEqual(ListingExport.preview(of: text, maxLines: 5), text)
        XCTAssertEqual(ListingExport.preview(of: text, maxLines: 9), text)
        XCTAssertEqual(
            ListingExport.preview(of: text, maxLines: 3),
            "l1\nl2\nl3\n; ... 2 more lines in the export\n"
        )
    }

    // MARK: - The name of the file

    func testFileNameIsTheFileAndTheFunction() {
        XCTAssertEqual(ListingExport.fileName(file: "hello", function: "_main", format: .text), "hello-_main.s")
        XCTAssertEqual(ListingExport.fileName(file: "hello", function: "_main", format: .markdown), "hello-_main.md")
        XCTAssertEqual(ListingExport.fileName(file: "a/b:c", function: "x\ny\u{1}", format: .markdown), "a_b_c-x_y_.md")
        XCTAssertEqual(ListingExport.fileName(file: nil, function: "_main", format: .text), "_main.s")
        XCTAssertEqual(ListingExport.fileName(file: "", function: "", format: .text), "listing.s")
        XCTAssertEqual(ListingExport.fileName(file: "..hidden", function: "...", format: .text), "hidden.s")
        XCTAssertEqual(
            ListingExport.fileName(file: String(repeating: "a", count: 60), function: "f", format: .text),
            String(repeating: "a", count: 50) + "-f.s"
        )
        // Spaces at the ends go after each step, and no name starts with a dash.
        XCTAssertEqual(ListingExport.fileName(file: " . name ", function: "f", format: .text), "name-f.s")
        XCTAssertEqual(ListingExport.fileName(file: nil, function: "-[NSObject init]", format: .text), "[NSObject init].s")
        XCTAssertEqual(ListingExport.fileName(file: "-x", function: "--f", format: .markdown), "x-f.md")
        XCTAssertEqual(ListingExport.fileName(file: "-", function: " - ", format: .text), "listing.s")
        XCTAssertEqual(
            ListingExport.fileName(file: String(repeating: "a", count: 49) + " b", function: "f", format: .text),
            String(repeating: "a", count: 49) + "-f.s"
        )
        XCTAssertEqual(ListingExport.fileName(file: "a\tb", function: "c\r", format: .text), "a_b-c_.s")
        XCTAssertEqual(ListingExportFormat.text.fileExtension, "s")
        XCTAssertEqual(ListingExportFormat.markdown.fileExtension, "md")
        XCTAssertEqual(ListingExportFormat.allCases.map(\.title), ["Plain text", "Markdown"])
    }

    // MARK: - The extent of a function

    func testSectionEndIsTheEndOfTheSectionThatHoldsTheAddress() {
        let sections = [exportSection(0x1000, size: 0x100)]

        XCTAssertEqual(ListingExport.sectionEnd(holding: 0x1000, in: sections), 0x1100)
        XCTAssertEqual(ListingExport.sectionEnd(holding: 0x10ff, in: sections), 0x1100)
        XCTAssertNil(ListingExport.sectionEnd(holding: 0x1100, in: sections))
        XCTAssertNil(ListingExport.sectionEnd(holding: 0xfff, in: sections))
        XCTAssertNil(ListingExport.sectionEnd(holding: 0x1000, in: []))
    }

    func testInAProjectTheNextFunctionEndsItUnlessTheSectionEndsFirst() {
        let sections = [exportSection(0x1000, size: 0x100)]

        XCTAssertEqual(
            ListingExport.extent(start: 0x1000, next: 0x1040, inProject: true, listing: [], sections: sections),
            ListingExtent(start: 0x1000, end: 0x1040, endsAtLabel: false)
        )
        XCTAssertEqual(
            ListingExport.extent(start: 0x1000, next: nil, inProject: true, listing: [], sections: sections),
            ListingExtent(start: 0x1000, end: 0x1100, endsAtLabel: false)
        )
        XCTAssertEqual(
            ListingExport.extent(start: 0x1000, next: 0x2000, inProject: true, listing: [], sections: sections),
            ListingExtent(start: 0x1000, end: 0x1100, endsAtLabel: false)
        )
        XCTAssertEqual(
            ListingExport.extent(start: 0x1000, next: nil, inProject: true, listing: [], sections: []),
            ListingExtent(start: 0x1000, end: nil, endsAtLabel: false)
        )
    }

    func testWithoutAProjectTheNextNameOfTheListingEndsIt() throws {
        let sections = [exportSection(0x1000, size: 0x100)]
        let named = [
            try exportRow(0x1000, labels: ["_f"]),
            try exportRow(0x1004),
            try exportRow(0x1020, labels: ["_g"]),
        ]
        let unnamed = [try exportRow(0x1000, labels: ["_f"]), try exportRow(0x1004)]

        XCTAssertEqual(
            ListingExport.extent(start: 0x1000, next: nil, inProject: false, listing: named, sections: sections),
            ListingExtent(start: 0x1000, end: 0x1020, endsAtLabel: false)
        )
        // The end of the section is only a bound: a name still ends it.
        XCTAssertEqual(
            ListingExport.extent(start: 0x1000, next: nil, inProject: false, listing: unnamed, sections: sections),
            ListingExtent(start: 0x1000, end: 0x1100, endsAtLabel: true)
        )
        XCTAssertEqual(
            ListingExport.extent(start: 0x1000, next: nil, inProject: false, listing: unnamed, sections: []),
            ListingExtent(start: 0x1000, end: nil, endsAtLabel: true)
        )
        XCTAssertEqual(
            ListingExport.extent(start: 0x1000, next: nil, inProject: false, listing: named, sections: [
                exportSection(0x1000, size: 0x10),
            ]),
            ListingExtent(start: 0x1000, end: 0x1010, endsAtLabel: true)
        )
    }

    func testTrimCutsAtTheEndAndSaysWhetherAnEndRowWasSeen() throws {
        let rows = [
            try exportRow(0x0ffc),
            try exportRow(0x1000, labels: ["_f"]),
            try exportRow(0x1004),
            try exportRow(0x1008),
            try exportRow(0x100c, labels: ["_g"]),
            try exportRow(0x1010),
        ]

        let byEnd = ListingExport.trim(rows, to: ListingExtent(start: 0x1000, end: 0x1008, endsAtLabel: false))
        XCTAssertEqual(byEnd.rows.map(\.address), [0x1000, 0x1004])
        XCTAssertTrue(byEnd.isClosed)

        let pastTheRows = ListingExport.trim(rows, to: ListingExtent(start: 0x1000, end: 0x1100, endsAtLabel: false))
        XCTAssertEqual(pastTheRows.rows.map(\.address), [0x1000, 0x1004, 0x1008, 0x100c, 0x1010])
        XCTAssertFalse(pastTheRows.isClosed)

        let byName = ListingExport.trim(rows, to: ListingExtent(start: 0x1000, end: nil, endsAtLabel: true))
        XCTAssertEqual(byName.rows.map(\.address), [0x1000, 0x1004, 0x1008])
        XCTAssertTrue(byName.isClosed)

        let fromTheMiddle = ListingExport.trim(rows, to: ListingExtent(start: 0x1004, end: nil, endsAtLabel: false))
        XCTAssertEqual(fromTheMiddle.rows.map(\.address), [0x1004, 0x1008, 0x100c, 0x1010])
        XCTAssertFalse(fromTheMiddle.isClosed)
    }

    // MARK: - The store

    @MainActor
    func testTheFunctionInTheListingIsExportedWithoutAsking() async throws {
        let client = ExportClient(projectId: exportProjectPath, listingCount: 17)
        let store = try await exportOpenedStore(client)
        XCTAssertEqual(store.currentFunctionName, "_helper")
        let before = await client.requests.count

        let opened = await store.exportFunctionListing()

        XCTAssertTrue(opened)
        let all = await client.requests
        XCTAssertEqual(Array(all.dropFirst(before)), [], "the listing holds the function and the row that ends it")
        let state = try XCTUnwrap(store.listingExport)
        XCTAssertEqual(state.functionName, "_helper")
        XCTAssertEqual(state.fileName, "sample")
        XCTAssertEqual(state.instructionCount, 16)
        XCTAssertEqual(state.format, .text)
        XCTAssertEqual(state.suggestedFileName, "sample-_helper.s")
        XCTAssertNil(store.bannerMessage)
        let lines = state.text.components(separatedBy: "\n")
        XCTAssertEqual(Array(lines.prefix(7)), [
            "; file: sample",
            "; architecture: arm64",
            "; function: _helper (16 instructions)",
            "",
            "_helper:",
            "0x100000460  1f 20 03 d5  nop",
            "0x100000464  1f 20 03 d5  bl _puts  ; prints\\nhello",
        ])
        // The row at 0x480 has a name too.
        XCTAssertEqual(lines[13], "_next:")
        XCTAssertEqual(lines[21], "0x10000049c  1f 20 03 d5  nop")
        XCTAssertEqual(lines.count, 23, "four header lines, two names, 16 rows and the end of the last line")
    }

    @MainActor
    func testAFunctionThatTheListingDoesNotHoldIsAskedFor() async throws {
        let client = ExportClient(projectId: exportProjectPath, listingCount: 3)
        let store = try await exportOpenedStore(client)
        let before = await client.requests.count

        let opened = await store.exportFunctionListing()

        XCTAssertTrue(opened)
        let all = await client.requests
        let asked = Array(all.dropFirst(before))
        XCTAssertEqual(asked.count, 1)
        XCTAssertEqual(asked.first?.target, DisasmTarget(kind: .address, value: "0x100000460"))
        XCTAssertEqual(asked.first?.window, DisasmWindow(to: "0x1000004a0"))
        XCTAssertEqual(
            asked.first?.options,
            DisasmOptions(includeAnnotations: true, includeValueFlow: false, includeAnalysis: false)
        )
        let state = try XCTUnwrap(store.listingExport)
        XCTAssertEqual(state.instructionCount, 16)
        XCTAssertEqual(state.rows.first?.address, Self.helper)
        XCTAssertEqual(state.rows.last?.address, Self.unnamed - 4)
        XCTAssertTrue(state.text.contains("bl _puts  ; prints\\nhello"))
    }

    @MainActor
    func testTheRowsAreAskedForPageAfterPage() async throws {
        let client = ExportClient(projectId: exportProjectPath, listingCount: 3, pageCap: 8)
        let store = try await exportOpenedStore(client)
        let before = await client.requests.count

        let opened = await store.exportFunctionListing()

        XCTAssertTrue(opened)
        let all = await client.requests
        let asked = Array(all.dropFirst(before))
        XCTAssertEqual(asked.map(\.target.value), ["0x100000460", "0x100000480"])
        XCTAssertEqual(asked.map(\.window.to), ["0x1000004a0", "0x1000004a0"])
        XCTAssertEqual(store.listingExport?.rows.map(\.address), (0..<16).map { Self.helper + UInt64($0 * 4) })
    }

    @MainActor
    func testTheRequestsGoOnUntilTheFunctionIsWhole() async throws {
        // Two rows a page: eight requests, more than a fixed few pages.
        let client = ExportClient(projectId: exportProjectPath, listingCount: 3, pageCap: 2)
        let store = try await exportOpenedStore(client)
        let before = await client.requests.count

        let opened = await store.exportFunctionListing()

        XCTAssertTrue(opened)
        let all = await client.requests
        let asked = Array(all.dropFirst(before))
        XCTAssertEqual(asked.map(\.target.value), [
            "0x100000460", "0x100000468", "0x100000470", "0x100000478",
            "0x100000480", "0x100000488", "0x100000490", "0x100000498",
        ])
        XCTAssertEqual(store.listingExport?.rows.map(\.address), (0..<16).map { Self.helper + UInt64($0 * 4) })
    }

    @MainActor
    func testAServerThatNeverReachesTheEndStopsAtTheRequestCap() async throws {
        // A bound of 10 allows 8 requests; one row a page gives 8 rows.
        let client = ExportClient(projectId: exportProjectPath, listingCount: 3, pageCap: 1)
        let store = try await exportOpenedStore(client)
        store.listingExportLimit = 10
        let before = await client.requests.count

        let opened = await store.exportFunctionListing()

        XCTAssertFalse(opened)
        let all = await client.requests
        XCTAssertEqual(all.count - before, 8)
        XCTAssertNil(store.listingExport)
        XCTAssertEqual(store.bannerMessage, ListingExport.tooLargeMessage(for: "_helper", limit: 10))
    }

    @MainActor
    func testTheFetchedRowsFollowTheAnnotationToggle() async throws {
        let client = ExportClient(projectId: exportProjectPath, listingCount: 3)
        let store = try await exportOpenedStore(client)
        store.includeAnnotations = false
        let before = await client.requests.count

        let opened = await store.exportFunctionListing()

        XCTAssertTrue(opened)
        let all = await client.requests
        let asked = Array(all.dropFirst(before))
        XCTAssertEqual(asked.count, 1)
        XCTAssertEqual(
            asked.first?.options,
            DisasmOptions(includeAnnotations: false, includeValueFlow: false, includeAnalysis: false)
        )
    }

    @MainActor
    func testWithoutAProjectTheNextNameInTheListingNeedsNoRequest() async throws {
        // 9 rows from 0x460: the row at 0x480 has the next name.
        let client = ExportClient(projectId: nil, listingCount: 9)
        let store = WorkbenchStore(client: client, loadedImage: exportImage())
        try await store.runDisassembly()
        XCTAssertEqual(store.currentFunctionName, "_helper")

        let opened = await store.exportFunctionListing()

        XCTAssertTrue(opened)
        let all = await client.requests
        XCTAssertEqual(all.filter { $0.target.kind == .address }.count, 0)
        XCTAssertEqual(store.listingExport?.instructionCount, 8)
        XCTAssertEqual(store.listingExport?.rows.last?.address, 0x10000047c)
    }

    @MainActor
    func testWithoutAProjectTheNextNameEndsTheFunction() async throws {
        let client = ExportClient(projectId: nil, listingCount: 4)
        let store = WorkbenchStore(client: client, loadedImage: exportImage())
        try await store.runDisassembly()
        XCTAssertEqual(store.currentFunctionName, "_helper")
        XCTAssertEqual(store.commandAvailability(for: .exportFunctionListing), .enabled)

        let opened = await store.exportFunctionListing()

        XCTAssertTrue(opened)
        let all = await client.requests
        let asked = all.filter { $0.target.kind == .address }
        XCTAssertEqual(asked.count, 1)
        // Nothing known ends it but the end of the section.
        XCTAssertEqual(asked.first?.window, DisasmWindow(to: "0x100000560"))
        // The row with the next name ends it: 8 rows from 0x460 to 0x47c.
        XCTAssertEqual(store.listingExport?.instructionCount, 8)
        XCTAssertEqual(store.listingExport?.rows.last?.address, 0x10000047c)
    }

    @MainActor
    func testWithoutAFunctionTheBannerSaysSoAndNoSheetOpens() async throws {
        let client = ExportClient(projectId: nil, listingStart: 0x100000464, listingCount: 3)
        let store = WorkbenchStore(client: client, loadedImage: exportImage())
        try await store.runDisassembly()
        XCTAssertNil(store.currentFunctionName)
        XCTAssertEqual(store.commandAvailability(for: .exportFunctionListing), .enabled)

        let opened = await store.exportFunctionListing()

        XCTAssertFalse(opened)
        XCTAssertNil(store.listingExport)
        XCTAssertEqual(store.bannerMessage, ListingExport.noFunctionMessage)
        let all = await client.requests
        XCTAssertEqual(all.filter { $0.target.kind == .address }, [])
    }

    @MainActor
    func testTheCommandNeedsAListingAndASelection() async throws {
        let client = ExportClient(projectId: nil, listingCount: 3)
        let store = WorkbenchStore(client: client, loadedImage: exportImage())

        XCTAssertEqual(
            store.commandAvailability(for: .exportFunctionListing),
            .disabled(ListingExport.noListingReason)
        )
        let opened = await store.exportFunctionListing()
        XCTAssertFalse(opened)
        XCTAssertNil(store.listingExport)
        XCTAssertNil(store.bannerMessage)

        try await store.runDisassembly()
        XCTAssertEqual(store.commandAvailability(for: .exportFunctionListing), .enabled)
    }

    @MainActor
    func testAFailedRequestShowsAMessageAndOpensNoSheet() async throws {
        let client = ExportClient(projectId: exportProjectPath, listingCount: 3)
        let store = try await exportOpenedStore(client)
        await client.failAddressRequests(with: .httpStatus(
            500,
            DamselAPIErrorResponse(code: "store_error", message: "failed", details: nil)
        ))

        let opened = await store.exportFunctionListing()

        XCTAssertFalse(opened)
        XCTAssertNil(store.listingExport)
        XCTAssertEqual(store.bannerMessage, ListingExport.fetchFailedMessage)

        await client.failAddressRequests(with: nil)
        let again = await store.exportFunctionListing()
        XCTAssertTrue(again)
        XCTAssertNotNil(store.listingExport)
    }

    @MainActor
    func testAFunctionAboveTheBoundIsRefused() async throws {
        // Fetched: 16 rows against a bound of 10.
        let fetching = ExportClient(projectId: exportProjectPath, listingCount: 3)
        let fetchStore = try await exportOpenedStore(fetching)
        fetchStore.listingExportLimit = 10

        let fetched = await fetchStore.exportFunctionListing()

        XCTAssertFalse(fetched)
        XCTAssertNil(fetchStore.listingExport)
        XCTAssertEqual(fetchStore.bannerMessage, ListingExport.tooLargeMessage(for: "_helper", limit: 10))

        // In the listing: the same 16 rows.
        let holding = ExportClient(projectId: exportProjectPath, listingCount: 17)
        let holdStore = try await exportOpenedStore(holding)
        holdStore.listingExportLimit = 10

        let held = await holdStore.exportFunctionListing()

        XCTAssertFalse(held)
        XCTAssertNil(holdStore.listingExport)
        XCTAssertEqual(holdStore.bannerMessage, ListingExport.tooLargeMessage(for: "_helper", limit: 10))

        // At the bound it opens.
        holdStore.listingExportLimit = 16
        let atBound = await holdStore.exportFunctionListing()
        XCTAssertTrue(atBound)
    }

    @MainActor
    func testTheFormatChangesTheTextAndTheNameAndCloseEndsTheSheet() async throws {
        let client = ExportClient(projectId: exportProjectPath, listingCount: 17)
        let store = try await exportOpenedStore(client)
        let opened = await store.exportFunctionListing()
        XCTAssertTrue(opened)
        let text = try XCTUnwrap(store.listingExport?.text)

        store.setListingExportFormat(.markdown)

        let state = try XCTUnwrap(store.listingExport)
        XCTAssertEqual(state.format, .markdown)
        XCTAssertEqual(state.text, "```asm\n" + text + "```\n")
        XCTAssertEqual(state.suggestedFileName, "sample-_helper.md")
        XCTAssertTrue(state.preview.hasPrefix("```asm\n; file: sample\n"))
        XCTAssertEqual(state.preview, state.text, "the 23 lines fit in the preview")

        store.setListingExportFormat(.text)
        XCTAssertEqual(store.listingExport?.text, text)

        store.closeListingExport()
        XCTAssertNil(store.listingExport)
    }

    // MARK: - The command

    func testTheCommandIsInTheFileMenuWithoutAShortcut() {
        let export = DamselCommandRegistry.descriptor(for: .exportFunctionListing)

        XCTAssertEqual(DamselCommandID.exportFunctionListing.rawValue, "file.export_function_listing")
        XCTAssertEqual(export.title, "Export Function Listing...")
        XCTAssertEqual(export.menuPath, ["File"])
        XCTAssertNil(export.shortcut)
    }

    func testPaletteFindsTheCommandAndTheOtherListsAreAsBefore() {
        let alwaysEnabled: (DamselCommandID) -> DamselCommandAvailability = { _ in .enabled }
        func found(_ query: String) -> [DamselCommandID] {
            DamselCommandPalette.results(matching: query, availability: alwaysEnabled).map(\.id)
        }

        XCTAssertEqual(found("export"), [.exportFunctionListing])
        XCTAssertEqual(found("export function"), [.exportFunctionListing])
        XCTAssertEqual(found("export function listing"), [.exportFunctionListing])
        XCTAssertEqual(found("function listing"), [.exportFunctionListing])
        // The titles tie, so they come in the order of their titles.
        XCTAssertEqual(found("function"), [.exportFunctionListing, .nextFunction, .previousFunction, .renameFunction])
        XCTAssertEqual(found("listing"), [.exportFunctionListing, .togglePseudocodeSplit])
        // The File menu and its words.
        XCTAssertEqual(found("file"), [
            .reloadFile, .exportFunctionListing, .openBinary, .openProject, .revealBinary, .copyBinaryPath,
        ])
        // The lists of the neighbouring commands are as they were.
        XCTAssertEqual(found("next function"), [.nextFunction])
        XCTAssertEqual(found("previous function"), [.previousFunction])
        XCTAssertEqual(found("rename function"), [.renameFunction])
        XCTAssertEqual(found("rename"), [.renameBookmark, .renameFunction])
        XCTAssertEqual(found("split"), [.togglePseudocodeSplit])
        XCTAssertEqual(found("open"), [.openBinary, .openProject])
        XCTAssertEqual(found("reload"), [.reloadFile])
        XCTAssertEqual(found("comment"), [.editFunctionComment])

        let others = [
            "diag", "app show", "copy", "copy selected", "back", "route", "loop", "disassembly", "pseudo",
            "label", "symbol", "comment", "undo", "redo", "reference", "references", "project", "open",
            "bookmark", "boo", "mark", "toggle", "selection", "layer", "go to block", "hex", "navigator",
            "strings", "xrefs", "callers", "search", "reload", "edit", "save", "find", "c array", "hex bytes",
        ]
        for query in others {
            XCTAssertFalse(found(query).contains(.exportFunctionListing), query)
        }
    }

    func testReturnRunsTheCommandOnItsWordsAndFunctionStaysNextFunction() {
        let alwaysEnabled: (DamselCommandID) -> DamselCommandAvailability = { _ in .enabled }
        func entries(_ query: String) -> [DamselPaletteEntry] {
            DamselCommandPalette.entries(
                matching: query,
                recentRoutes: [],
                sections: [],
                instructions: [],
                analysis: nil,
                availability: alwaysEnabled
            )
        }

        for query in ["export", "export function", "export function listing"] {
            let found = entries(query)
            XCTAssertEqual(found.map(\.id), ["command:file.export_function_listing"], query)
            XCTAssertEqual(
                DamselCommandPalette.defaultEntry(matching: query, in: found)?.commandID,
                .exportFunctionListing,
                query
            )
        }
        // "function" names four commands. Next Function and Rename Function
        // have one word besides it and Export Function Listing has two, so
        // the first of the two, Next Function, runs.
        let function = entries("function")
        XCTAssertEqual(
            function.map(\.id),
            [
                "command:file.export_function_listing", "command:navigation.next_function",
                "command:navigation.previous_function", "command:edit.rename_function",
            ]
        )
        XCTAssertEqual(DamselCommandPalette.defaultEntry(matching: "function", in: function)?.commandID, .nextFunction)
        // "listing" has Export Function Listing with two other words and
        // Split Listing and Pseudocode with three.
        let listing = entries("listing")
        XCTAssertEqual(DamselCommandPalette.defaultEntry(matching: "listing", in: listing)?.commandID, .exportFunctionListing)
    }

    // MARK: - Fixtures

    /// A store with the sample project open and the stand-in client of
    /// that project.
    @MainActor
    private func exportOpenedStore(_ client: ExportClient) async throws -> WorkbenchStore {
        let store = WorkbenchStore(
            serverProcess: ExportServer(),
            client: nil,
            makeServerProcess: { ExportServer() },
            makeClient: { _ in client }
        )
        await store.openProject(URL(fileURLWithPath: exportProjectPath))
        XCTAssertEqual(store.project?.id, exportProjectPath)
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(store.selectedInstruction?.address, Self.helper)
        return store
    }
}

// MARK: - Stand-ins

private let exportProjectPath = "/damsel-tests/projects/export.damsel"

private func exportSection(_ address: UInt64, size: UInt64) -> SectionSummary {
    SectionSummary(
        name: "__TEXT:__text",
        shortName: "__text",
        segmentName: "__TEXT",
        address: address,
        size: size,
        executable: true
    )
}

private func exportImage() -> ImageUploadResponse {
    ImageUploadResponse(
        imageId: "1",
        fileName: "sample",
        architecture: "arm64",
        entryPoint: 0x1000004b8,
        sections: [exportSection(0x100000460, size: 0x100)],
        defaultSection: "__TEXT:__text"
    )
}

/// The JSON object of one row, as the server sends it.
private func exportRowObject(
    _ address: UInt64,
    rendered: String = "nop",
    opcode: UInt64? = 0xd503201f,
    bytes: String? = nil,
    labels: [String] = [],
    note: String? = nil
) -> [String: Any] {
    let mnemonic: String = rendered.split(separator: " ").first.map(String.init) ?? rendered
    var object: [String: Any] = [
        "address": NSNumber(value: address),
        "mnemonic": mnemonic,
        "rendered": rendered,
        "references": [Any](),
        "labels": labels,
    ]
    if let opcode {
        object["opcode"] = NSNumber(value: opcode)
    }
    if let bytes {
        object["bytes"] = bytes
    }
    if let note {
        object["annotations"] = [["type": "note", "value": note]]
    }
    return object
}

private func exportRow(
    _ address: UInt64,
    rendered: String = "nop",
    opcode: UInt64? = 0xd503201f,
    bytes: String? = nil,
    labels: [String] = [],
    note: String? = nil
) throws -> InstructionRow {
    let data = try JSONSerialization.data(withJSONObject: exportRowObject(
        address, rendered: rendered, opcode: opcode, bytes: bytes, labels: labels, note: note
    ))
    return try JSONDecoder().decode(InstructionRow.self, from: data)
}

/// A server that starts at once.
private final class ExportServer: DamselServerStarting, @unchecked Sendable {
    private let url = URL(string: "http://127.0.0.1:33501/")!

    func start() async throws -> URL {
        url
    }

    func start(project: URL?) async throws -> URL {
        url
    }

    func stop() {}
}

/// Answers as the server of one image does. Code lies from 0x100000460 to
/// 0x100000560, one `nop` every 4 bytes, with a name on the row at 0x460
/// (`_helper`) and on the row at 0x480 (`_next`) and a note on the row at
/// 0x464. A listing (any target but an address) holds `listingCount` rows
/// from `listingStart`. A request for an address answers the rows from it
/// to the `to` of its window, or `limit` rows, at most `pageCap` of them.
/// Every disassembly request is kept.
private actor ExportClient: WorkbenchAPIClient {
    private let projectId: String?
    private let listingStart: UInt64
    private let listingCount: Int
    private let pageCap: Int?
    private var addressFailure: DamselClientError?
    private(set) var requests: [DisasmAPIRequest] = []

    init(projectId: String?, listingStart: UInt64 = 0x100000460, listingCount: Int, pageCap: Int? = nil) {
        self.projectId = projectId
        self.listingStart = listingStart
        self.listingCount = listingCount
        self.pageCap = pageCap
    }

    func failAddressRequests(with error: DamselClientError?) {
        addressFailure = error
    }

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        exportImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        requests.append(payload)
        var addresses: [UInt64]
        if payload.target.kind == .address, let from = AddressValue(text: payload.target.value)?.rawValue {
            if let addressFailure {
                throw addressFailure
            }
            let last: UInt64 = 0x100000560
            let to = payload.window.to.flatMap(AddressValue.init(text:))?.rawValue
            let count = payload.window.limit.flatMap(Int.init)
            addresses = []
            var next = from
            while next < (to ?? last), addresses.count < (count ?? Int.max), next < last {
                addresses.append(next)
                next += 4
            }
            if let pageCap {
                addresses = Array(addresses.prefix(pageCap))
            }
        } else {
            addresses = (0..<listingCount).map { listingStart + UInt64($0 * 4) }
        }
        let rows = addresses.map { address -> [String: Any] in
            exportRowObject(
                address,
                rendered: address == 0x100000464 ? "bl _puts" : "nop",
                labels: address == 0x100000460 ? ["_helper"] : (address == 0x100000480 ? ["_next"] : []),
                note: address == 0x100000464 ? "prints\nhello" : nil
            )
        }
        let object: [String: Any] = [
            "target": payload.target.value,
            "start_address": NSNumber(value: addresses.first ?? 0),
            "end_address": NSNumber(value: (addresses.last ?? 0) + 4),
            "instruction_count": addresses.count,
            "stop_reason": "limit",
            "instructions": rows,
        ]
        let data = try JSONSerialization.data(withJSONObject: object)
        return try JSONDecoder().decode(DisassemblyResponse.self, from: data)
    }

    func serverSession() async throws -> SessionResponse {
        guard let projectId else {
            return SessionResponse(project: nil)
        }
        return SessionResponse(
            project: ProjectSession(id: projectId, name: "sample", sources: [], image: exportImage())
        )
    }

    func projectFunctions(projectId: String, query: ProjectFunctionsQuery) async throws -> [ProjectFunction] {
        let functions = [
            ProjectFunction(address: 0x100000460, name: "_helper"),
            ProjectFunction(address: 0x1000004a0, name: nil),
            ProjectFunction(address: 0x1000004b8, name: "_main"),
        ]
        var answer = functions
        if let from = query.from {
            let first = functions.map(\.address).filter { $0 <= from }.max() ?? from
            answer = answer.filter { $0.address >= first }
        }
        return Array(answer.prefix(query.limit))
    }
}

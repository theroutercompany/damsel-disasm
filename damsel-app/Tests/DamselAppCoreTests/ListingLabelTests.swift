import Foundation
import XCTest
@testable import DamselAppCore

/// Label lines in the listing (MAC-F13): the `labels` of a row, the
/// mapping between the rows of the table and the instructions, the step
/// over a label line, the choice to show the lines and its command.
final class ListingLabelTests: XCTestCase {
    // MARK: - Decoding

    func testRowDecodesItsLabels() throws {
        let rows = try labelRows([["_main"], [], ["_a", "_b"]])

        XCTAssertEqual(rows.map(\.labels), [["_main"], [], ["_a", "_b"]])
        XCTAssertEqual(rows.map(\.address), [0x1000004b0, 0x1000004b4, 0x1000004b8])
    }

    /// An older server sends no `labels`. The row decodes as before.
    func testRowWithoutTheFieldHasNoLabels() throws {
        let rows = try labelRows([nil, ["_x"]])

        XCTAssertEqual(rows.map(\.labels), [[], ["_x"]])
        XCTAssertEqual(rows[0].address, 0x1000004b0)
        XCTAssertEqual(rows[0].opcode, 3573751839)
        XCTAssertEqual(rows[0].mnemonic, "nop")
        XCTAssertEqual(rows[0].rendered, "nop")
        XCTAssertEqual(rows[0].references, [])
        XCTAssertEqual(rows[0].annotations, [])

        let json = """
        {"address": 4294968496, "mnemonic": "ret", "labels": null}
        """
        let row = try JSONDecoder().decode(InstructionRow.self, from: Data(json.utf8))
        XCTAssertEqual(row.labels, [], "null is no label")
        XCTAssertEqual(row.rendered, "ret")
    }

    func testDisassemblyResponseCarriesTheLabelsOfItsRows() throws {
        let json = """
        {
          "target": "_main",
          "start_address": 4294968496,
          "end_address": 4294968516,
          "instruction_count": 5,
          "stop_reason": "limit",
          "instructions": \(labelSampleInstructionsJSON)
        }
        """
        let response = try JSONDecoder().decode(DisassemblyResponse.self, from: Data(json.utf8))

        XCTAssertEqual(response.instructions.map(\.labels), [["_main"], [], [], ["_helper", "_tail"], []])
        XCTAssertEqual(response.instructionCount, 5, "a label is not an instruction")
    }

    // MARK: - Label text

    func testLabelTextJoinsTheNamesOnOneLine() {
        XCTAssertEqual(ListingLayout.labelText(for: ["_main"]), "_main:")
        XCTAssertEqual(ListingLayout.labelText(for: ["_main", "_start"]), "_main, _start:")
        XCTAssertEqual(ListingLayout.labelText(for: ["", " _x ", "  "]), "_x:", "blank names are dropped")
        XCTAssertEqual(ListingLayout.labelText(for: []), "")
        XCTAssertEqual(ListingLayout.labelText(for: [""]), "")
    }

    // MARK: - Layout

    /// Instructions 0 and 3 have labels, so the table has seven rows:
    /// label, 0, 1, 2, label, 3, 4.
    func testLabelLinesStandAboveTheirInstructions() throws {
        let layout = try sampleLayout()
        let expected: [ListingLayout.Row?] = [
            .label(instruction: 0),
            .instruction(0),
            .instruction(1),
            .instruction(2),
            .label(instruction: 3),
            .instruction(3),
            .instruction(4),
        ]

        XCTAssertEqual(layout.instructionCount, 5)
        XCTAssertEqual(layout.rowCount, 7)
        XCTAssertEqual(layout.labelLineCount, 2)
        XCTAssertTrue(layout.hasLabelLines)
        XCTAssertEqual((0..<7).map { layout.row(at: $0) }, expected)
        XCTAssertNil(layout.row(at: -1))
        XCTAssertNil(layout.row(at: 7))
    }

    func testTableRowsAndInstructionsMapBothWays() throws {
        let layout = try sampleLayout()
        let rowOfInstruction: [Int?] = [1, 2, 3, 5, 6]
        let instructionOfRow: [Int?] = [nil, 0, 1, 2, nil, 3, 4]
        let labelRowOfInstruction: [Int?] = [0, nil, nil, 4, nil]

        XCTAssertEqual((0..<5).map { layout.row(ofInstruction: $0) }, rowOfInstruction)
        XCTAssertEqual((0..<7).map { layout.instructionIndex(atRow: $0) }, instructionOfRow)
        XCTAssertEqual((0..<5).map { layout.labelRow(ofInstruction: $0) }, labelRowOfInstruction)
        XCTAssertEqual(
            (0..<7).map { layout.isLabelRow($0) },
            [true, false, false, false, true, false, false]
        )

        // Every instruction comes back from its own row.
        for index in 0..<5 {
            let row = try XCTUnwrap(layout.row(ofInstruction: index))
            XCTAssertEqual(layout.instructionIndex(atRow: row), index)
        }

        // Outside the table and outside the listing.
        XCTAssertNil(layout.row(ofInstruction: -1))
        XCTAssertNil(layout.row(ofInstruction: 5))
        XCTAssertNil(layout.labelRow(ofInstruction: -1))
        XCTAssertNil(layout.labelRow(ofInstruction: 5))
        XCTAssertNil(layout.instructionIndex(atRow: -1))
        XCTAssertNil(layout.instructionIndex(atRow: 7))
        XCTAssertFalse(layout.isLabelRow(-1))
        XCTAssertFalse(layout.isLabelRow(7))
    }

    /// With the label lines hidden the table has one row for each
    /// instruction, as it had before.
    func testHiddenLabelsLeaveOneRowForEachInstruction() throws {
        let rows = try labelRows([["_main"], [], [], ["_helper", "_tail"], []])
        let layout = ListingLayout(instructions: rows, showsLabels: false)

        XCTAssertEqual(layout.instructionCount, 5)
        XCTAssertEqual(layout.rowCount, 5)
        XCTAssertEqual(layout.labelLineCount, 0)
        XCTAssertFalse(layout.hasLabelLines)
        for index in 0..<5 {
            XCTAssertEqual(layout.row(at: index), .instruction(index))
            XCTAssertEqual(layout.row(ofInstruction: index), index)
            XCTAssertEqual(layout.instructionIndex(atRow: index), index)
            XCTAssertFalse(layout.isLabelRow(index))
            XCTAssertNil(layout.labelRow(ofInstruction: index))
        }
        XCTAssertNil(layout.row(at: 5))
        XCTAssertNil(layout.row(ofInstruction: 5))
        XCTAssertNil(layout.instructionIndex(atRow: -1))
    }

    /// A listing without a label has the same table with the label
    /// lines shown and hidden.
    func testListingWithoutLabels() throws {
        let rows = try labelRows([[], nil, [], [""], []])
        let shown = ListingLayout(instructions: rows, showsLabels: true)
        let hidden = ListingLayout(instructions: rows, showsLabels: false)
        let sameNumbers: [Int?] = [0, 1, 2, 3, 4]

        XCTAssertEqual(shown, hidden)
        XCTAssertEqual(shown.rowCount, 5)
        XCTAssertEqual(shown.labelLineCount, 0)
        XCTAssertFalse(shown.hasLabelLines, "a blank name is no label")
        XCTAssertEqual((0..<5).map { shown.row(ofInstruction: $0) }, sameNumbers)
        XCTAssertEqual((0..<5).map { shown.instructionIndex(atRow: $0) }, sameNumbers)
        XCTAssertEqual(shown.instructionRow(from: 1, .down), 2)
        XCTAssertEqual(shown.instructionRow(from: 1, .up), 0)
        XCTAssertNil(shown.instructionRow(from: 0, .up))
        XCTAssertNil(shown.instructionRow(from: 4, .down))
        XCTAssertEqual(shown.instructionRow(from: nil, .down), 0)
        XCTAssertEqual(shown.instructionRow(from: nil, .up), 4)
    }

    /// Instructions 1, 2 and 3 have labels: 0, label, 1, label, 2,
    /// label, 3. A label line never stands next to another.
    func testConsecutiveLabelledInstructions() throws {
        let layout = ListingLayout(
            instructions: try labelRows([[], ["_a"], ["_b"], ["_c"]]),
            showsLabels: true
        )
        let expected: [ListingLayout.Row?] = [
            .instruction(0),
            .label(instruction: 1),
            .instruction(1),
            .label(instruction: 2),
            .instruction(2),
            .label(instruction: 3),
            .instruction(3),
        ]
        let rowOfInstruction: [Int?] = [0, 2, 4, 6]
        let labelRowOfInstruction: [Int?] = [nil, 1, 3, 5]

        XCTAssertEqual(layout.rowCount, 7)
        XCTAssertEqual(layout.labelLineCount, 3)
        XCTAssertEqual((0..<7).map { layout.row(at: $0) }, expected)
        XCTAssertEqual((0..<4).map { layout.row(ofInstruction: $0) }, rowOfInstruction)
        XCTAssertEqual((0..<4).map { layout.labelRow(ofInstruction: $0) }, labelRowOfInstruction)

        XCTAssertEqual(layout.instructionRow(from: 0, .down), 2)
        XCTAssertEqual(layout.instructionRow(from: 2, .down), 4)
        XCTAssertEqual(layout.instructionRow(from: 4, .down), 6)
        XCTAssertNil(layout.instructionRow(from: 6, .down))
        XCTAssertEqual(layout.instructionRow(from: 6, .up), 4)
        XCTAssertEqual(layout.instructionRow(from: 4, .up), 2)
        XCTAssertEqual(layout.instructionRow(from: 2, .up), 0)
        XCTAssertNil(layout.instructionRow(from: 0, .up))
    }

    /// Every instruction has a label, the first one too.
    func testEveryInstructionLabelled() throws {
        let layout = ListingLayout(instructions: try labelRows([["_a"], ["_b"]]), showsLabels: true)
        let expected: [ListingLayout.Row?] = [
            .label(instruction: 0),
            .instruction(0),
            .label(instruction: 1),
            .instruction(1),
        ]

        XCTAssertEqual(layout.rowCount, 4)
        XCTAssertEqual((0..<4).map { layout.row(at: $0) }, expected)
        XCTAssertEqual(layout.instructionRow(from: nil, .down), 1)
        XCTAssertEqual(layout.instructionRow(from: 1, .down), 3)
        XCTAssertEqual(layout.instructionRow(from: 3, .up), 1)
        XCTAssertNil(layout.instructionRow(from: 1, .up))
    }

    func testEmptyListing() {
        for showsLabels in [true, false] {
            let layout = ListingLayout(instructions: [], showsLabels: showsLabels)

            XCTAssertEqual(layout, ListingLayout.empty)
            XCTAssertEqual(layout.instructionCount, 0)
            XCTAssertEqual(layout.rowCount, 0)
            XCTAssertEqual(layout.labelLineCount, 0)
            XCTAssertFalse(layout.hasLabelLines)
            XCTAssertNil(layout.row(at: 0))
            XCTAssertNil(layout.row(ofInstruction: 0))
            XCTAssertNil(layout.labelRow(ofInstruction: 0))
            XCTAssertNil(layout.instructionIndex(atRow: 0))
            XCTAssertFalse(layout.isLabelRow(0))
            XCTAssertNil(layout.instructionRow(from: nil, .down))
            XCTAssertNil(layout.instructionRow(from: nil, .up))
            XCTAssertNil(layout.instructionRow(from: 0, .down))
            XCTAssertNil(layout.instructionRow(from: 0, .up))
            XCTAssertEqual(layout.instructionIndexes(inRows: IndexSet(integersIn: 0..<3)), [])
        }
    }

    // MARK: - Arrow keys

    /// Up and Down go to the nearest instruction row. In the sample
    /// table rows 0 and 4 are label lines.
    func testArrowKeysStepOverLabelLines() throws {
        let layout = try sampleLayout()

        XCTAssertEqual(layout.instructionRow(from: 1, .down), 2)
        XCTAssertEqual(layout.instructionRow(from: 2, .down), 3)
        XCTAssertEqual(layout.instructionRow(from: 3, .down), 5, "over the label line in row 4")
        XCTAssertEqual(layout.instructionRow(from: 5, .down), 6)
        XCTAssertNil(layout.instructionRow(from: 6, .down), "the last row of the table")

        XCTAssertEqual(layout.instructionRow(from: 6, .up), 5)
        XCTAssertEqual(layout.instructionRow(from: 5, .up), 3, "over the label line in row 4")
        XCTAssertEqual(layout.instructionRow(from: 2, .up), 1)
        XCTAssertNil(layout.instructionRow(from: 1, .up), "only a label line is above the first instruction")

        // From a label line itself.
        XCTAssertEqual(layout.instructionRow(from: 4, .down), 5)
        XCTAssertEqual(layout.instructionRow(from: 4, .up), 3)
        XCTAssertEqual(layout.instructionRow(from: 0, .down), 1)
        XCTAssertNil(layout.instructionRow(from: 0, .up))

        // Without a selected row Down starts at the top and Up at the end.
        XCTAssertEqual(layout.instructionRow(from: nil, .down), 1)
        XCTAssertEqual(layout.instructionRow(from: nil, .up), 6)

        // A row outside the table counts as its nearest edge.
        XCTAssertEqual(layout.instructionRow(from: -9, .down), 1)
        XCTAssertNil(layout.instructionRow(from: -9, .up))
        XCTAssertEqual(layout.instructionRow(from: 99, .up), 6)
        XCTAssertNil(layout.instructionRow(from: 99, .down))

        // No step ever ends on a label line.
        for row in -1...7 {
            for step in [ListingLayout.Step.up, .down] {
                if let target = layout.instructionRow(from: row, step) {
                    XCTAssertNotNil(layout.instructionIndex(atRow: target), "row \(row)")
                }
            }
        }
    }

    func testArrowKeyCodes() {
        XCTAssertEqual(ListingLayout.Step(keyCode: 125), .down)
        XCTAssertEqual(ListingLayout.Step(keyCode: 126), .up)
        XCTAssertNil(ListingLayout.Step(keyCode: 36), "Return is not a step")
        XCTAssertNil(ListingLayout.Step(keyCode: 123), "Left is not a step")
    }

    // MARK: - Selection

    /// Copy and the row menu take the instructions of the selected
    /// rows. A label line gives none.
    func testSelectedRowsGiveInstructionsOnly() throws {
        let layout = try sampleLayout()

        XCTAssertEqual(layout.instructionIndexes(inRows: IndexSet(integersIn: 0..<7)), [0, 1, 2, 3, 4])
        XCTAssertEqual(layout.instructionIndexes(inRows: IndexSet([5, 4, 2])), [1, 3], "rising order, row 4 is a label line")
        XCTAssertEqual(layout.instructionIndexes(inRows: IndexSet([0, 4])), [], "label lines only")
        XCTAssertEqual(layout.instructionIndexes(inRows: IndexSet([6, 7, 40])), [4], "rows outside the table are left out")
        XCTAssertEqual(layout.instructionIndexes(inRows: IndexSet()), [])

        let hidden = ListingLayout(
            instructions: try labelRows([["_main"], [], [], ["_helper", "_tail"], []]),
            showsLabels: false
        )
        XCTAssertEqual(hidden.instructionIndexes(inRows: IndexSet(integersIn: 0..<7)), [0, 1, 2, 3, 4])
    }

    // MARK: - The store

    /// Filter and Find count instructions. The label lines belong to
    /// the table only.
    @MainActor
    func testFilterAndFindCountInstructionsOnly() async throws {
        let store = WorkbenchStore(client: LabelClient(), loadedImage: labelSampleImage())
        try await store.runDisassembly()

        XCTAssertEqual(store.visibleInstructions.map(\.labels), [["_main"], [], [], ["_helper", "_tail"], []])
        XCTAssertEqual(store.disassembly?.instructionCount, 5)
        XCTAssertEqual(
            ListingLayout(instructions: store.visibleInstructions, showsLabels: store.showsSymbolLabels).rowCount,
            7
        )

        // Filter leaves rows 1 and 3. Row 3 keeps its label line.
        store.instructionFilterText = "mov"
        let filtered = store.visibleInstructions
        XCTAssertEqual(filtered.map(\.address), [0x1000004b4, 0x1000004bc])
        let filteredLayout = ListingLayout(instructions: filtered, showsLabels: true)
        let expected: [ListingLayout.Row?] = [.instruction(0), .label(instruction: 1), .instruction(1)]
        XCTAssertEqual((0..<3).map { filteredLayout.row(at: $0) }, expected)
        XCTAssertEqual(filteredLayout.rowCount, 3)

        // Find marks instructions by their index, whatever the table shows.
        store.instructionSearchMode = .find
        XCTAssertEqual(store.visibleInstructions.count, 5)
        XCTAssertEqual(store.findMatches.rows, [1, 3])
        XCTAssertEqual(store.findStatusText, "1 of 2")
        XCTAssertTrue(store.selectFindMatch(.next))
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000004bc)
        XCTAssertEqual(store.findStatusText, "2 of 2")

        // The table shows the match in row 5, under its label line.
        let layout = ListingLayout(instructions: store.visibleInstructions, showsLabels: true)
        XCTAssertEqual(layout.row(ofInstruction: 3), 5)
        XCTAssertEqual(layout.labelRow(ofInstruction: 3), 4)
    }

    @MainActor
    func testLabelsShowAtFirstAndTheChoicePersists() {
        let (defaults, suiteName) = makeDefaults()
        defer { defaults.removePersistentDomain(forName: suiteName) }

        let first = WorkbenchStore(client: LabelClient(), loadedImage: labelSampleImage(), defaults: defaults)
        XCTAssertTrue(first.showsSymbolLabels, "on until the user turns it off")
        first.toggleSymbolLabels()
        XCTAssertFalse(first.showsSymbolLabels)
        XCTAssertEqual(defaults.object(forKey: ListingLayout.labelsDefaultsKey) as? Bool, false)

        let second = WorkbenchStore(client: LabelClient(), loadedImage: labelSampleImage(), defaults: defaults)
        XCTAssertFalse(second.showsSymbolLabels)
        second.toggleSymbolLabels()
        XCTAssertTrue(second.showsSymbolLabels)

        let third = WorkbenchStore(client: LabelClient(), loadedImage: labelSampleImage(), defaults: defaults)
        XCTAssertTrue(third.showsSymbolLabels)
    }

    /// A stored value that is not a flag counts as nothing stored.
    @MainActor
    func testDamagedChoiceShowsTheLabels() {
        let (defaults, suiteName) = makeDefaults()
        defer { defaults.removePersistentDomain(forName: suiteName) }
        defaults.set("not a flag", forKey: ListingLayout.labelsDefaultsKey)

        let store = WorkbenchStore(client: LabelClient(), loadedImage: labelSampleImage(), defaults: defaults)
        XCTAssertTrue(store.showsSymbolLabels)
    }

    /// A store without a defaults database keeps the choice in memory.
    @MainActor
    func testChoiceWithoutDefaultsStaysInMemory() {
        let store = WorkbenchStore(client: LabelClient(), loadedImage: labelSampleImage())
        XCTAssertTrue(store.showsSymbolLabels)
        store.toggleSymbolLabels()
        XCTAssertFalse(store.showsSymbolLabels)

        let next = WorkbenchStore(client: LabelClient(), loadedImage: labelSampleImage())
        XCTAssertTrue(next.showsSymbolLabels)
    }

    // MARK: - The command

    @MainActor
    func testLabelCommand() {
        let descriptor = DamselCommandRegistry.descriptor(for: .toggleSymbolLabels)
        XCTAssertEqual(descriptor.title, "Show Symbol Labels")
        XCTAssertEqual(descriptor.menuPath, ["View"])
        XCTAssertNil(descriptor.shortcut)
        XCTAssertNil(WorkbenchStore.surfaceMode(for: .toggleSymbolLabels), "it is not a surface")

        // No image is loaded: the command is available like the surfaces.
        let store = WorkbenchStore(client: LabelClient())
        XCTAssertEqual(store.commandAvailability(for: .toggleSymbolLabels), .enabled)
    }

    /// The palette finds the command by its words, and the short test
    /// queries of the other commands do not find it.
    func testLabelCommandInThePalette() {
        let alwaysEnabled: (DamselCommandID) -> DamselCommandAvailability = { _ in .enabled }

        for query in ["label", "labels", "symbol", "symbol labels", "show symbol"] {
            XCTAssertEqual(
                DamselCommandPalette.results(matching: query, availability: alwaysEnabled).map(\.id),
                [.toggleSymbolLabels],
                query
            )
        }
        XCTAssertTrue(
            DamselCommandPalette.results(matching: "toggle", availability: alwaysEnabled)
                .map(\.id)
                .contains(.toggleSymbolLabels)
        )
        let others = [
            "diag", "app show", "copy", "back", "route", "loop", "disassembly",
            "split", "listing", "pseudo", "boo", "bookmark", "mark", "in",
        ]
        for query in others {
            XCTAssertFalse(
                DamselCommandPalette.results(matching: query, availability: alwaysEnabled)
                    .map(\.id)
                    .contains(.toggleSymbolLabels),
                query
            )
        }
    }

    /// Return on the word of the command runs it.
    func testLabelWordRunsTheCommand() {
        let entries = DamselCommandPalette.entries(
            matching: "labels",
            recentRoutes: [],
            sections: [],
            instructions: [],
            analysis: nil,
            basicBlocks: [],
            availability: { _ in .enabled }
        )

        XCTAssertEqual(entries.map(\.id), ["command:view.toggle_symbol_labels"])
        XCTAssertEqual(
            DamselCommandPalette.defaultEntry(matching: "labels", in: entries)?.commandID,
            .toggleSymbolLabels
        )
    }

    // MARK: - Fixtures

    private func makeDefaults() -> (UserDefaults, String) {
        let suiteName = "damsel.tests.listing-labels.\(UUID().uuidString)"
        guard let defaults = UserDefaults(suiteName: suiteName) else {
            preconditionFailure("A test defaults database must open")
        }
        return (defaults, suiteName)
    }

    /// The layout of the sample listing with its label lines shown:
    /// label, 0, 1, 2, label, 3, 4.
    private func sampleLayout() throws -> ListingLayout {
        ListingLayout(
            instructions: try labelRows([["_main"], [], [], ["_helper", "_tail"], []]),
            showsLabels: true
        )
    }

    /// One `nop` row for each entry, four bytes apart from 0x1000004b0,
    /// with the entry as its `labels`. A nil entry leaves the field out.
    private func labelRows(_ labels: [[String]?]) throws -> [InstructionRow] {
        var objects: [String] = []
        for (index, names) in labels.enumerated() {
            let address = 0x1000004b0 + UInt64(index) * 4
            var fields = [
                "\"address\": \(address)",
                "\"opcode\": 3573751839",
                "\"mnemonic\": \"nop\"",
                "\"rendered\": \"nop\"",
                "\"references\": []",
            ]
            if let names {
                let list = names.map { "\"\($0)\"" }.joined(separator: ", ")
                fields.append("\"labels\": [\(list)]")
            }
            objects.append("{" + fields.joined(separator: ", ") + "}")
        }
        let json = "[" + objects.joined(separator: ", ") + "]"
        return try JSONDecoder().decode([InstructionRow].self, from: Data(json.utf8))
    }
}

/// Five rows at 0x1000004b0, 0x1000004b4, 0x1000004b8, 0x1000004bc and
/// 0x1000004c0. Row 0 has the label `_main`, row 3 has `_helper` and
/// `_tail`, row 1 has no `labels` field. `mov` is in rows 1 and 3.
private let labelSampleInstructionsJSON = """
[
  {
    "address": 4294968496, "opcode": 3573751839, "mnemonic": "nop",
    "rendered": "nop", "references": [], "labels": ["_main"]
  },
  {
    "address": 4294968500, "opcode": 2852127712, "mnemonic": "mov",
    "rendered": "mov x0, x1", "references": []
  },
  {
    "address": 4294968504, "opcode": 1476395040, "mnemonic": "ldr",
    "rendered": "ldr x0, 0x100004010",
    "references": [{"type": "data", "target": 4294983696}], "labels": []
  },
  {
    "address": 4294968508, "opcode": 2852324322, "mnemonic": "mov",
    "rendered": "mov x2, x3", "references": [], "labels": ["_helper", "_tail"]
  },
  {
    "address": 4294968512, "opcode": 3596551104, "mnemonic": "ret",
    "rendered": "ret", "references": [], "labels": []
  }
]
"""

private func labelSampleImage() -> ImageUploadResponse {
    ImageUploadResponse(
        imageId: "fixture",
        fileName: "label-sample",
        architecture: "arm64",
        entryPoint: 0x1000004b0,
        sections: [
            SectionSummary(
                name: "__TEXT:__text",
                shortName: "__text",
                segmentName: "__TEXT",
                address: 0x1000004b0,
                size: 256,
                executable: true
            ),
        ],
        defaultSection: "__TEXT:__text"
    )
}

/// Answers every decode with the five sample rows. The payload goes
/// through the real `JSONDecoder`.
private actor LabelClient: WorkbenchAPIClient {
    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        labelSampleImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        let json = """
        {
          "target": "\(payload.target.value)",
          "start_address": 4294968496,
          "end_address": 4294968516,
          "instruction_count": 5,
          "stop_reason": "limit",
          "instructions": \(labelSampleInstructionsJSON)
        }
        """
        return try JSONDecoder().decode(DisassemblyResponse.self, from: Data(json.utf8))
    }
}

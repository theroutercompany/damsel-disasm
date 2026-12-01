import XCTest
@testable import DamselAppCore

/// Palette default row and keyboard selection, graph layout and graph
/// accessibility, shortcut text and shortcut conflicts.
final class PaletteAndGraphTests: XCTestCase {
    // MARK: - Graph layout (MAC-D15)

    /// A loop between two blocks must not push them to the right: the
    /// edge that closes the loop takes no part in the layering.
    func testLoopBetweenTwoBlocksKeepsColumns() {
        let response = loopResponse()
        let placements = CfgLayout.placements(for: response)
        let columns = Dictionary(uniqueKeysWithValues: placements.map { ($0.blockAddress, $0.column) })

        XCTAssertEqual(columns["0xa"], 0, "the entry block stays in the first column")
        XCTAssertEqual(columns["0xb"], 1)
        XCTAssertEqual(columns["0xc"], 2)
        XCTAssertEqual(
            CfgLayout.canvasSize(for: placements).width,
            3 * CfgLayout.blockWidth + 2 * CfgLayout.columnSpacing + 40
        )
    }

    /// A longer loop (A, B, C, back to A) with an exit after it.
    func testLongerLoopKeepsColumns() {
        let response = CfgResponse(
            function: "loop3",
            blocks: [
                block(0, "0xa", targets: ["0xb"]),
                block(1, "0xb", targets: ["0xc"]),
                block(2, "0xc", targets: ["0xa", "0xd"]),
                block(3, "0xd", targets: []),
            ],
            edges: [
                CfgEdge(from: "0xa", to: "0xb", kind: "fallthrough"),
                CfgEdge(from: "0xb", to: "0xc", kind: "fallthrough"),
                CfgEdge(from: "0xc", to: "0xa", kind: "taken"),
                CfgEdge(from: "0xc", to: "0xd", kind: "fallthrough"),
            ]
        )
        let placements = CfgLayout.placements(for: response)

        XCTAssertEqual(placements.map(\.column), [0, 1, 2, 3])
    }

    // MARK: - Shortcut conflicts (MAC-D20)

    /// No command may use a shortcut that macOS takes for itself, because
    /// the command would never fire.
    func testNoCommandUsesAShortcutTheSystemReserves() {
        let reserved: [DamselCommandShortcut] = [
            DamselCommandShortcut("d", modifiers: [.command, .option]),
            DamselCommandShortcut("h"),
            DamselCommandShortcut("h", modifiers: [.command, .option]),
            DamselCommandShortcut("m"),
            DamselCommandShortcut("q"),
            DamselCommandShortcut(" "),
            DamselCommandShortcut("q", modifiers: [.command, .control]),
            DamselCommandShortcut("3", modifiers: [.command, .shift]),
            DamselCommandShortcut("4", modifiers: [.command, .shift]),
            DamselCommandShortcut("5", modifiers: [.command, .shift]),
        ]

        for descriptor in DamselCommandRegistry.all {
            guard let shortcut = descriptor.shortcut else {
                continue
            }
            XCTAssertFalse(
                reserved.contains(shortcut),
                "\(descriptor.title) uses a shortcut that the system reserves"
            )
        }
    }

    // MARK: - Fixtures

    private func block(_ id: Int, _ address: String, terminator: String = "branch", targets: [String]) -> CfgBlock {
        CfgBlock(id: id, address: address, statements: id + 1, terminator: terminator, targets: targets)
    }

    /// A to B, B back to A, B to C.
    private func loopResponse() -> CfgResponse {
        CfgResponse(
            function: "loop",
            blocks: [
                block(0, "0xa", targets: ["0xb"]),
                block(1, "0xb", terminator: "cond_branch", targets: ["0xa", "0xc"]),
                block(2, "0xc", terminator: "return", targets: []),
            ],
            edges: [
                CfgEdge(from: "0xa", to: "0xb", kind: "fallthrough"),
                CfgEdge(from: "0xb", to: "0xa", kind: "taken"),
                CfgEdge(from: "0xb", to: "0xc", kind: "fallthrough"),
            ]
        )
    }
}

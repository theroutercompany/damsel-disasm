import Foundation

/// The rows of the listing table (MAC-F13).
///
/// An instruction at the address of a symbol has a label line above it,
/// so the table has more rows than the listing has instructions. This
/// type maps the rows of the table to the instructions and back. A label
/// line is not an instruction: it cannot be selected, found or copied.
///
/// Building a layout visits every instruction once. Each question
/// about one row takes the same time for any length of the listing.
public struct ListingLayout: Equatable, Sendable {
    /// Where the choice to show the label lines is kept.
    public static let labelsDefaultsKey = "DamselSymbolLabelsInListing"

    /// What one row of the table shows.
    public enum Row: Equatable, Sendable {
        /// The label line above the instruction with this index.
        case label(instruction: Int)
        /// The instruction with this index.
        case instruction(Int)
    }

    /// One step with an arrow key.
    public enum Step: Equatable, Sendable {
        case up
        case down

        /// The step of a key: Down is 125, Up is 126.
        public init?(keyCode: UInt16) {
            switch keyCode {
            case 125:
                self = .down
            case 126:
                self = .up
            default:
                return nil
            }
        }
    }

    /// The layout of a listing without instructions.
    public static let empty = ListingLayout(instructions: [], showsLabels: false)

    /// The number of instructions in the listing.
    public let instructionCount: Int
    /// The table row of each instruction. Empty when the table has no
    /// label line: then the row of an instruction is its index.
    private let instructionRows: [Int]
    /// What each table row shows. Empty when the table has no label line.
    private let rows: [Row]

    /// The layout of `instructions`, the rows the listing shows. With
    /// `showsLabels` off no instruction gets a label line.
    public init(instructions: [InstructionRow], showsLabels: Bool) {
        instructionCount = instructions.count
        guard showsLabels, instructions.contains(where: Self.hasLabel) else {
            self.instructionRows = []
            self.rows = []
            return
        }
        var rowOfInstruction: [Int] = []
        rowOfInstruction.reserveCapacity(instructions.count)
        var shown: [Row] = []
        shown.reserveCapacity(instructions.count)
        for (index, instruction) in instructions.enumerated() {
            if Self.hasLabel(instruction) {
                shown.append(.label(instruction: index))
            }
            rowOfInstruction.append(shown.count)
            shown.append(.instruction(index))
        }
        self.instructionRows = rowOfInstruction
        self.rows = shown
    }

    /// True when the instruction gets a label line: it has a name that
    /// is not blank.
    public static func hasLabel(_ instruction: InstructionRow) -> Bool {
        instruction.labels.contains { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
    }

    /// The text of a label line: the names and a colon, for example
    /// `_main:` or `_main, _start:`. Empty when no name is left after
    /// the blank ones are dropped.
    public static func labelText(for names: [String]) -> String {
        let shown = names
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        guard !shown.isEmpty else {
            return ""
        }
        return shown.joined(separator: ", ") + ":"
    }

    /// True when at least one label line shows.
    public var hasLabelLines: Bool {
        !rows.isEmpty
    }

    /// The number of rows in the table: the instructions and the label
    /// lines.
    public var rowCount: Int {
        rows.isEmpty ? instructionCount : rows.count
    }

    /// The number of label lines in the table.
    public var labelLineCount: Int {
        rowCount - instructionCount
    }

    /// What the table row shows. Nil for a row outside the table.
    public func row(at tableRow: Int) -> Row? {
        guard tableRow >= 0, tableRow < rowCount else {
            return nil
        }
        return rows.isEmpty ? .instruction(tableRow) : rows[tableRow]
    }

    /// The index of the instruction in the table row. Nil for a label
    /// line and for a row outside the table.
    public func instructionIndex(atRow tableRow: Int) -> Int? {
        guard let shown = row(at: tableRow), case .instruction(let index) = shown else {
            return nil
        }
        return index
    }

    /// True when the table row shows a label line.
    public func isLabelRow(_ tableRow: Int) -> Bool {
        guard let shown = row(at: tableRow), case .label = shown else {
            return false
        }
        return true
    }

    /// The table row of the instruction with this index. Nil for an
    /// index outside the listing.
    public func row(ofInstruction index: Int) -> Int? {
        guard index >= 0, index < instructionCount else {
            return nil
        }
        return instructionRows.isEmpty ? index : instructionRows[index]
    }

    /// The table row of the label line of the instruction with this
    /// index. Nil when the instruction has no label line.
    public func labelRow(ofInstruction index: Int) -> Int? {
        // A label line stands directly above its instruction.
        guard let tableRow = row(ofInstruction: index), isLabelRow(tableRow - 1) else {
            return nil
        }
        return tableRow - 1
    }

    /// The nearest instruction row above or below a table row, for the
    /// arrow keys. A label line is stepped over. Without a row, Down
    /// gives the first instruction row and Up the last. Nil when no
    /// instruction row lies in that direction.
    public func instructionRow(from tableRow: Int?, _ step: Step) -> Int? {
        let delta = step == .down ? 1 : -1
        let start: Int
        if let tableRow {
            start = min(max(tableRow, -1), rowCount)
        } else {
            start = step == .down ? -1 : rowCount
        }
        // Two label lines are never next to each other, so this loop
        // ends after two rows at most.
        var candidate = start + delta
        while candidate >= 0, candidate < rowCount {
            if !isLabelRow(candidate) {
                return candidate
            }
            candidate += delta
        }
        return nil
    }

    /// The indexes of the instructions in the table rows, in rising
    /// order. Label lines and rows outside the table are left out.
    public func instructionIndexes(inRows tableRows: IndexSet) -> [Int] {
        tableRows.compactMap { instructionIndex(atRow: $0) }
    }
}

import Foundation

/// What the search field of the instruction listing does with its text.
public enum InstructionSearchMode: String, CaseIterable, Identifiable, Sendable {
    /// Hides the rows that do not match.
    case filter
    /// Keeps every row and marks the rows that match (MAC-F19).
    case find

    public static let defaultsKey = "DamselInstructionSearchMode"

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .filter:
            return "Filter"
        case .find:
            return "Find"
        }
    }
}

public enum FindDirection: Equatable, Sendable {
    case next
    case previous
}

/// The rows of the listing that match the Find text (MAC-F19).
public struct FindMatches: Equatable, Sendable {
    public static let empty = FindMatches(rows: [])

    /// Row numbers in rising order, each one once.
    public let rows: [Int]

    public init(rows: [Int]) {
        self.rows = Array(Set(rows)).sorted()
    }

    /// The rows Filter would keep for `query`. A query without text
    /// marks no row.
    public static func matching(_ query: String, in instructions: [InstructionRow]) -> FindMatches {
        guard !SearchText.tokens(query).isEmpty else {
            return empty
        }
        var rows: [Int] = []
        for (row, instruction) in instructions.enumerated() where InstructionFilter.matches(instruction, query: query) {
            rows.append(row)
        }
        return FindMatches(rows: rows)
    }

    public var count: Int {
        rows.count
    }

    public var isEmpty: Bool {
        rows.isEmpty
    }

    public func contains(_ row: Int) -> Bool {
        position(of: row) != nil
    }

    /// The first match below `row`, or the first match of all when there
    /// is none below or no row is selected.
    public func next(after row: Int?) -> Int? {
        guard let row else {
            return rows.first
        }
        return rows.first(where: { $0 > row }) ?? rows.first
    }

    /// The last match above `row`, or the last match of all when there
    /// is none above or no row is selected.
    public func previous(before row: Int?) -> Int? {
        guard let row else {
            return rows.last
        }
        return rows.last(where: { $0 < row }) ?? rows.last
    }

    /// Where `row` stands among the matches, counted from 1.
    public func position(of row: Int?) -> Int? {
        guard let row else {
            return nil
        }
        var low = 0
        var high = rows.count - 1
        while low <= high {
            let middle = (low + high) / 2
            if rows[middle] == row {
                return middle + 1
            }
            if rows[middle] < row {
                low = middle + 1
            } else {
                high = middle - 1
            }
        }
        return nil
    }

    /// "2 of 5" when the selected row is a match, else the number of
    /// matches.
    public func label(selectedRow: Int?) -> String {
        guard !rows.isEmpty else {
            return "No matches"
        }
        if let position = position(of: selectedRow) {
            return "\(position) of \(rows.count)"
        }
        return rows.count == 1 ? "1 match" : "\(rows.count) matches"
    }
}

import Foundation

/// The function that holds the selected instruction, as far as the data
/// the app has tells (MAC-F08).
public struct SelectionFunction: Equatable, Sendable {
    /// The start address of the function. A follow reload sends it with
    /// the symbol, because two functions can have one name.
    public let start: UInt64
    /// The symbol at the start, nil when the listing names none. The
    /// pseudocode and the graph are loaded by this symbol only, because
    /// the server bounds the code of a symbol at the end of its function
    /// and decodes an address to the end of its section.
    public let symbol: String?

    public init(start: UInt64, symbol: String?) {
        self.start = start
        self.symbol = symbol
    }
}

/// The rules of Follow the Selection (MAC-F08).
enum FollowSelection {
    /// How long the selection rests before the pseudocode and the graph
    /// on screen are loaded for its function, the same wait as the other
    /// fields that ask the server while the user types.
    static let delayNanoseconds: UInt64 = 220_000_000

    /// The function that holds `address`: the one with the greatest known
    /// start at or before it. A start is known from a row with a label, a
    /// block of the analysis that starts a function, the first row of a
    /// symbol listing (`listingSymbol`, see `listingSymbol(of:)`), and
    /// the Functions list of the project. `projectFunctions` must be rows
    /// of the list without a name filter, in address order. Nil when
    /// nothing tells a start.
    static func function(
        holding address: UInt64,
        instructions: [InstructionRow],
        analysis: AnalysisPayload?,
        listingSymbol: String?,
        projectFunctions: [ProjectFunction],
        projectFunctionsHaveMore: Bool
    ) -> SelectionFunction? {
        var starts: [UInt64] = []
        for row in instructions where row.address <= address && name(in: row.labels) != nil {
            starts.append(row.address)
        }
        if let first = instructions.first, name(in: [listingSymbol ?? ""]) != nil {
            starts.append(first.address)
        }
        for block in analysis?.basicBlocks ?? [] where block.functionStart == true {
            if let start = block.startAddress {
                starts.append(start)
            }
        }
        if let holder = ProjectReferenceList.holder(
            of: address,
            in: projectFunctions,
            hasMore: projectFunctionsHaveMore
        ) {
            starts.append(holder.address)
        }
        guard let start = starts.filter({ $0 <= address }).max() else {
            return nil
        }
        return SelectionFunction(
            start: start,
            symbol: symbol(at: start, instructions: instructions, analysis: analysis, listingSymbol: listingSymbol)
        )
    }

    /// The symbol that names the first row of the listing of `request`:
    /// the symbol of a symbol listing that has no From address. With a
    /// From address the server starts the listing there, so its first row
    /// need not be the start of the symbol, nor a row of its function.
    /// Nil for any other listing.
    static func listingSymbol(of request: DisasmAPIRequest?) -> String? {
        guard let request, request.target.kind == .symbol, request.window.from == nil else {
            return nil
        }
        return request.target.value
    }

    /// The symbol the listing knows at `start`: a label of its row, a
    /// symbol name of the block of the analysis that starts there, or
    /// the symbol of a symbol listing that starts there. A name of the
    /// Functions list is not used: it can be a rename.
    static func symbol(
        at start: UInt64,
        instructions: [InstructionRow],
        analysis: AnalysisPayload?,
        listingSymbol: String?
    ) -> String? {
        if let row = instructions.first(where: { $0.address == start }), let label = name(in: row.labels) {
            return label
        }
        for block in analysis?.basicBlocks ?? [] where block.startAddress == start {
            if let symbol = name(in: block.symbolNames) {
                return symbol
            }
        }
        if instructions.first?.address == start {
            return name(in: [listingSymbol ?? ""])
        }
        return nil
    }

    /// The first name that is not blank, without the spaces around it.
    private static func name(in names: [String]) -> String? {
        for name in names {
            let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                return trimmed
            }
        }
        return nil
    }
}

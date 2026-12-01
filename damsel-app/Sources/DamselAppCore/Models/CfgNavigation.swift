import Foundation

/// A move of the selected block of the graph (MAC-F09). The layout puts
/// each layer, the blocks at one depth, in a column, and the columns go
/// from left to right. So Right and Left go along the edges, Down and Up
/// between the blocks of one column.
public enum CfgMove: String, CaseIterable, Sendable {
    /// Right: to a successor.
    case successor
    /// Left: to a predecessor.
    case predecessor
    /// Down: to the block below in the column.
    case nextInLayer
    /// Up: to the block above in the column.
    case previousInLayer
}

/// Moves between the blocks of a graph, on the layout of `CfgLayout`.
/// Testable without a view.
public enum CfgNavigation {
    static let noGraphReason = "Show the graph of a function first."
    static let noBlockReason = "Select a block in the graph first."

    /// Why a move cannot be made from the selected block.
    static func unavailableReason(_ move: CfgMove) -> String {
        switch move {
        case .successor:
            return "The block has no successor."
        case .predecessor:
            return "The block has no predecessor."
        case .nextInLayer:
            return "No block follows in this layer."
        case .previousInLayer:
            return "No block comes before in this layer."
        }
    }

    /// The address of the block a move from `address` goes to, nil when
    /// there is none or the graph has no such block.
    ///
    /// Along the edges the order is fixed: an edge that closes no loop
    /// before one that does, then the nearest layer, then the upper block
    /// of its layer, then the order of the edges in the answer. An edge
    /// from a block to itself goes nowhere. In a layer a move stops at
    /// the first and at the last block.
    public static func neighbour(of address: String, _ move: CfgMove, in response: CfgResponse) -> String? {
        let placements = CfgLayout.placements(for: response)
        // The first placement wins if the server repeats an address.
        var placementByAddress: [String: CfgLayout.Placement] = [:]
        for placement in placements where placementByAddress[placement.blockAddress] == nil {
            placementByAddress[placement.blockAddress] = placement
        }
        guard let current = placementByAddress[address] else {
            return nil
        }

        switch move {
        case .successor, .predecessor:
            let backEdgeIDs = CfgLayout.backEdgeIDs(for: response)
            var bestKey: [Int] = []
            var bestAddress: String?
            for (index, edge) in response.edges.enumerated() {
                let other: String
                if move == .successor {
                    guard edge.from == address else {
                        continue
                    }
                    other = edge.to
                } else {
                    guard edge.to == address else {
                        continue
                    }
                    other = edge.from
                }
                guard other != address, let placement = placementByAddress[other] else {
                    continue
                }
                let key = [
                    backEdgeIDs.contains(edge.id) ? 1 : 0,
                    abs(placement.column - current.column),
                    placement.rowInColumn,
                    index,
                ]
                if bestAddress == nil || key.lexicographicallyPrecedes(bestKey) {
                    bestKey = key
                    bestAddress = other
                }
            }
            return bestAddress
        case .nextInLayer, .previousInLayer:
            let row = move == .nextInLayer ? current.rowInColumn + 1 : current.rowInColumn - 1
            return placements.first { $0.column == current.column && $0.rowInColumn == row }?.blockAddress
        }
    }

    /// The address of the block that holds the instruction at `address`:
    /// the block that starts there, or, when the graph is the graph of
    /// the function that holds the address (`inFunction`), the block with
    /// the greatest start before it. A block has no end in the answer,
    /// so the graph of another function marks only a block that starts
    /// at the address.
    public static func blockAddress(holding address: UInt64, in response: CfgResponse, inFunction: Bool) -> String? {
        var bestStart: UInt64?
        var bestAddress: String?
        for block in response.blocks {
            guard let start = block.numericAddress else {
                continue
            }
            if start == address {
                return block.address
            }
            guard inFunction, start < address else {
                continue
            }
            if let known = bestStart, known >= start {
                continue
            }
            bestStart = start
            bestAddress = block.address
        }
        return bestAddress
    }
}

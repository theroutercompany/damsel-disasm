import Foundation

/// One decompiled pseudocode line with its source addresses (plan
/// feature 20b: the pseudocode pane's data).
public struct PseudocodeLine: Decodable, Equatable, Sendable, Identifiable {
    public var text: String
    public var addresses: [String]

    public var id: String { "\(addresses.first ?? "na")-\(text)" }

    /// The first source address, formatted for display (`0x…`), when
    /// present.
    public var addressLabel: String? { addresses.first }
}

public struct PseudocodeResponse: Decodable, Equatable, Sendable {
    public var function: String
    public var unknownCount: Int
    public var lines: [PseudocodeLine]
}

/// One control-flow graph block (plan feature 20c: the graph canvas's
/// data).
public struct CfgBlock: Decodable, Equatable, Sendable, Identifiable {
    public var id: Int
    public var address: String
    public var statements: Int
    public var terminator: String
    public var targets: [String]

    /// The numeric vmaddr, parsed from the hex string.
    public var numericAddress: UInt64? {
        UInt64(address.stripHexPrefix, radix: 16)
    }
}

public struct CfgEdge: Decodable, Equatable, Sendable, Identifiable {
    public var from: String
    public var to: String
    public var kind: String

    public var id: String { "\(from)->\(to)" }
}

public struct CfgResponse: Decodable, Equatable, Sendable {
    public var function: String
    public var blocks: [CfgBlock]
    public var edges: [CfgEdge]
}

/// One 16-byte hex row (plan feature 20b: the hex view's data).
public struct HexRow: Decodable, Equatable, Sendable, Identifiable {
    public var address: String
    public var hex: [String]
    public var ascii: String

    public var id: String { address }

    /// The hex pairs joined with single spaces: `ff 83 00 d1 …`.
    public var hexText: String { hex.joined(separator: " ") }

    /// The numeric vmaddr, parsed from the hex string.
    public var numericAddress: UInt64? {
        UInt64(address.stripHexPrefix, radix: 16)
    }
}

/// The hex route's answer. The server sends the bytes once, in base64
/// (`data`), starting at `address`; the 16-byte rows are built here. An
/// answer that carries `rows` itself (the earlier form) decodes too.
public struct HexResponse: Decodable, Equatable, Sendable {
    public var address: String
    public var section: String
    public var length: Int
    public var rows: [HexRow]
}

extension HexResponse {
    private enum CodingKeys: String, CodingKey {
        case address, section, length, rows, data
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        let address = try container.decode(String.self, forKey: .address)
        let section = try container.decode(String.self, forKey: .section)
        let length = try container.decode(Int.self, forKey: .length)
        let rows: [HexRow]
        if let encoded = try container.decodeIfPresent(String.self, forKey: .data) {
            guard let bytes = Data(base64Encoded: encoded) else {
                throw DecodingError.dataCorruptedError(
                    forKey: .data,
                    in: container,
                    debugDescription: "hex data is not base64"
                )
            }
            rows = HexRow.rows(from: [UInt8](bytes), at: address)
        } else {
            rows = try container.decode([HexRow].self, forKey: .rows)
        }
        self.init(address: address, section: section, length: length, rows: rows)
    }
}

extension HexRow {
    /// Rows of 16 bytes for `bytes` starting at the hex address `start`.
    /// No rows when `start` is not a hex address.
    static func rows(from bytes: [UInt8], at start: String) -> [HexRow] {
        guard let base = UInt64(start.stripHexPrefix, radix: 16) else {
            return []
        }
        var rows: [HexRow] = []
        var offset = 0
        while offset < bytes.count {
            let chunk = bytes[offset..<min(offset + 16, bytes.count)]
            let hex = chunk.map { byte -> String in
                let digits = String(byte, radix: 16)
                return byte < 0x10 ? "0" + digits : digits
            }
            let ascii = chunk.map { byte -> Character in
                (0x20...0x7e).contains(byte) ? Character(UnicodeScalar(byte)) : "."
            }
            rows.append(
                HexRow(
                    address: "0x" + String(base &+ UInt64(offset), radix: 16),
                    hex: hex,
                    ascii: String(ascii)
                )
            )
            offset += 16
        }
        return rows
    }
}

extension String {
    /// `"0x1000"` → `"1000"` (pass-through when the prefix is absent).
    var stripHexPrefix: Substring {
        hasPrefix("0x") ? dropFirst(2) : Substring(self)
    }
}

/// Pure layout math for the CFG canvas: assign each block a column by
/// its depth from the entry (longest path), spacing fixed. Edges that
/// close a loop take no part in the depth. Testable without a server.
public enum CfgLayout {
    public struct Placement: Equatable, Sendable {
        public var blockAddress: String
        public var column: Int
        public var rowInColumn: Int
    }

    public static let blockWidth: CGFloat = 190
    public static let blockHeight: CGFloat = 74
    public static let columnSpacing: CGFloat = 90
    public static let rowSpacing: CGFloat = 26

    /// Longest-path layering: the entry block is column 0; every other
    /// block sits one column past the deepest predecessor. Edges that
    /// close a loop are left out (MAC-D15), so a loop does not push its
    /// blocks to the right. Ties break by block order for determinism.
    public static func placements(for response: CfgResponse) -> [Placement] {
        let walk = depthFirstWalk(of: response)
        var depth: [String: Int] = [:]
        // Without the loop-closing edges the graph has no cycle, and the
        // reverse finish order lists every block before its successors.
        for address in walk.finishOrder.reversed() {
            let fromDepth = depth[address, default: 0]
            for edge in walk.outgoing[address] ?? [] where !walk.backEdgeIDs.contains(edge.id) {
                depth[edge.to] = max(depth[edge.to, default: 0], fromDepth + 1)
            }
        }

        var perColumn: [Int: Int] = [:]
        return response.blocks.map { block -> Placement in
            let column = depth[block.address] ?? 0
            let row = perColumn[column, default: 0]
            perColumn[column] = row + 1
            return Placement(blockAddress: block.address, column: column, rowInColumn: row)
        }
    }

    /// The ids of the edges that close a loop: an edge to a block that
    /// the depth-first walk from the entry block has entered and not yet
    /// left. An edge from a block to itself is one of them, and so is
    /// every edge to the entry block, which stays in the first column.
    public static func backEdgeIDs(for response: CfgResponse) -> Set<String> {
        depthFirstWalk(of: response).backEdgeIDs
    }

    private struct Walk {
        var outgoing: [String: [CfgEdge]] = [:]
        var finishOrder: [String] = []
        var backEdgeIDs: Set<String> = []
    }

    /// Walks the graph depth first, from the entry block and then from
    /// every block not reached yet, in block order. It uses its own
    /// stack, so a long chain of blocks cannot overflow the call stack.
    private static func depthFirstWalk(of response: CfgResponse) -> Walk {
        let known = Set(response.blocks.map(\.address))
        var walk = Walk()
        for edge in response.edges where known.contains(edge.from) && known.contains(edge.to) {
            walk.outgoing[edge.from, default: []].append(edge)
        }

        let entry = response.blocks.first?.address
        var entered: Set<String> = []
        var finished: Set<String> = []
        for root in response.blocks.map(\.address) where !entered.contains(root) {
            entered.insert(root)
            // Each frame is a block and the index of its next edge.
            var stack: [(address: String, next: Int)] = [(address: root, next: 0)]
            while let frame = stack.last {
                let edges = walk.outgoing[frame.address] ?? []
                guard frame.next < edges.count else {
                    finished.insert(frame.address)
                    walk.finishOrder.append(frame.address)
                    stack.removeLast()
                    continue
                }
                stack[stack.count - 1].next += 1
                let edge = edges[frame.next]
                if !entered.contains(edge.to) {
                    entered.insert(edge.to)
                    stack.append((address: edge.to, next: 0))
                } else if !finished.contains(edge.to) || edge.to == entry {
                    walk.backEdgeIDs.insert(edge.id)
                }
            }
        }
        return walk
    }

    /// The canvas size needed for a placement set.
    public static func canvasSize(for placements: [Placement]) -> CGSize {
        let maxColumn = placements.map(\.column).max() ?? 0
        let rowsPerColumn = Dictionary(grouping: placements, by: \.column)
            .mapValues(\.count)
        let maxRows = rowsPerColumn.values.max() ?? 1
        return CGSize(
            width: CGFloat(maxColumn + 1) * blockWidth + CGFloat(maxColumn) * columnSpacing + 40,
            height: CGFloat(maxRows) * blockHeight + CGFloat(maxRows - 1) * rowSpacing + 40
        )
    }

    /// The top-left point for a placement (origin padding 20).
    public static func origin(for placement: Placement) -> CGPoint {
        CGPoint(
            x: 20 + CGFloat(placement.column) * (blockWidth + columnSpacing),
            y: 20 + CGFloat(placement.rowInColumn) * (blockHeight + rowSpacing)
        )
    }
}

/// Spoken summaries for the graph (MAC-D18).
public enum CfgAccessibility {
    /// For example "Block 0x1000, 2 statements, ends in cond branch,
    /// successors 0x1000 (loop), 0x1008".
    public static func label(for block: CfgBlock, in response: CfgResponse) -> String {
        label(for: block, edges: response.edges, backEdgeIDs: CfgLayout.backEdgeIDs(for: response))
    }

    /// The same summary with the loop-closing edges already known, for a
    /// caller that summarises every block of one graph.
    public static func label(for block: CfgBlock, edges: [CfgEdge], backEdgeIDs: Set<String>) -> String {
        var successors: [String] = []
        for edge in edges where edge.from == block.address {
            let text = backEdgeIDs.contains(edge.id) ? "\(edge.to) (loop)" : edge.to
            if !successors.contains(text) {
                successors.append(text)
            }
        }
        if successors.isEmpty {
            // A target that is not the start of a drawn block has no edge.
            successors = block.targets
        }
        let statements = block.statements == 1 ? "1 statement" : "\(block.statements) statements"
        let terminator = block.terminator.replacingOccurrences(of: "_", with: " ")
        let successorText: String
        switch successors.count {
        case 0:
            successorText = "no successors"
        case 1:
            successorText = "successor \(successors[0])"
        default:
            successorText = "successors \(successors.joined(separator: ", "))"
        }
        return "Block \(block.address), \(statements), ends in \(terminator), \(successorText)"
    }
}

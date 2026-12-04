import Foundation

/// The Calls panel of an open project (issue 402): the callers and the
/// callees of the function that holds the selected instruction. A
/// function can have very many of either, so the panel asks the server
/// for one page at a time, in address order, and asks for the next page
/// on request.
enum ProjectCallList {
    /// How many edges one request adds to a list.
    static let pageSize = 200

    /// How long the selection rests before the panel follows it to
    /// another function.
    static let syncDelayNanoseconds: UInt64 = 120_000_000

    static let needsProjectReason =
        "Open an analysed project first. Calls are read from a project."
    static let noFunctionText = "Select an instruction inside a function to list its calls."
    static let noServerMessage = "The Damsel server is not running."
    static let loadingText = "Loading calls..."

    /// The request for the first page of one direction of the function
    /// that starts at `function`, or for the page after `after`.
    static func query(
        function: UInt64,
        direction: CallDirection,
        after: UInt64? = nil,
        pageSize: Int = ProjectCallList.pageSize
    ) -> ProjectCallsQuery {
        ProjectCallsQuery(function: function, direction: direction, after: after, limit: pageSize)
    }

    /// The edges of `answer` that come after `last`, each address once,
    /// so a page never repeats a row of the list.
    static func page(_ answer: [ProjectCallEdge], after last: UInt64?) -> [ProjectCallEdge] {
        var edges: [ProjectCallEdge] = []
        var previous = last
        for edge in answer {
            if let listed = previous, edge.address <= listed {
                continue
            }
            edges.append(edge)
            previous = edge.address
        }
        return edges
    }

    /// The direction a command lists, nil for any other command.
    static func direction(for commandID: DamselCommandID) -> CallDirection? {
        CallDirection(command: commandID)
    }

    /// The name of a function, or `address` when it has none.
    static func displayName(name: String?, address: String) -> String {
        guard let name, !name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            return address
        }
        return name
    }

    /// The first line of a row: the name of the function, or its
    /// address.
    static func rowTitle(for edge: ProjectCallEdge, address: String) -> String {
        displayName(name: edge.name, address: address)
    }

    /// The second line of a row: the address and the number of calls.
    /// A row that has no name has its address in the first line already.
    static func rowDetail(for edge: ProjectCallEdge, address: String) -> String {
        let calls = callsText(edge.calls)
        if displayName(name: edge.name, address: address) == address {
            return calls
        }
        return "\(address) · \(calls)"
    }

    static func callsText(_ count: Int) -> String {
        "\(count) \(count == 1 ? "call" : "calls")"
    }

    private static func noun(_ direction: CallDirection, count: Int) -> String {
        switch direction {
        case .callers:
            return count == 1 ? "caller" : "callers"
        case .callees:
            return count == 1 ? "callee" : "callees"
        }
    }

    /// The count beside the list: how many functions there are, and how
    /// many of them are loaded while the list is not complete. Empty
    /// before the first answer.
    static func countText(loaded: Int, total: Int?, direction: CallDirection) -> String {
        guard let total else {
            return ""
        }
        if loaded < total {
            return "\(loaded) of \(total) \(noun(direction, count: total))"
        }
        return "\(total) \(noun(direction, count: total))"
    }

    /// The line for the call sites that have no function at the other
    /// end, nil when there are none.
    static func unresolvedText(_ count: Int, direction: CallDirection) -> String? {
        guard count > 0 else {
            return nil
        }
        switch direction {
        case .callers:
            return "\(callsText(count)) from code in no known function"
        case .callees:
            return "\(callsText(count)) through a register or to no known function"
        }
    }

    /// The line the list shows below its rows or in their place, nil
    /// when the rows say it all.
    static func statusText(
        hasProject: Bool,
        hasFunction: Bool,
        load: ProjectCallsLoad,
        rowsShown: Int,
        direction: CallDirection
    ) -> String? {
        guard hasProject else {
            return needsProjectReason
        }
        guard hasFunction else {
            return noFunctionText
        }
        switch load {
        case .idle, .loading:
            return rowsShown == 0 ? loadingText : nil
        case let .failed(message):
            return message
        case .loaded:
            guard rowsShown == 0 else {
                return nil
            }
            return "No \(direction.rawValue)."
        }
    }
}

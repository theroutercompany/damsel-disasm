import Foundation

/// The Function section of the Inspector (issue 518): what the summary
/// route says about the function that holds the selected instruction.
/// The section asks once per function, after the selection rests.
enum FunctionSummaryList {
    /// How long the selection rests before the section follows it to
    /// another function.
    static let syncDelayNanoseconds: UInt64 = 120_000_000

    /// How many imports, strings or problems the section lists. A
    /// function can use very many of them.
    static let rowLimit = 50

    static let noFunctionText = "Select an instruction inside a function to see its summary."
    static let noServerMessage = "The Damsel server is not running."
    static let loadingText = "Loading function summary..."

    /// The range a `bound` payload (`0xA-0xB|stop=..`) covers, the end
    /// exclusive. Nil for no bound, a payload that is no range, or a range
    /// that ends before it starts.
    static func range(of bound: String?) -> Range<UInt64>? {
        guard let bound else {
            return nil
        }
        let range = bound.split(separator: "|", maxSplits: 1, omittingEmptySubsequences: false)[0]
        let parts = range.split(separator: "-", omittingEmptySubsequences: false)
        guard parts.count == 2,
              let start = WireUInt64.parse(String(parts[0])),
              let end = WireUInt64.parse(String(parts[1])),
              start <= end
        else {
            return nil
        }
        return start..<end
    }

    /// The size of the function in bytes, nil without a bound.
    static func size(of bound: String?) -> UInt64? {
        range(of: bound).map { $0.upperBound - $0.lowerBound }
    }

    /// The reason the bound stops at, for example `ret`. Nil when the
    /// payload names none.
    static func stopReason(of bound: String?) -> String? {
        guard let bound, let marker = bound.range(of: "|stop=") else {
            return nil
        }
        let reason = String(bound[marker.upperBound...])
        return reason.isEmpty ? nil : reason
    }

    static func sizeText(_ size: UInt64) -> String {
        "\(size) \(size == 1 ? "byte" : "bytes")"
    }

    /// The references out of the function by kind, in the order of the kind names, for
    /// example `2 call · 1 data`. Nil when there are none.
    static func callTotalsText(_ calls: [ProjectFunctionCallSite]) -> String? {
        guard !calls.isEmpty else {
            return nil
        }
        var counts: [String: Int] = [:]
        for call in calls {
            counts[call.kind, default: 0] += 1
        }
        return counts.keys.sorted()
            .map { "\(counts[$0] ?? 0) \($0)" }
            .joined(separator: " · ")
    }

    static func unresolvedCount(_ calls: [ProjectFunctionCallSite]) -> Int {
        calls.filter(\.unresolved).count
    }

    /// The line for the references that have no known target, nil when
    /// there are none.
    static func unresolvedText(_ count: Int) -> String? {
        guard count > 0 else {
            return nil
        }
        return count == 1 ? "1 reference has no known target" : "\(count) references have no known target"
    }

    /// The address of a string object id (`string:0x..`), nil for any
    /// other text.
    static func stringAddress(of id: String) -> UInt64? {
        guard id.hasPrefix("string:") else {
            return nil
        }
        return WireUInt64.parse(String(id.dropFirst("string:".count)))
    }

    /// The first `rowLimit` values, and how many were left out.
    static func limited<T>(_ values: [T]) -> (shown: [T], hidden: Int) {
        (Array(values.prefix(rowLimit)), max(0, values.count - rowLimit))
    }

    static func moreText(hidden: Int) -> String? {
        hidden > 0 ? "\(hidden) more" : nil
    }

    /// The load that shows for the function of the selection: the state
    /// of another function is still loading, and no function has none.
    static func load(of state: ProjectFunctionSummaryState, selection: UInt64?) -> ProjectFunctionSummaryLoad {
        guard let selection else {
            return .idle
        }
        return state.function == selection ? state.load : .loading
    }

    /// The line the section shows in place of the summary, nil when the
    /// summary shows.
    static func statusText(hasFunction: Bool, load: ProjectFunctionSummaryLoad) -> String? {
        guard hasFunction else {
            return noFunctionText
        }
        switch load {
        case .idle, .loading:
            return loadingText
        case let .failed(message):
            return message
        case .loaded:
            return nil
        }
    }
}

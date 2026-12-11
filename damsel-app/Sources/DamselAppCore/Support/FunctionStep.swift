import Foundation

/// Next Function and Previous Function (MAC-F30): the target a step goes
/// to, read from the answer of the functions route in its address window
/// form. The window starts at the function that holds its first address
/// and goes on in address order, so one request tells either neighbour.
enum FunctionStep {
    /// How many functions the windows ask for, one request after the
    /// other. The window of a step starts with the function that holds
    /// the address, which a function that several sources list repeats.
    /// A longer window is asked only when a shorter one was filled by
    /// functions that are not after the address.
    static let nextWindowLimits = [4, 32, 256]

    static let needsProjectReason = "Open an analysed project first. Functions are read from a project."
    static let noListingReason = "Decode a listing first."
    static let noNextMessage = "No function starts after the selected instruction."
    static let noPreviousMessage = "No function starts before the selected instruction."

    /// The function that starts after `address` and nearest to it, nil
    /// when `answer` has none.
    static func next(after address: UInt64, in answer: [ProjectFunction]) -> ProjectFunction? {
        answer.filter { $0.address > address }.min { $0.address < $1.address }
    }

    /// The function that starts before `address` and nearest to it, nil
    /// when `answer` has none. From inside a function that is the
    /// function itself.
    static func previous(before address: UInt64, in answer: [ProjectFunction]) -> ProjectFunction? {
        answer.filter { $0.address < address }.max { $0.address < $1.address }
    }

    /// Asks `fetch` for the neighbour of `address` in `direction`. Next
    /// asks the window that starts at `address`. Previous asks the
    /// window that starts at the address before it, whose first function
    /// is the one that holds that address, the nearest that starts
    /// before `address`. A failed request is thrown.
    static func find(
        _ direction: FindDirection,
        from address: UInt64,
        fetch: (ProjectFunctionsQuery) async throws -> [ProjectFunction]
    ) async throws -> ProjectFunction? {
        switch direction {
        case .next:
            guard address < UInt64.max else {
                return nil
            }
            for limit in nextWindowLimits {
                let answer = try await fetch(ProjectFunctionsQuery(from: address, limit: limit))
                if let function = next(after: address, in: answer) {
                    return function
                }
                if answer.count < limit {
                    return nil
                }
            }
            return nil
        case .previous:
            guard address > 0 else {
                return nil
            }
            let answer = try await fetch(ProjectFunctionsQuery(from: address - 1, limit: 1))
            return previous(before: address, in: answer)
        }
    }

    /// The name the window shows for the function that starts at
    /// `start`: its name in the Functions list, which is the current
    /// name after a rename, else the symbol the listing knows, else `sub_`
    /// and the start address.
    static func displayName(start: UInt64, listedName: String?, symbol: String?) -> String {
        for name in [listedName, symbol] {
            if let trimmed = name?.trimmingCharacters(in: .whitespacesAndNewlines), !trimmed.isEmpty {
                return trimmed
            }
        }
        return "sub_" + String(start, radix: 16)
    }
}

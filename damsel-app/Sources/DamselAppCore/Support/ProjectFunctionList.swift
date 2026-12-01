import Foundation

/// The Functions list of an open project. A project can have hundreds of
/// thousands of functions, so the list never holds them all. It asks the
/// server for one page at a time, and the server applies the filter.
enum ProjectFunctionList {
    /// How many functions one request adds to the list.
    static let pageSize = 200

    /// One answer of the server as the list takes it.
    struct Page: Equatable, Sendable {
        /// The functions to add to the list, in address order.
        var functions: [ProjectFunction]
        /// True when the server may have more functions after these.
        var hasMore: Bool
    }

    /// What the list says while it has no rows.
    static func emptyListText(for load: ProjectFunctionsLoad) -> String {
        switch load {
        case .loading:
            return "Loading functions..."
        case .loaded:
            return "No matching functions"
        case .failed:
            return "Could not load the functions"
        }
    }

    /// The request for the first page of `filter`, or for the page after
    /// the function that starts at `last`.
    ///
    /// A filter that is a hex address (`0x...`) asks for the function
    /// that holds the address and the functions after it. Any other text
    /// asks for the functions whose name contains it.
    static func query(
        filter: String,
        after last: UInt64? = nil,
        pageSize: Int = ProjectFunctionList.pageSize
    ) -> ProjectFunctionsQuery {
        let text = filter.trimmingCharacters(in: .whitespacesAndNewlines)
        var query = ProjectFunctionsQuery(limit: pageSize)
        if text.lowercased().hasPrefix("0x"), let address = AddressValue(text: text) {
            query.from = address.rawValue
        } else if !text.isEmpty {
            query.name = text
        }
        if let last {
            // The server starts a window at the function that holds its
            // first address. That is the last function of the list, so
            // the answer repeats it: one row more than a page.
            query.from = last == UInt64.max ? last : last + 1
            query.limit = pageSize + 1
        }
        return query
    }

    /// The functions of `answer` that come after `last`, each address
    /// once. The server had more to give when it filled the limit of
    /// `query`.
    static func page(
        from answer: [ProjectFunction],
        for query: ProjectFunctionsQuery,
        after last: UInt64? = nil
    ) -> Page {
        var functions: [ProjectFunction] = []
        var previous = last
        for function in answer {
            if let listed = previous, function.address <= listed {
                continue
            }
            functions.append(function)
            previous = function.address
        }
        return Page(functions: functions, hasMore: answer.count >= query.limit)
    }
}

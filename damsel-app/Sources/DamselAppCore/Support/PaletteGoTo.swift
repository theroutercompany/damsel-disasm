import Foundation

/// The palette text that the resolve route is asked for (issue 432).
public struct DamselGoToQuery: Equatable, Sendable {
    /// The text sent as `expr`: the query without the spaces around it,
    /// and without the `@` of a palette address.
    public let expression: String
    /// True when the text is a base and a `+` or `-` or a space and an
    /// offset.
    public let hasOffset: Bool
}

/// The answer of the resolve route for one palette text, as a palette
/// row: where the text goes, or why it goes nowhere.
public struct DamselGoToPaletteResult: Equatable, Identifiable, Sendable {
    public enum Outcome: Equatable, Sendable {
        /// The server resolved the text.
        case found(ProjectResolution)
        /// The server refused the text, with this message.
        case refused(String)
    }

    public let expression: String
    public let outcome: Outcome

    public var id: String {
        expression
    }

    public var title: String {
        switch outcome {
        case .found(let resolution):
            return "Go to \(DamselFormat.address(resolution.address))"
        case .refused:
            return "Go to \(expression)"
        }
    }

    /// For a found address, the function with the offset, then the
    /// section. For a refusal, the message of the server.
    public var subtitle: String {
        switch outcome {
        case .found(let resolution):
            var parts: [String] = []
            if let function = resolution.function {
                let name = function.rename ?? function.name ?? DamselFormat.address(function.address)
                parts.append("\(name)+\(AddressValue(function.offset).displayString)")
            }
            if let section = resolution.section {
                parts.append(section)
            }
            return parts.isEmpty ? "No function or section" : parts.joined(separator: " · ")
        case .refused(let message):
            return message
        }
    }

    /// Where the row goes, nil for a refusal.
    public var address: UInt64? {
        if case .found(let resolution) = outcome {
            return resolution.address
        }
        return nil
    }
}

/// The answer that the palette lists for one text of one project.
struct PaletteGoToAnswer: Equatable, Sendable {
    let projectId: String
    let expression: String
    let outcome: DamselGoToPaletteResult.Outcome
}

public extension DamselCommandPalette {
    /// The most bytes of an expression the resolve route reads.
    static let goToExpressionByteLimit = 1024

    /// What the palette asks the resolve route for the typed text. Nil
    /// when it asks nothing: for fewer than two characters, a typed
    /// address without an offset, a bare decimal number, a typed route,
    /// a query with a palette prefix such as `:bm`, and a text over the
    /// limit of the route.
    static func goToQuery(_ query: String) -> DamselGoToQuery? {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.hasPrefix(":"),
              addressResult(matching: trimmed) == nil,
              workbenchRouteResult(matching: trimmed) == nil
        else {
            return nil
        }
        var expression = trimmed
        // `@0x1000+4`: the `@` marks a palette address, and the server
        // does not know it.
        if trimmed.hasPrefix("@") {
            let rest = String(trimmed.dropFirst()).trimmingCharacters(in: .whitespacesAndNewlines)
            if let first = rest.first, first.isASCII, first.isNumber {
                expression = rest
            }
        }
        guard expression.count >= 2, expression.utf8.count <= goToExpressionByteLimit else {
            return nil
        }
        let hasOffset = hasGoToOffset(expression)
        // The route reads digits alone, or digits after digits, as an
        // address, and answers for any mapped one. The palette takes an
        // address only as `@..` or `0x..`, so a bare number stays a
        // search for a block or an instruction.
        if !hasOffset, expression.allSatisfy({ $0.isASCII && ($0.isNumber || $0 == " ") }) {
            return nil
        }
        return DamselGoToQuery(expression: expression, hasOffset: hasOffset)
    }

    /// True when the text ends in a number after a base and a `+` or `-`,
    /// or after white space. The route reads white space before a number
    /// as `+`, so `main 4` is `main+4`.
    private static func hasGoToOffset(_ text: String) -> Bool {
        operatorOffset(text) ?? spaceOffset(text)
    }

    /// Whether the last `+` or `-` makes an offset: nil when the text has
    /// no operator that can. Only the last operator counts: a name can
    /// hold `+`, `-` and spaces, as `-[Foo bar]` and `operator+` do. The
    /// first character is never the operator. Text after the operator that
    /// is no number leaves the answer to the white space (`a-b 4`).
    private static func operatorOffset(_ text: String) -> Bool? {
        var index = text.endIndex
        while index > text.startIndex {
            index = text.index(before: index)
            guard index > text.startIndex else {
                return nil
            }
            guard text[index] == "+" || text[index] == "-" else {
                continue
            }
            let offset = text[text.index(after: index)...].trimmingCharacters(in: .whitespaces)
            let base = text[..<index].trimmingCharacters(in: .whitespaces)
            guard !base.isEmpty, let first = offset.first else {
                return false
            }
            guard first.isASCII, first.isNumber else {
                return nil
            }
            // `0x` alone is a number that is still being typed.
            return offset.lowercased() != "0x"
        }
        return nil
    }

    /// True when the text ends in white space and a number, after a base
    /// that is not digits and spaces alone (`12 4` is two numbers).
    private static func spaceOffset(_ text: String) -> Bool {
        guard let space = text.lastIndex(where: \.isWhitespace) else {
            return false
        }
        let offset = text[text.index(after: space)...]
        let base = text[..<space].trimmingCharacters(in: .whitespacesAndNewlines)
        guard !base.isEmpty,
              let first = offset.first,
              first.isASCII, first.isNumber,
              offset.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber) }),
              offset.lowercased() != "0x"
        else {
            return false
        }
        return !base.allSatisfy { $0.isASCII && ($0.isNumber || $0 == " ") }
    }
}

import Foundation

/// A symbol of the binary as a palette row (MAC-F02). The server lists
/// the symbols that contain the typed text.
public struct DamselSymbolPaletteResult: Equatable, Identifiable, Sendable {
    public let name: String

    public var id: String {
        name
    }

    public var title: String {
        name
    }

    public var subtitle: String {
        "Symbol · decode \(name)"
    }
}

public extension DamselCommandPalette {
    /// The most symbols the palette asks for and lists: the most the
    /// symbols route answers.
    static let symbolLimit = 50

    /// The pause in the typing before the palette asks for symbols.
    static let symbolSearchDelayNanoseconds: UInt64 = 200_000_000

    /// The text the palette asks the symbols route for: the query
    /// without the spaces around it. Nil when the palette asks nothing:
    /// for fewer than two characters, a typed address or route, and a
    /// query with a palette prefix such as `:bm`.
    static func symbolSearchText(_ query: String) -> String? {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.count >= 2,
              !trimmed.hasPrefix(":"),
              addressResult(matching: trimmed) == nil,
              workbenchRouteResult(matching: trimmed) == nil
        else {
            return nil
        }
        return trimmed
    }

    /// The symbols that contain the query, best match first: the exact
    /// name, then the names that start with the query, then the names
    /// that contain it, a shorter name first within each. Case does not
    /// count, as on the server. A name is listed once.
    static func symbolResults(
        matching query: String,
        symbols: [String],
        limit: Int = DamselCommandPalette.symbolLimit
    ) -> [DamselSymbolPaletteResult] {
        guard let text = symbolSearchText(query) else {
            return []
        }
        let needle = text.lowercased()
        var seen = Set<String>()
        var ranked: [(rank: Int, name: String)] = []
        for name in symbols {
            guard !seen.contains(name) else {
                continue
            }
            seen.insert(name)
            let lowered = name.lowercased()
            let rank: Int
            if lowered == needle {
                rank = 0
            } else if lowered.hasPrefix(needle) {
                rank = 1
            } else if lowered.contains(needle) {
                rank = 2
            } else {
                continue
            }
            ranked.append((rank: rank, name: name))
        }
        let sorted = ranked.sorted { lhs, rhs in
            if lhs.rank != rhs.rank {
                return lhs.rank < rhs.rank
            }
            if lhs.name.count != rhs.name.count {
                return lhs.name.count < rhs.name.count
            }
            return lhs.name < rhs.name
        }
        return sorted
            .prefix(max(limit, 0))
            .map { DamselSymbolPaletteResult(name: $0.name) }
    }
}

/// The symbols the server answered for one palette text of one binary.
struct PaletteSymbolAnswer: Equatable, Sendable {
    let imageId: String
    let text: String
    let names: [String]
}

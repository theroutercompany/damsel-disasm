import Foundation

/// The text of the listing's Comment column (MAC-F15): the annotations
/// the server sends with a row, in a short form.
public enum InstructionComment {
    public static func text(for row: InstructionRow) -> String {
        var parts: [String] = []
        for annotation in row.annotations {
            let part = text(for: annotation)
            if !part.isEmpty, !parts.contains(part) {
                parts.append(part)
            }
        }
        return parts.joined(separator: "; ")
    }

    static func text(for annotation: JSONValue) -> String {
        guard case let .object(fields) = annotation else {
            return annotation.compactDescription
        }
        let name = string(fields["name"])
        switch string(fields["type"]) {
        case "symbol", "target_symbol":
            if let name {
                return name
            }
        case "import":
            if let name {
                return string(fields["dylib"]).map { "\(name) (\($0))" } ?? name
            }
        case "indirect_control_flow":
            if let kind = string(fields["kind"]) {
                return string(fields["via"]).map { "\(kind) via \($0)" } ?? kind
            }
        case "note":
            if let note = string(fields["value"]) {
                return note
            }
        default:
            break
        }
        if let name {
            return name
        }
        if let kind = string(fields["kind"]), let value = fields["value"] {
            return "\(kind): \(string(value) ?? value.compactDescription)"
        }
        // The other kinds (relocation, jump table and binding evidence)
        // carry many fields. The Inspector shows them in full.
        if let type = string(fields["type"]) {
            return type.replacingOccurrences(of: "_", with: " ")
        }
        return annotation.compactDescription
    }

    private static func string(_ value: JSONValue?) -> String? {
        if case let .string(text)? = value, !text.isEmpty {
            return text
        }
        return nil
    }
}

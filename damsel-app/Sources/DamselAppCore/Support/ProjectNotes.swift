import Foundation

/// The renames and the comments of the functions of an open project
/// (MAC-F14): the annotations answer of the server by function, and the
/// text the app sends. The server keeps them in the project, so the web
/// page and the command line see the same ones.
enum ProjectNotes {
    /// Who the server writes annotations as when `DAMSEL_ACTOR` is not
    /// set.
    static let defaultActor = "ui"
    static let actorVariable = "DAMSEL_ACTOR"

    /// What the banner says when Undo found nothing to take back.
    static let nothingToUndoMessage = "Nothing to undo."
    /// What the banner says when no function starts at or before an
    /// address.
    static let noFunctionMessage = "The project knows no function at the selected instruction."

    /// The actor of a server that runs in `environment`, by the rule of
    /// the server: `DAMSEL_ACTOR` when it is set and not empty, else
    /// `ui`. The server the app starts gets the environment of the app.
    static func serverActor(in environment: [String: String]) -> String {
        guard let name = environment[actorVariable], !name.isEmpty else {
            return defaultActor
        }
        return name
    }

    /// The renames and the comments by the start address of their
    /// function. The server lists one rename for a function at most. A
    /// tag is left out, and so is an entry that is not on a function
    /// address.
    static func index(_ annotations: [ProjectAnnotation]) -> [UInt64: ProjectFunctionNotes] {
        var notes: [UInt64: ProjectFunctionNotes] = [:]
        for annotation in annotations {
            guard annotation.object.hasPrefix("function:"), let address = annotation.address else {
                continue
            }
            switch ProjectAnnotationKind(rawValue: annotation.kind) {
            case .rename?:
                notes[address, default: ProjectFunctionNotes()].rename = annotation.value
            case .comment?:
                notes[address, default: ProjectFunctionNotes()].comments.append(annotation)
            case .tag?, nil:
                break
            }
        }
        return notes
    }

    /// A name as the app sends it: one line, without white space around
    /// it, and each run of white space as one space. The server refuses
    /// a value with white space around it.
    static func cleanName(_ text: String) -> String {
        text.split(whereSeparator: \.isWhitespace).joined(separator: " ")
    }

    /// A comment as the app sends it: without white space around it. Its
    /// line breaks stay.
    static func cleanComment(_ text: String) -> String {
        text.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// How a prompt calls a function: its name, or `sub_` and its start
    /// address for a function without a name.
    static func displayName(of function: ProjectFunction) -> String {
        function.name ?? "sub_" + String(function.address, radix: 16)
    }
}

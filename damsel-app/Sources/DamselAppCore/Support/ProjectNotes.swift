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

    /// What the Edit Comment dialog says under its title. The dialog
    /// edits the comments of the actor of the server only. When the
    /// function has comments of other actors too, the text says that
    /// those stay.
    static func commentPromptText(for function: ProjectFunction, othersWrote: Bool) -> String {
        let text = "Type the comment of \(displayName(of: function)) at "
            + "\(DamselFormat.address(function.address)). An empty text removes the comment."
        guard othersWrote else {
            return text
        }
        return text + " This function also has comments that others wrote. Those stay as they are: "
            + "only your own comments are edited here."
    }

    // MARK: - The status line after Undo and Redo

    /// How many characters of a value the status line shows.
    static let statusValueLimit = 48

    /// A value in quotes on one line for the status line: each run of
    /// white space as one space, and only the start of a long value.
    static func statusValue(_ value: String) -> String {
        let line = cleanName(value)
        guard line.count > statusValueLimit else {
            return "\"\(line)\""
        }
        return "\"\(line.prefix(statusValueLimit))...\""
    }

    /// Where an annotation is, for the status line: `at` and its
    /// address, or `on` and its object when the object is no address.
    static func statusPlace(address: UInt64?, object: String) -> String {
        guard let address else {
            return "on \(object)"
        }
        return "at \(DamselFormat.address(address))"
    }

    /// One annotation for the status line: its kind, its value and
    /// where it is, for example `rename "parse_args" at 0x100000460`.
    /// This is also the text for a tag, which the app does not show
    /// anywhere else.
    static func statusText(of annotation: ProjectAnnotation) -> String {
        "\(annotation.kind) \(statusValue(annotation.value)) "
            + statusPlace(address: annotation.address, object: annotation.object)
    }

    /// The status line after Undo took back a comment edit. `text` is
    /// the text the edit added, nil for an edit that only removed, and
    /// `restored` are the texts that are back.
    static func commentUndoStatus(address: UInt64, tookBack text: String?, restored: [String]) -> String {
        let place = statusPlace(address: address, object: "")
        let back = statusValue(restored.joined(separator: " "))
        guard let text else {
            return "Undid the removal of comment \(back) \(place)"
        }
        return "Undid comment \(statusValue(text)) \(place) and put back \(back)"
    }

    /// The status line after Redo made `text` the comment again. An
    /// empty text removed the comment.
    static func commentRedoStatus(address: UInt64, text: String) -> String {
        let place = statusPlace(address: address, object: "")
        guard !text.isEmpty else {
            return "Redid the removal of the comment \(place)"
        }
        return "Redid comment \(statusValue(text)) \(place)"
    }
}

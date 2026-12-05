import Foundation

/// The answer of `GET /api/session`: what the server was started with.
/// `project` is nil for a server that was started without a project.
public struct SessionResponse: Decodable, Equatable, Sendable {
    public let project: ProjectSession?
}

/// The analysed project a server is bound to. `id` is the full path of
/// the project directory, and it names the project on the project
/// routes. `image` has the shape of an upload answer: its image id works
/// on the image routes without an upload.
public struct ProjectSession: Decodable, Equatable, Sendable {
    public let id: String
    public let name: String
    public let sources: [ProjectSource]
    public let image: ImageUploadResponse
}

/// One analysed source of a project, for example its Mach-O image.
public struct ProjectSource: Decodable, Equatable, Identifiable, Sendable {
    public let id: Int
    public let kind: String
    public let label: String?
}

/// One function of a project, as `GET /api/projects/{id}/functions`
/// lists it. A function that no symbol names has no name.
public struct ProjectFunction: Decodable, Equatable, Identifiable, Sendable {
    public var id: UInt64 { address }

    public let address: UInt64
    public let name: String?
}

public struct ProjectFunctionsResponse: Decodable, Equatable, Sendable {
    public let functions: [ProjectFunction]
}

/// How far the first page of the Functions list is.
public enum ProjectFunctionsLoad: Equatable, Sendable {
    /// The server was asked and has not answered yet.
    case loading
    /// The list shows the answer of the server.
    case loaded
    /// The server could not be asked, or it refused.
    case failed
}

/// What the functions route is asked for. The server lists functions in
/// address order and stops after `limit` of them.
public struct ProjectFunctionsQuery: Equatable, Sendable {
    /// Only the functions whose name contains this text. The server
    /// compares the text as it is, so upper and lower case differ, and a
    /// function without a name never matches.
    public var name: String?
    /// Only the function that holds this address and the functions that
    /// start after it.
    public var from: UInt64?
    public var limit: Int

    public init(name: String? = nil, from: UInt64? = nil, limit: Int) {
        self.name = name
        self.from = from
        self.limit = limit
    }
}

/// The function that holds an address, in the answer of
/// `GET /api/projects/{id}/resolve`. `name` is the symbol table's name and
/// `rename` the project's rename, each null when there is none. `offset`
/// is the distance of the address from `address`, the start of the
/// function.
public struct ProjectResolveFunction: Decodable, Equatable, Sendable {
    public let address: UInt64
    public let name: String?
    public let rename: String?
    public let offset: UInt64
}

/// The answer of `GET /api/projects/{id}/resolve?expr=<expression>`: the
/// address the expression stands for, and where it is. `function`,
/// `segment` and `section` are null where the address is in none.
public struct ProjectResolution: Decodable, Equatable, Sendable {
    public let address: UInt64
    public let function: ProjectResolveFunction?
    public let segment: String?
    public let section: String?
}

/// One reference of a project, as `GET /api/projects/{id}/xrefs` lists
/// it. `from` is the address of the instruction that refers, an exact
/// hex string on the wire. `kind` is the kind of the reference, for
/// example `call`, `branch` or `data`. `to` names what it refers to, for
/// example `function:0x100000460`.
public struct ProjectXref: Decodable, Equatable, Sendable {
    public let from: UInt64
    public let kind: String
    public let to: String
}

/// The answer of `GET /api/projects/{id}/xrefs?to=<address>`: the
/// references to that address and how many they are.
public struct ProjectXrefsResponse: Decodable, Equatable, Sendable {
    public let xrefs: [ProjectXref]
    public let count: Int
}

/// The kinds of annotation the server stores, by the text of `kind` on
/// the annotation routes. The app writes renames and comments.
public enum ProjectAnnotationKind: String, Sendable {
    case rename
    case comment
    case tag
}

/// One rename, comment or tag of a project, as the annotation routes
/// answer it. `object` names what it is on, for example
/// `function:0x1000004b8`. `address` is the address of that object as an
/// exact hex string, null for an object that is no address. `actor` is who
/// wrote it.
public struct ProjectAnnotation: Decodable, Equatable, Sendable {
    public let object: String
    public let address: UInt64?
    public let kind: String
    public let value: String
    public let actor: String
}

/// The answer of `GET /api/projects/{id}/annotations`.
public struct ProjectAnnotationsResponse: Decodable, Equatable, Sendable {
    public let count: Int
    public let annotations: [ProjectAnnotation]
}

/// The answer of `POST /api/projects/{id}/annotations`: what was stored
/// and the number of its row in the audit log.
public struct ProjectAnnotationAddResponse: Decodable, Equatable, Sendable {
    public let annotation: ProjectAnnotation
    public let eventSeq: Int64
}

/// The answer of `POST /api/projects/{id}/annotations/undo`: what was
/// taken back, null when this actor has nothing to undo.
public struct ProjectAnnotationUndoResponse: Decodable, Equatable, Sendable {
    public let annotation: ProjectAnnotation?
}

/// The answer of `DELETE /api/projects/{id}/annotations`.
struct ProjectAnnotationRemoveResponse: Decodable, Equatable, Sendable {
    let removed: Bool
}

/// The body of a request to add or to remove one annotation. `function`
/// is `0x` and the hex start address of the function, or its current
/// name.
public struct ProjectAnnotationRequest: Encodable, Equatable, Sendable {
    public let function: String
    public let kind: String
    public let value: String

    public init(function: String, kind: String, value: String) {
        self.function = function
        self.kind = kind
        self.value = value
    }

    /// The request for the function that starts at `address`.
    public init(address: UInt64, kind: ProjectAnnotationKind, value: String) {
        self.init(function: AddressValue(address).requestString, kind: kind.rawValue, value: value)
    }
}

/// What a project says about one function: the name a rename gave it,
/// and its comments in the order of the annotations answer.
public struct ProjectFunctionNotes: Equatable, Sendable {
    public var rename: String?
    public var comments: [ProjectAnnotation]

    public init(rename: String? = nil, comments: [ProjectAnnotation] = []) {
        self.rename = rename
        self.comments = comments
    }

    /// The comments as one text, one comment after the other, nil
    /// without a comment.
    public var commentText: String? {
        comments.isEmpty ? nil : comments.map(\.value).joined(separator: "\n")
    }

    /// The texts of the comments that the actor `writer` wrote.
    public func comments(by writer: String) -> [String] {
        comments.filter { $0.actor == writer }.map(\.value)
    }
}

/// One entry of the Redo stack of the annotations: what Redo does again
/// after Undo took it back.
public enum ProjectAnnotationRedo: Equatable, Sendable {
    /// Adds the annotation again that the undo of the server took back.
    case add(ProjectAnnotation)
    /// Makes `text` the comment of the function that starts at `address`
    /// again, after Undo took back a comment edit that replaced or
    /// removed comments. An empty text removes the comment.
    case setComment(address: UInt64, text: String)
}

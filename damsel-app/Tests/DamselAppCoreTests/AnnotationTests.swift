import Foundation
import XCTest
@testable import DamselAppCore

/// Renames and comments of the functions of an open project (MAC-F14):
/// the answers of the annotation routes, the requests of the client, the
/// store flow against a stand-in server that keeps annotations as the
/// real one does, Undo and Redo, and the commands.
final class AnnotationTests: XCTestCase {
    private static let header: UInt64 = 0x100000000
    private static let helper: UInt64 = 0x100000460
    private static let unnamed: UInt64 = 0x1000004a0
    private static let main: UInt64 = 0x1000004b8

    private static let needsProject =
        "Open an analysed project first. Renames and comments are kept in a project."
    private static let refusedValue =
        "invalid_args: `value` must be 1 to 4096 bytes of visible text with no white space around it; "
        + "a rename may not start with 0x"

    override func tearDown() {
        NoteURLProtocol.handler = nil
        super.tearDown()
    }

    // MARK: - Answers of the server

    func testAnnotationsAnswer() throws {
        let answer = try JSONDecoder().decode(ProjectAnnotationsResponse.self, from: Data(noteListJSON.utf8))

        XCTAssertEqual(answer.count, 4)
        XCTAssertEqual(
            answer.annotations,
            [
                ProjectAnnotation(
                    object: "function:0x100000460",
                    address: Self.helper,
                    kind: "comment",
                    value: "checks the license\nthen returns",
                    actor: "cli"
                ),
                ProjectAnnotation(
                    object: "function:0x1000004b8",
                    address: Self.main,
                    kind: "rename",
                    value: "entry",
                    actor: "ui"
                ),
                ProjectAnnotation(
                    object: "function:0x1000004b8",
                    address: Self.main,
                    kind: "tag",
                    value: "reviewed",
                    actor: "ui"
                ),
                // An object that is no address has none.
                ProjectAnnotation(
                    object: "symbol:_main",
                    address: nil,
                    kind: "comment",
                    value: "not on an address",
                    actor: "ui"
                ),
            ]
        )

        let empty = try JSONDecoder().decode(
            ProjectAnnotationsResponse.self,
            from: Data(#"{"annotations":[],"count":0}"#.utf8)
        )
        XCTAssertEqual(empty.annotations, [])

        // An address above 2^53 arrives as an exact hex string.
        let high = try JSONDecoder().decode(
            ProjectAnnotationsResponse.self,
            from: Data(
                (#"{"count":1,"annotations":[{"object":"function:0xfffffff007004000","#
                    + #""address":"0xfffffff007004000","kind":"rename","value":"_start","actor":"ui"}]}"#).utf8
            )
        )
        XCTAssertEqual(high.annotations.map(\.address), [0xffff_fff0_0700_4000])
    }

    func testAddAnswer() throws {
        let answer = try JSONDecoder().decode(ProjectAnnotationAddResponse.self, from: Data(noteAddJSON.utf8))

        XCTAssertEqual(answer.annotation, note(Self.main, .rename, "entry"))
        XCTAssertEqual(answer.annotation.object, "function:0x1000004b8")
        XCTAssertEqual(answer.eventSeq, 7)
    }

    func testUndoAnswers() throws {
        let undone = try JSONDecoder().decode(ProjectAnnotationUndoResponse.self, from: Data(noteUndoJSON.utf8))
        XCTAssertEqual(undone.annotation, note(Self.main, .comment, "parses the arguments | first"))

        // Nothing to undo.
        let nothing = try JSONDecoder().decode(
            ProjectAnnotationUndoResponse.self,
            from: Data(#"{"annotation":null}"#.utf8)
        )
        XCTAssertNil(nothing.annotation)
    }

    func testRemoveAnswer() throws {
        let answer = try JSONDecoder().decode(
            ProjectAnnotationRemoveResponse.self,
            from: Data(#"{"removed":true}"#.utf8)
        )

        XCTAssertEqual(answer, ProjectAnnotationRemoveResponse(removed: true))
    }

    func testRequestBodyNamesTheFunctionByItsAddress() throws {
        let request = ProjectAnnotationRequest(address: Self.main, kind: .rename, value: "entry")

        XCTAssertEqual(request, ProjectAnnotationRequest(function: "0x1000004b8", kind: "rename", value: "entry"))
        let body = try JSONSerialization.jsonObject(with: JSONEncoder().encode(request)) as? [String: String]
        XCTAssertEqual(body, ["function": "0x1000004b8", "kind": "rename", "value": "entry"])
        XCTAssertEqual(
            ProjectAnnotationRequest(address: 0xffff_fff0_0700_4000, kind: .comment, value: "x").function,
            "0xfffffff007004000"
        )
        XCTAssertEqual(ProjectAnnotationKind.rename.rawValue, "rename")
        XCTAssertEqual(ProjectAnnotationKind.comment.rawValue, "comment")
        XCTAssertEqual(ProjectAnnotationKind.tag.rawValue, "tag")
        XCTAssertNil(ProjectAnnotationKind(rawValue: "note"))
    }

    // MARK: - Annotations by function

    func testIndexKeepsRenamesAndCommentsByFunction() throws {
        let listed = try JSONDecoder().decode(ProjectAnnotationsResponse.self, from: Data(noteListJSON.utf8))
        let second = note(Self.helper, .comment, "second", by: "ui")
        // An address that is not the address of a function object.
        let block = ProjectAnnotation(
            object: "block:0x100000464",
            address: 0x100000464,
            kind: "comment",
            value: "not a function",
            actor: "ui"
        )

        let notes = ProjectNotes.index(listed.annotations + [second, block])

        XCTAssertEqual(Set(notes.keys), [Self.helper, Self.main], "no tag, no other object")
        XCTAssertEqual(notes[Self.main], ProjectFunctionNotes(rename: "entry", comments: []))
        XCTAssertNil(notes[Self.main]?.commentText)
        XCTAssertNil(notes[Self.helper]?.rename)
        XCTAssertEqual(notes[Self.helper]?.comments, [listed.annotations[0], second])
        XCTAssertEqual(notes[Self.helper]?.commentText, "checks the license\nthen returns\nsecond")
        XCTAssertEqual(notes[Self.helper]?.comments(by: "ui"), ["second"])
        XCTAssertEqual(notes[Self.helper]?.comments(by: "cli"), ["checks the license\nthen returns"])
        XCTAssertEqual(notes[Self.helper]?.comments(by: "nobody"), [])
        XCTAssertEqual(ProjectNotes.index([]), [:])
    }

    func testTextIsCleanedBeforeItIsSent() {
        // The server refuses a value with white space around it, and a
        // name is one line.
        XCTAssertEqual(ProjectNotes.cleanName("  parse   args \n"), "parse args")
        XCTAssertEqual(ProjectNotes.cleanName("-[Foo bar:]"), "-[Foo bar:]")
        XCTAssertEqual(ProjectNotes.cleanName(" \n\t"), "")
        XCTAssertEqual(ProjectNotes.cleanComment("  first line\n  second line \n\n"), "first line\n  second line")
        XCTAssertEqual(ProjectNotes.cleanComment(" \n"), "")

        XCTAssertEqual(
            ProjectNotes.displayName(of: ProjectFunction(address: Self.main, name: "_main")),
            "_main"
        )
        XCTAssertEqual(
            ProjectNotes.displayName(of: ProjectFunction(address: Self.unnamed, name: nil)),
            "sub_1000004a0"
        )
    }

    func testActorFollowsTheRuleOfTheServer() {
        XCTAssertEqual(ProjectNotes.defaultActor, "ui")
        XCTAssertEqual(ProjectNotes.serverActor(in: [:]), "ui")
        XCTAssertEqual(ProjectNotes.serverActor(in: ["DAMSEL_ACTOR": ""]), "ui")
        XCTAssertEqual(ProjectNotes.serverActor(in: ["DAMSEL_ACTOR": "alice"]), "alice")
    }

    // MARK: - Requests of the client

    func testAnnotationsPathKeepsTheProjectIdInOneSegment() throws {
        XCTAssertEqual(
            try DamselAPIClient.projectAnnotationsPath(projectId: noteProjectPath),
            "api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel/annotations"
        )
        XCTAssertEqual(
            try DamselAPIClient.projectAnnotationsPath(projectId: noteProjectPath, undo: true),
            "api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel/annotations/undo"
        )
        XCTAssertEqual(
            try DamselAPIClient.projectAnnotationsPath(projectId: "/work/my project/a+b.damsel"),
            "api/projects/%2Fwork%2Fmy%20project%2Fa%2Bb.damsel/annotations"
        )
        XCTAssertThrowsError(try DamselAPIClient.projectAnnotationsPath(projectId: "")) { error in
            XCTAssertEqual(error as? DamselClientError, .invalidURL("project id"))
        }
    }

    func testClientSendsTheFourAnnotationRequests() async throws {
        var captured: [CapturedNoteRequest] = []
        NoteURLProtocol.handler = { request in
            let url = try XCTUnwrap(request.url)
            let method = request.httpMethod ?? "missing method"
            captured.append(
                CapturedNoteRequest(
                    method: method,
                    url: url.absoluteString,
                    token: request.value(forHTTPHeaderField: "X-Damsel-Token"),
                    contentType: request.value(forHTTPHeaderField: "Content-Type"),
                    body: noteBody(of: request)
                )
            )
            let body: String
            if method == "GET" {
                body = noteListJSON
            } else if method == "DELETE" {
                body = #"{"removed":true}"#
            } else if url.absoluteString.hasSuffix("/annotations/undo") {
                body = noteUndoJSON
            } else {
                body = noteAddJSON
            }
            let response = HTTPURLResponse(
                url: url,
                statusCode: 200,
                httpVersion: nil,
                headerFields: ["Content-Type": "application/json"]
            )
            return (try XCTUnwrap(response), Data(body.utf8))
        }
        let printedLine = "UI available at http://127.0.0.1:31337/#token=0a1b2c3d\n"
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(DamselServerProcess.parseReadyURL(from: printedLine)),
            session: Self.stubbedSession()
        )
        let rename = ProjectAnnotationRequest(address: Self.main, kind: .rename, value: "entry")
        let comment = ProjectAnnotationRequest(address: Self.main, kind: .comment, value: "two\nlines")

        let listed = try await client.projectAnnotations(projectId: noteProjectPath)
        let added = try await client.addProjectAnnotation(projectId: noteProjectPath, request: rename)
        try await client.removeProjectAnnotation(projectId: noteProjectPath, request: comment)
        let undone = try await client.undoProjectAnnotation(projectId: noteProjectPath)

        XCTAssertEqual(listed.count, 4)
        XCTAssertEqual(listed.first?.actor, "cli")
        XCTAssertEqual(added, note(Self.main, .rename, "entry"))
        XCTAssertEqual(undone, note(Self.main, .comment, "parses the arguments | first"))

        let route = "http://127.0.0.1:31337/api/projects/%2Fdamsel-tests%2Fprojects%2Fsample.damsel/annotations"
        XCTAssertEqual(captured.map(\.method), ["GET", "POST", "DELETE", "POST"])
        XCTAssertEqual(captured.map(\.url), [route, route, route, route + "/undo"])
        for request in captured {
            XCTAssertEqual(request.token, "0a1b2c3d", request.method)
        }
        guard captured.count == 4 else {
            return
        }
        // The list and the undo have no body.
        XCTAssertEqual(captured[0].body ?? Data(), Data())
        XCTAssertEqual(captured[3].body ?? Data(), Data())
        // An add and a remove send the same JSON body.
        XCTAssertEqual(captured[1].contentType, "application/json; charset=utf-8")
        XCTAssertEqual(captured[2].contentType, "application/json; charset=utf-8")
        XCTAssertEqual(
            try captured[1].jsonBody(),
            ["function": "0x1000004b8", "kind": "rename", "value": "entry"]
        )
        XCTAssertEqual(
            try captured[2].jsonBody(),
            ["function": "0x1000004b8", "kind": "comment", "value": "two\nlines"]
        )
    }

    func testClientReportsARefusedAnnotation() async throws {
        var status = 400
        var answerJSON = noteRefusedValueJSON
        NoteURLProtocol.handler = { request in
            let response = HTTPURLResponse(
                url: try XCTUnwrap(request.url),
                statusCode: status,
                httpVersion: nil,
                headerFields: ["Content-Type": "application/json"]
            )
            return (try XCTUnwrap(response), Data(answerJSON.utf8))
        }
        let client = DamselAPIClient(
            baseURL: try XCTUnwrap(URL(string: "http://127.0.0.1:31337/")),
            session: Self.stubbedSession()
        )

        do {
            _ = try await client.addProjectAnnotation(
                projectId: noteProjectPath,
                request: ProjectAnnotationRequest(address: Self.main, kind: .rename, value: "0x100000460")
            )
            XCTFail("A refused add must throw.")
        } catch let error as DamselClientError {
            guard case let .httpStatus(code, answer) = error else {
                return XCTFail("unexpected error \(error)")
            }
            XCTAssertEqual(code, 400)
            XCTAssertEqual(answer?.code, "invalid_args")
            XCTAssertEqual(error.localizedDescription, Self.refusedValue)
        }

        // The actor of the server wrote no such annotation.
        status = 404
        answerJSON = noteNotFoundJSON
        do {
            try await client.removeProjectAnnotation(
                projectId: noteProjectPath,
                request: ProjectAnnotationRequest(address: Self.main, kind: .comment, value: "gone")
            )
            XCTFail("A refused remove must throw.")
        } catch let error as DamselClientError {
            guard case let .httpStatus(code, answer) = error else {
                return XCTFail("unexpected error \(error)")
            }
            XCTAssertEqual(code, 404)
            XCTAssertEqual(answer?.code, "annotation_not_found")
            XCTAssertEqual(answer?.message, "this actor wrote no such annotation")
        }
    }

    // MARK: - Opening a project

    @MainActor
    func testOpenProjectReadsTheAnnotations() async throws {
        let servers = NoteServers()
        let fromCommandLine = note(Self.helper, .comment, "from the command line", by: "cli")
        servers.seeds[noteProjectPath] = [
            fromCommandLine,
            note(Self.main, .rename, "entry"),
            note(Self.main, .tag, "reviewed"),
        ]

        let (store, client) = try await openedStore(servers)

        let lists = await client.listRequests
        XCTAssertEqual(lists, 1)
        XCTAssertEqual(
            store.projectAnnotations,
            [
                Self.helper: ProjectFunctionNotes(rename: nil, comments: [fromCommandLine]),
                Self.main: ProjectFunctionNotes(rename: "entry", comments: []),
            ]
        )
        XCTAssertEqual(store.projectAnnotations[Self.helper]?.commentText, "from the command line")
        // A rename is the name of the function on the functions route.
        XCTAssertEqual(store.projectFunctions.map(\.name), ["__mh_execute_header", "_helper", nil, "entry"])
        XCTAssertEqual(store.annotationRedoStack, [])
        XCTAssertNil(store.bannerMessage)
    }

    // MARK: - Rename

    @MainActor
    func testRenameShowsInTheRowOfTheFunction() async throws {
        let servers = NoteServers()
        let (store, client) = try await openedStore(servers)
        XCTAssertEqual(store.projectFunctions.map(\.name), ["__mh_execute_header", "_helper", nil, "_main"])

        let renamed = await store.renameFunction(Self.helper, to: "  parse   args ")

        XCTAssertTrue(renamed)
        let adds = await client.adds
        XCTAssertEqual(
            adds,
            [ProjectAnnotationRequest(function: "0x100000460", kind: "rename", value: "parse args")]
        )
        XCTAssertEqual(store.projectFunctions.map(\.name), ["__mh_execute_header", "parse args", nil, "_main"])
        XCTAssertEqual(
            store.projectFunctions.map(\.address),
            [Self.header, Self.helper, Self.unnamed, Self.main]
        )
        XCTAssertEqual(store.projectAnnotations[Self.helper]?.rename, "parse args")
        XCTAssertNil(store.bannerMessage)
        // The row was asked for alone.
        var functionRequests = await client.functionRequests
        XCTAssertEqual(
            functionRequests,
            [ProjectFunctionsQuery(limit: 200), ProjectFunctionsQuery(from: Self.helper, limit: 1)]
        )

        // A function without a name gets one, and a new rename takes the
        // place of the one before.
        let named = await store.renameFunction(Self.unnamed, to: "cleanup")
        let again = await store.renameFunction(Self.helper, to: "parse_arguments")
        XCTAssertTrue(named)
        XCTAssertTrue(again)
        XCTAssertEqual(
            store.projectFunctions.map(\.name),
            ["__mh_execute_header", "parse_arguments", "cleanup", "_main"]
        )
        XCTAssertEqual(store.projectAnnotations[Self.helper]?.rename, "parse_arguments")
        XCTAssertEqual(store.projectAnnotations[Self.unnamed]?.rename, "cleanup")

        // Nothing is sent for a name without text.
        let empty = await store.renameFunction(Self.main, to: "  \n")
        XCTAssertFalse(empty)
        let allAdds = await client.adds
        XCTAssertEqual(allAdds.count, 3)
        functionRequests = await client.functionRequests
        XCTAssertEqual(functionRequests.count, 4)
    }

    /// A rename changes one row. The pages of the list and its filter
    /// stay as they are.
    @MainActor
    func testRenameKeepsThePagesOfTheList() async throws {
        let address: (Int) -> UInt64 = { 0x100000000 + UInt64($0) * 0x10 }
        let servers = NoteServers(functions: manyNoteFunctions(450))
        let (store, client) = try await openedStore(servers)
        XCTAssertEqual(store.projectFunctions.count, 200)
        XCTAssertTrue(store.projectFunctionsHaveMore)

        let renamed = await store.renameFunction(address(5), to: "five")

        XCTAssertTrue(renamed)
        XCTAssertEqual(store.projectFunctions.count, 200)
        XCTAssertEqual(store.projectFunctions.map(\.address), (0..<200).map(address))
        XCTAssertEqual(store.projectFunctions[5].name, "five")
        XCTAssertEqual(store.projectFunctions[4].name, "_fn4")
        XCTAssertEqual(store.projectFunctions[6].name, "_fn6")
        XCTAssertTrue(store.projectFunctionsHaveMore)
        XCTAssertEqual(store.projectFunctionsLoad, .loaded)

        // A function that the list does not show needs no row.
        let requestsBefore = await client.functionRequests
        let unlisted = await store.renameFunction(address(300), to: "three_hundred")
        let requestsAfter = await client.functionRequests
        XCTAssertTrue(unlisted)
        XCTAssertEqual(requestsAfter, requestsBefore)
        XCTAssertEqual(store.projectAnnotations[address(300)]?.rename, "three_hundred")
        XCTAssertEqual(store.projectFunctions.count, 200)

        // The next page is the page after the last row, with the names
        // the server has now.
        await store.loadMoreProjectFunctions()
        XCTAssertEqual(store.projectFunctions.map(\.address), (0..<400).map(address))
        XCTAssertEqual(store.projectFunctions[5].name, "five")
        XCTAssertEqual(store.projectFunctions[300].name, "three_hundred")
        XCTAssertTrue(store.projectFunctionsHaveMore)
    }

    // MARK: - Comments

    @MainActor
    func testCommentIsAddedChangedAndRemoved() async throws {
        let servers = NoteServers()
        let (store, client) = try await openedStore(servers)
        XCTAssertEqual(store.editableComment(of: Self.helper), "")

        // Add.
        let added = await store.setComment("  checks the license \n", on: Self.helper)
        XCTAssertTrue(added)
        var adds = await client.adds
        var removes = await client.removes
        XCTAssertEqual(
            adds,
            [ProjectAnnotationRequest(function: "0x100000460", kind: "comment", value: "checks the license")]
        )
        XCTAssertEqual(removes, [])
        XCTAssertEqual(store.projectAnnotations[Self.helper]?.commentText, "checks the license")
        XCTAssertEqual(store.editableComment(of: Self.helper), "checks the license")

        // Change: the server keeps every comment that is added, so the
        // new text is added and the old one is removed after it.
        let changed = await store.setComment("returns 0 for a good license\nand 1 otherwise", on: Self.helper)
        XCTAssertTrue(changed)
        removes = await client.removes
        XCTAssertEqual(
            removes,
            [ProjectAnnotationRequest(function: "0x100000460", kind: "comment", value: "checks the license")]
        )
        var writes = await client.writes
        XCTAssertEqual(
            writes,
            [
                "add comment checks the license",
                "add comment returns 0 for a good license\nand 1 otherwise",
                "remove comment checks the license",
            ]
        )
        XCTAssertEqual(
            store.projectAnnotations[Self.helper]?.comments.map(\.value),
            ["returns 0 for a good license\nand 1 otherwise"]
        )
        XCTAssertEqual(
            store.editableComment(of: Self.helper),
            "returns 0 for a good license\nand 1 otherwise"
        )

        // The same text again changes nothing and sends nothing.
        let same = await store.setComment("returns 0 for a good license\nand 1 otherwise ", on: Self.helper)
        XCTAssertFalse(same)
        writes = await client.writes
        XCTAssertEqual(writes.count, 3)

        // An empty text removes the comment.
        let removed = await store.setComment("  ", on: Self.helper)
        XCTAssertTrue(removed)
        adds = await client.adds
        removes = await client.removes
        XCTAssertEqual(adds.count, 2)
        XCTAssertEqual(removes.count, 2)
        XCTAssertEqual(removes.last?.value, "returns 0 for a good license\nand 1 otherwise")
        XCTAssertNil(store.projectAnnotations[Self.helper])
        XCTAssertEqual(store.editableComment(of: Self.helper), "")

        // A function without a comment has none to remove.
        let nothing = await store.setComment("", on: Self.helper)
        XCTAssertFalse(nothing)
        writes = await client.writes
        XCTAssertEqual(writes.count, 4)
        XCTAssertNil(store.bannerMessage)

        // A comment is no name: the rows are not asked for again.
        let functionRequests = await client.functionRequests
        XCTAssertEqual(functionRequests, [ProjectFunctionsQuery(limit: 200)])
        XCTAssertEqual(store.projectFunctions.map(\.name), ["__mh_execute_header", "_helper", nil, "_main"])
    }

    /// The server removes only what its own actor wrote, so the comment
    /// of another actor stays beside the comment of the app.
    @MainActor
    func testCommentOfAnotherActorStays() async throws {
        let servers = NoteServers()
        servers.seeds[noteProjectPath] = [note(Self.helper, .comment, "from the command line", by: "cli")]
        let (store, client) = try await openedStore(servers)
        XCTAssertEqual(store.projectAnnotations[Self.helper]?.commentText, "from the command line")
        XCTAssertEqual(store.editableComment(of: Self.helper), "", "Edit Comment starts without it")

        let added = await store.setComment("mine", on: Self.helper)
        XCTAssertTrue(added)
        var removes = await client.removes
        XCTAssertEqual(removes, [])
        XCTAssertEqual(store.projectAnnotations[Self.helper]?.commentText, "from the command line\nmine")
        XCTAssertEqual(store.editableComment(of: Self.helper), "mine")

        let removed = await store.setComment("", on: Self.helper)
        XCTAssertTrue(removed)
        removes = await client.removes
        XCTAssertEqual(
            removes,
            [ProjectAnnotationRequest(function: "0x100000460", kind: "comment", value: "mine")]
        )
        XCTAssertEqual(store.projectAnnotations[Self.helper]?.commentText, "from the command line")
        XCTAssertNil(store.bannerMessage)
    }

    // MARK: - Undo and Redo

    @MainActor
    func testUndoThenRedo() async throws {
        let servers = NoteServers()
        let (store, client) = try await openedStore(servers)
        XCTAssertEqual(store.commandAvailability(for: .undoAnnotation), .enabled)
        XCTAssertEqual(store.commandAvailability(for: .redoAnnotation), .disabled("Nothing to redo."))

        let renamed = await store.renameFunction(Self.helper, to: "parse_args")
        let commented = await store.setComment("first", on: Self.main)
        XCTAssertTrue(renamed)
        XCTAssertTrue(commented)
        XCTAssertEqual(store.annotationRedoStack, [])

        // Undo takes back the newest edit, the comment.
        let firstUndo = await store.undoAnnotation()
        XCTAssertTrue(firstUndo)
        XCTAssertEqual(store.annotationRedoStack, [note(Self.main, .comment, "first")])
        XCTAssertNil(store.projectAnnotations[Self.main])
        XCTAssertEqual(store.projectFunctions[1].name, "parse_args")
        XCTAssertEqual(store.commandAvailability(for: .redoAnnotation), .enabled)

        // Then the rename: the function has its symbol name again.
        let secondUndo = await store.undoAnnotation()
        XCTAssertTrue(secondUndo)
        XCTAssertEqual(
            store.annotationRedoStack,
            [note(Self.main, .comment, "first"), note(Self.helper, .rename, "parse_args")]
        )
        XCTAssertEqual(store.projectFunctions.map(\.name), ["__mh_execute_header", "_helper", nil, "_main"])
        XCTAssertEqual(store.projectAnnotations, [:])
        XCTAssertNil(store.bannerMessage)

        // The server has nothing more to take back.
        let thirdUndo = await store.undoAnnotation()
        XCTAssertFalse(thirdUndo)
        XCTAssertEqual(store.bannerMessage, "Nothing to undo.")
        XCTAssertEqual(store.annotationRedoStack.count, 2)
        var undoRequests = await client.undoRequests
        XCTAssertEqual(undoRequests, 3)

        // Redo adds again what Undo took back last, the rename.
        let firstRedo = await store.redoAnnotation()
        XCTAssertTrue(firstRedo)
        var adds = await client.adds
        XCTAssertEqual(
            adds.last,
            ProjectAnnotationRequest(function: "0x100000460", kind: "rename", value: "parse_args")
        )
        XCTAssertEqual(store.projectFunctions[1].name, "parse_args")
        XCTAssertEqual(store.projectAnnotations[Self.helper]?.rename, "parse_args")
        XCTAssertEqual(store.annotationRedoStack, [note(Self.main, .comment, "first")])
        XCTAssertNil(store.bannerMessage)

        // Then the comment.
        let secondRedo = await store.redoAnnotation()
        XCTAssertTrue(secondRedo)
        adds = await client.adds
        XCTAssertEqual(
            adds.last,
            ProjectAnnotationRequest(function: "0x1000004b8", kind: "comment", value: "first")
        )
        XCTAssertEqual(store.projectAnnotations[Self.main]?.commentText, "first")
        XCTAssertEqual(store.annotationRedoStack, [])
        XCTAssertEqual(store.commandAvailability(for: .redoAnnotation), .disabled("Nothing to redo."))

        // Nothing is left to add again.
        let thirdRedo = await store.redoAnnotation()
        XCTAssertFalse(thirdRedo)
        adds = await client.adds
        XCTAssertEqual(adds.count, 4)

        // What Redo added can be taken back again.
        let undoAgain = await store.undoAnnotation()
        XCTAssertTrue(undoAgain)
        undoRequests = await client.undoRequests
        XCTAssertEqual(undoRequests, 4)
        XCTAssertEqual(store.annotationRedoStack, [note(Self.main, .comment, "first")])
        XCTAssertNil(store.projectAnnotations[Self.main])
    }

    @MainActor
    func testANewEditClearsRedo() async throws {
        let servers = NoteServers()
        let (store, client) = try await openedStore(servers)

        _ = await store.renameFunction(Self.helper, to: "first_name")
        _ = await store.undoAnnotation()
        XCTAssertEqual(store.annotationRedoStack, [note(Self.helper, .rename, "first_name")])
        XCTAssertEqual(store.commandAvailability(for: .redoAnnotation), .enabled)

        // A rename is a new edit.
        let renamed = await store.renameFunction(Self.main, to: "entry")
        XCTAssertTrue(renamed)
        XCTAssertEqual(store.annotationRedoStack, [])
        XCTAssertEqual(store.commandAvailability(for: .redoAnnotation), .disabled("Nothing to redo."))
        let redone = await store.redoAnnotation()
        XCTAssertFalse(redone)
        var adds = await client.adds
        XCTAssertEqual(adds.map(\.value), ["first_name", "entry"])
        XCTAssertEqual(store.projectFunctions.map(\.name), ["__mh_execute_header", "_helper", nil, "entry"])

        // A comment is a new edit too, and so is its removal.
        _ = await store.undoAnnotation()
        XCTAssertEqual(store.annotationRedoStack.count, 1)
        let commented = await store.setComment("note", on: Self.helper)
        XCTAssertTrue(commented)
        XCTAssertEqual(store.annotationRedoStack, [])

        _ = await store.renameFunction(Self.main, to: "entry")
        _ = await store.undoAnnotation()
        XCTAssertEqual(store.annotationRedoStack.count, 1)
        let removed = await store.setComment("", on: Self.helper)
        XCTAssertTrue(removed)
        XCTAssertEqual(store.annotationRedoStack, [])
        adds = await client.adds
        XCTAssertEqual(adds.map(\.value), ["first_name", "entry", "note", "entry"])
    }

    // MARK: - Refusals

    @MainActor
    func testRefusedEditShowsTheBannerAndChangesNothing() async throws {
        let servers = NoteServers()
        let (store, client) = try await openedStore(servers)
        _ = await store.setComment("kept", on: Self.helper)
        _ = await store.renameFunction(Self.main, to: "entry")
        _ = await store.undoAnnotation()
        let names = store.projectFunctions.map(\.name)
        let annotations = store.projectAnnotations
        let redo = store.annotationRedoStack
        XCTAssertEqual(names, ["__mh_execute_header", "_helper", nil, "_main"])
        XCTAssertEqual(redo, [note(Self.main, .rename, "entry")])
        XCTAssertNil(store.bannerMessage)

        // A name may not look like an address.
        let renamed = await store.renameFunction(Self.helper, to: "0x100000460")
        XCTAssertFalse(renamed)
        XCTAssertEqual(store.bannerMessage, Self.refusedValue)
        XCTAssertEqual(store.projectFunctions.map(\.name), names)
        XCTAssertEqual(store.projectAnnotations, annotations)
        XCTAssertEqual(store.annotationRedoStack, redo, "a refused edit is no new edit")

        // A comment that is too long is refused before the old comment
        // is touched.
        let commented = await store.setComment(String(repeating: "c", count: 4097), on: Self.helper)
        XCTAssertFalse(commented)
        XCTAssertEqual(store.bannerMessage, Self.refusedValue)
        let removes = await client.removes
        XCTAssertEqual(removes, [])
        XCTAssertEqual(store.projectAnnotations[Self.helper]?.commentText, "kept")
        XCTAssertEqual(store.annotationRedoStack, redo)

        // An address where no function starts.
        let nowhere = await store.renameFunction(0x100000464, to: "middle")
        XCTAssertFalse(nowhere)
        XCTAssertEqual(store.bannerMessage, "function_not_found: no function at `0x100000464`")
        XCTAssertEqual(store.projectFunctions.map(\.name), names)
        XCTAssertEqual(store.projectAnnotations, annotations)

        // The next good edit takes the banner away.
        let good = await store.renameFunction(Self.helper, to: "parse_args")
        XCTAssertTrue(good)
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(store.projectFunctions[1].name, "parse_args")
    }

    // MARK: - One edit at a time, and a project switch

    @MainActor
    func testEditsReachTheServerOneAtATime() async throws {
        let servers = NoteServers()
        let (store, client) = try await openedStore(servers)

        await client.holdAdds()
        let rename = Task { await store.renameFunction(Self.helper, to: "held_name") }
        let waits = await noteWaitUntil { await client.isWaiting }
        XCTAssertTrue(waits, "the rename must wait for its answer")

        // The undo is asked for while the rename still runs.
        let undo = Task { await store.undoAnnotation() }
        try await Task.sleep(nanoseconds: 30_000_000)
        var undoRequests = await client.undoRequests
        XCTAssertEqual(undoRequests, 0, "the undo waits for the rename")

        await client.releaseAdds()
        let renamed = await rename.value
        let undone = await undo.value
        XCTAssertTrue(renamed)
        XCTAssertTrue(undone, "the undo takes back the rename that ran before it")
        undoRequests = await client.undoRequests
        XCTAssertEqual(undoRequests, 1)
        let writes = await client.writes
        XCTAssertEqual(writes, ["add rename held_name", "undo"])
        XCTAssertEqual(store.annotationRedoStack, [note(Self.helper, .rename, "held_name")])
        XCTAssertEqual(store.projectFunctions[1].name, "_helper")
        XCTAssertEqual(store.projectAnnotations, [:])
    }

    @MainActor
    func testAnswerAfterAProjectSwitchIsDropped() async throws {
        let servers = NoteServers()
        let (store, first) = try await openedStore(servers)
        _ = await store.renameFunction(Self.main, to: "entry")
        _ = await store.undoAnnotation()
        XCTAssertEqual(store.annotationRedoStack.count, 1)

        await first.holdAdds()
        let rename = Task { await store.renameFunction(Self.helper, to: "late_name") }
        let waits = await noteWaitUntil { await first.isWaiting }
        XCTAssertTrue(waits, "the rename must wait for its answer")

        // Another project is opened while the rename waits.
        await store.openProject(URL(fileURLWithPath: otherNoteProjectPath))
        let second = try XCTUnwrap(servers.client(ofProject: otherNoteProjectPath))
        XCTAssertEqual(store.project?.id, otherNoteProjectPath)
        XCTAssertEqual(store.annotationRedoStack, [], "Redo belongs to the project it was made in")
        XCTAssertEqual(store.projectAnnotations, [:])

        await first.releaseAdds()
        let renamed = await rename.value

        XCTAssertFalse(renamed)
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(store.project?.id, otherNoteProjectPath)
        XCTAssertEqual(store.projectFunctions.map(\.name), ["__mh_execute_header", "_helper", nil, "_main"])
        XCTAssertEqual(store.projectAnnotations, [:])
        XCTAssertEqual(store.annotationRedoStack, [])
        let secondAdds = await second.adds
        let secondWrites = await second.writes
        XCTAssertEqual(secondAdds, [])
        XCTAssertEqual(secondWrites, [])
        let secondFunctionRequests = await second.functionRequests
        XCTAssertEqual(secondFunctionRequests, [ProjectFunctionsQuery(limit: 200)], "no row is asked for")

        // The open project takes the next edit.
        let good = await store.renameFunction(Self.helper, to: "parse_args")
        XCTAssertTrue(good)
        let nextAdds = await second.adds
        XCTAssertEqual(nextAdds.map(\.value), ["parse_args"])
        XCTAssertEqual(store.projectFunctions[1].name, "parse_args")
    }

    // MARK: - The function of the selection

    @MainActor
    func testCommandsActOnTheFunctionThatHoldsTheSelection() async throws {
        let servers = NoteServers()
        let (store, client) = try await openedStore(servers)
        let rows = store.visibleInstructions
        XCTAssertEqual(rows.map(\.address), [Self.helper, 0x100000464, 0x100000468])

        // The first row is the start of `_helper`.
        let atStart = await store.functionOfSelection()
        XCTAssertEqual(atStart, ProjectFunction(address: Self.helper, name: "_helper"))

        // A row inside the function belongs to it too. The server is
        // asked for the function that holds the address.
        XCTAssertTrue(store.selectInstruction(rows[1]))
        let inside = await store.functionOfSelection()
        XCTAssertEqual(inside, ProjectFunction(address: Self.helper, name: "_helper"))
        let functionRequests = await client.functionRequests
        XCTAssertEqual(functionRequests.last, ProjectFunctionsQuery(from: 0x100000464, limit: 1))

        // The name is the one the project has now.
        _ = await store.renameFunction(Self.helper, to: "parse_args")
        let renamed = await store.functionOfSelection()
        XCTAssertEqual(renamed, ProjectFunction(address: Self.helper, name: "parse_args"))
        XCTAssertNil(store.bannerMessage)

        // No function starts at or before an address below them all.
        let none = await store.projectFunction(holding: 0x10)
        XCTAssertNil(none)
        XCTAssertEqual(store.bannerMessage, "The project knows no function at the selected instruction.")
    }

    // MARK: - Commands

    func testCommandsAreInTheEditMenu() {
        let rename = DamselCommandRegistry.descriptor(for: .renameFunction)
        XCTAssertEqual(DamselCommandID.renameFunction.rawValue, "edit.rename_function")
        XCTAssertEqual(rename.title, "Rename Function...")
        XCTAssertEqual(rename.menuPath, ["Edit"])
        XCTAssertNil(rename.shortcut)

        let comment = DamselCommandRegistry.descriptor(for: .editFunctionComment)
        XCTAssertEqual(DamselCommandID.editFunctionComment.rawValue, "edit.edit_comment")
        XCTAssertEqual(comment.title, "Edit Comment...")
        XCTAssertEqual(comment.menuPath, ["Edit"])
        XCTAssertNil(comment.shortcut)

        let undo = DamselCommandRegistry.descriptor(for: .undoAnnotation)
        XCTAssertEqual(DamselCommandID.undoAnnotation.rawValue, "edit.undo")
        XCTAssertEqual(undo.title, "Undo")
        XCTAssertEqual(undo.menuPath, ["Edit"])
        XCTAssertEqual(undo.shortcut, DamselCommandShortcut("z"))
        XCTAssertEqual(undo.shortcut?.displayText, "Cmd-Z")

        let redo = DamselCommandRegistry.descriptor(for: .redoAnnotation)
        XCTAssertEqual(DamselCommandID.redoAnnotation.rawValue, "edit.redo")
        XCTAssertEqual(redo.title, "Redo")
        XCTAssertEqual(redo.menuPath, ["Edit"])
        XCTAssertEqual(redo.shortcut, DamselCommandShortcut("z", modifiers: [.command, .shift]))
        XCTAssertEqual(redo.shortcut?.displayText, "Shift-Cmd-Z")
    }

    @MainActor
    func testCommandsNeedAnOpenProject() async throws {
        let commands: [DamselCommandID] = [.renameFunction, .editFunctionComment, .undoAnnotation, .redoAnnotation]

        // Nothing is loaded.
        let empty = WorkbenchStore(client: nil)
        for command in commands {
            XCTAssertEqual(
                empty.commandAvailability(for: command),
                .disabled(Self.needsProject),
                command.rawValue
            )
        }
        let renamedNothing = await empty.renameFunction(Self.helper, to: "name")
        let commentedNothing = await empty.setComment("text", on: Self.helper)
        let undidNothing = await empty.undoAnnotation()
        let redidNothing = await empty.redoAnnotation()
        XCTAssertFalse(renamedNothing)
        XCTAssertFalse(commentedNothing)
        XCTAssertFalse(undidNothing)
        XCTAssertFalse(redidNothing)
        XCTAssertNil(empty.bannerMessage)

        // A project is open and its first row is selected.
        let servers = NoteServers()
        let (store, client) = try await openedStore(servers)
        XCTAssertEqual(store.commandAvailability(for: .renameFunction), .enabled)
        XCTAssertEqual(store.commandAvailability(for: .editFunctionComment), .enabled)
        XCTAssertEqual(store.commandAvailability(for: .undoAnnotation), .enabled)
        XCTAssertEqual(store.commandAvailability(for: .redoAnnotation), .disabled("Nothing to redo."))

        // No row is selected while the filter hides them all.
        store.instructionFilterText = "no such row"
        XCTAssertNil(store.selectedInstruction)
        XCTAssertEqual(
            store.commandAvailability(for: .renameFunction),
            .disabled("Select an instruction first.")
        )
        XCTAssertEqual(
            store.commandAvailability(for: .editFunctionComment),
            .disabled("Select an instruction first.")
        )
        XCTAssertEqual(store.commandAvailability(for: .undoAnnotation), .enabled)
        let noSelection = await store.functionOfSelection()
        XCTAssertNil(noSelection)
        store.clearInstructionFilter()
        XCTAssertEqual(store.commandAvailability(for: .renameFunction), .enabled)

        // A binary that is opened after the project has no project.
        _ = await store.renameFunction(Self.helper, to: "parse_args")
        _ = await store.undoAnnotation()
        XCTAssertEqual(store.commandAvailability(for: .redoAnnotation), .enabled)
        await store.loadFile(URL(fileURLWithPath: "/damsel-tests/bin/hello"))
        XCTAssertNil(store.project)
        XCTAssertEqual(store.projectAnnotations, [:])
        XCTAssertEqual(store.annotationRedoStack, [])
        for command in commands {
            XCTAssertEqual(
                store.commandAvailability(for: command),
                .disabled(Self.needsProject),
                command.rawValue
            )
        }
        let writesBefore = await client.writes
        let redone = await store.redoAnnotation()
        let writesAfter = await client.writes
        XCTAssertFalse(redone)
        XCTAssertEqual(writesAfter, writesBefore)
    }

    func testPaletteFindsTheCommands() {
        let alwaysEnabled: (DamselCommandID) -> DamselCommandAvailability = { _ in .enabled }
        func found(_ query: String) -> [DamselCommandID] {
            DamselCommandPalette.results(matching: query, availability: alwaysEnabled).map(\.id)
        }

        XCTAssertEqual(found("rename function"), [.renameFunction])
        XCTAssertEqual(found("function"), [.renameFunction])
        XCTAssertEqual(found("comment"), [.editFunctionComment])
        XCTAssertEqual(found("edit comment"), [.editFunctionComment])
        XCTAssertEqual(found("undo"), [.undoAnnotation])
        XCTAssertEqual(found("redo"), [.redoAnnotation])
        // Both Rename commands match, in the order of their titles.
        XCTAssertEqual(found("rename"), [.renameBookmark, .renameFunction])

        // Return on the word of a command runs it.
        for (query, command) in [
            ("comment", DamselCommandID.editFunctionComment),
            ("function", .renameFunction),
            ("undo", .undoAnnotation),
            ("redo", .redoAnnotation),
        ] {
            let entries = DamselCommandPalette.entries(
                matching: query,
                recentRoutes: [],
                sections: [],
                instructions: [],
                analysis: nil,
                availability: alwaysEnabled
            )
            XCTAssertEqual(entries.map(\.id), ["command:\(command.rawValue)"], query)
            XCTAssertEqual(DamselCommandPalette.defaultEntry(matching: query, in: entries)?.commandID, command, query)
        }

        // A command that cannot run is listed with its reason.
        let disabled = DamselCommandPalette.results(matching: "comment") { _ in
            .disabled(Self.needsProject)
        }
        XCTAssertEqual(disabled.first?.availability, .disabled(Self.needsProject))
        XCTAssertNil(
            DamselCommandPalette.defaultExecutableResult(matching: "comment") { _ in
                .disabled(Self.needsProject)
            }
        )
    }

    // MARK: - Fixtures

    /// A store with the project at `path` open, and the stand-in client
    /// of that project. Its first server is not started, as at the launch
    /// of the app.
    @MainActor
    private func openedStore(
        _ servers: NoteServers,
        project path: String = noteProjectPath
    ) async throws -> (WorkbenchStore, NoteClient) {
        let store = WorkbenchStore(
            serverProcess: servers.makeServer(),
            client: nil,
            makeServerProcess: { servers.makeServer() },
            makeClient: { servers.makeClient(for: $0) }
        )
        await store.openProject(URL(fileURLWithPath: path))
        XCTAssertEqual(store.project?.id, path)
        XCTAssertNil(store.bannerMessage)
        return (store, try XCTUnwrap(servers.client(ofProject: path)))
    }

    private static func stubbedSession() -> URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [NoteURLProtocol.self]
        return URLSession(configuration: configuration)
    }
}

// MARK: - Sample answers

/// The ids of the sample projects: the full paths of their folders.
private let noteProjectPath = "/damsel-tests/projects/sample.damsel"
private let otherNoteProjectPath = "/damsel-tests/projects/other.damsel"

/// `GET /api/projects/{id}/annotations`: a comment of two lines that
/// another actor wrote, a rename, a tag, and an annotation on an object
/// that is no address.
private let noteListJSON = #"""
{
  "count": 4,
  "annotations": [
    {
      "object": "function:0x100000460",
      "address": "0x100000460",
      "kind": "comment",
      "value": "checks the license\nthen returns",
      "actor": "cli"
    },
    {
      "object": "function:0x1000004b8",
      "address": "0x1000004b8",
      "kind": "rename",
      "value": "entry",
      "actor": "ui"
    },
    {
      "object": "function:0x1000004b8",
      "address": "0x1000004b8",
      "kind": "tag",
      "value": "reviewed",
      "actor": "ui"
    },
    {
      "object": "symbol:_main",
      "address": null,
      "kind": "comment",
      "value": "not on an address",
      "actor": "ui"
    }
  ]
}
"""#

/// `POST /api/projects/{id}/annotations` with a rename.
private let noteAddJSON = #"""
{
  "annotation": {
    "object": "function:0x1000004b8",
    "address": "0x1000004b8",
    "kind": "rename",
    "value": "entry",
    "actor": "ui"
  },
  "eventSeq": 7
}
"""#

/// `POST /api/projects/{id}/annotations/undo` with a comment to take
/// back.
private let noteUndoJSON = #"""
{
  "annotation": {
    "object": "function:0x1000004b8",
    "address": "0x1000004b8",
    "kind": "comment",
    "value": "parses the arguments | first",
    "actor": "ui"
  }
}
"""#

/// The answer, with status 400, to a value the server does not store.
private let noteRefusedValueJSON =
    #"{"code":"invalid_args","message":"`value` must be 1 to 4096 bytes of visible text with no white space "#
    + #"around it; a rename may not start with 0x","details":null}"#

/// The answer, with status 404, to the removal of an annotation that the
/// actor of the server did not write.
private let noteNotFoundJSON =
    #"{"code":"annotation_not_found","message":"this actor wrote no such annotation","details":null}"#

/// An annotation of a function as the server answers it.
private func note(
    _ address: UInt64,
    _ kind: ProjectAnnotationKind,
    _ value: String,
    by writer: String = "ui"
) -> ProjectAnnotation {
    ProjectAnnotation(
        object: "function:" + AddressValue(address).requestString,
        address: address,
        kind: kind.rawValue,
        value: value,
        actor: writer
    )
}

/// The functions of the sample project, with the names of its symbols.
private func sampleNoteFunctions() -> [ProjectFunction] {
    [
        ProjectFunction(address: 0x100000000, name: "__mh_execute_header"),
        ProjectFunction(address: 0x100000460, name: "_helper"),
        ProjectFunction(address: 0x1000004a0, name: nil),
        ProjectFunction(address: 0x1000004b8, name: "_main"),
    ]
}

/// `count` functions, 16 bytes apart, named `_fn0`, `_fn1` and so on.
private func manyNoteFunctions(_ count: Int) -> [ProjectFunction] {
    (0..<count).map { index in
        ProjectFunction(address: 0x100000000 + UInt64(index) * 0x10, name: "_fn\(index)")
    }
}

private func sampleNoteImage() -> ImageUploadResponse {
    ImageUploadResponse(
        imageId: "1",
        fileName: "sample",
        architecture: "arm64",
        entryPoint: 0x1000004b8,
        sections: [
            SectionSummary(
                name: "__TEXT:__text",
                shortName: "__text",
                segmentName: "__TEXT",
                address: 0x100000460,
                size: 0x70,
                executable: true
            ),
        ],
        defaultSection: "__TEXT:__text"
    )
}

/// What the server answers when it refuses a request.
private func noteRefusal(_ status: Int, _ code: String, _ message: String) -> DamselClientError {
    .httpStatus(status, DamselAPIErrorResponse(code: code, message: message, details: nil))
}

// MARK: - Stand-ins

/// Waits until `condition` holds, for about two seconds at most.
private func noteWaitUntil(_ condition: @MainActor () async -> Bool) async -> Bool {
    for _ in 0..<2000 {
        if await condition() {
            return true
        }
        try? await Task.sleep(nanoseconds: 1_000_000)
    }
    return await condition()
}

/// Makes the servers and the clients of a store and keeps them. The
/// client of a server answers for the project that server was started
/// with.
private final class NoteServers {
    private let functions: [ProjectFunction]
    /// The annotations a project has before the app opens it, by the
    /// folder of the project. Set before the project is opened.
    var seeds: [String: [ProjectAnnotation]] = [:]
    private(set) var servers: [NoteServer] = []
    private var clients: [String: NoteClient] = [:]

    init(functions: [ProjectFunction] = sampleNoteFunctions()) {
        self.functions = functions
    }

    func makeServer() -> NoteServer {
        let url = URL(string: "http://127.0.0.1:\(32_000 + servers.count)/")!
        let server = NoteServer(url: url)
        servers.append(server)
        return server
    }

    func makeClient(for url: URL) -> NoteClient {
        var bound: String?
        if let server = servers.first(where: { $0.url == url }), let last = server.startedProjects.last {
            bound = last
        }
        let client = NoteClient(
            projectId: bound,
            functions: functions,
            annotations: bound.flatMap { seeds[$0] } ?? []
        )
        clients[bound ?? ""] = client
        return client
    }

    /// The client of the server that was started with the folder `path`.
    func client(ofProject path: String) -> NoteClient? {
        clients[path]
    }
}

/// A server that starts at once and keeps the project of each start.
private final class NoteServer: DamselServerStarting, @unchecked Sendable {
    let url: URL
    private let lock = NSLock()
    private var projects: [String?] = []

    init(url: URL) {
        self.url = url
    }

    /// The project folder of each start, nil for a start without one.
    var startedProjects: [String?] {
        lock.withLock { projects }
    }

    func start() async throws -> URL {
        try await start(project: nil)
    }

    func start(project: URL?) async throws -> URL {
        let path = project?.path
        lock.withLock { projects.append(path) }
        return url
    }

    func stop() {}
}

/// Answers as the server of one project does.
///
/// It keeps annotations by the rules of the real server. A rename takes
/// the place of the rename a function had, and a comment is added to the
/// comments it has. A remove takes away only what the actor `ui` wrote
/// and is refused otherwise. Undo takes back the newest annotation that
/// was added and not replaced or removed since, and answers nothing when
/// there is none. A value the real server refuses is refused with its
/// text, and so is an address where no function starts.
///
/// The functions route answers the current names: a rename, else the
/// name of the symbol. Every request is kept. An add can be made to wait
/// until it is released.
private actor NoteClient: WorkbenchAPIClient {
    private static let writer = "ui"
    private static let refusedValue =
        "`value` must be 1 to 4096 bytes of visible text with no white space around it; "
        + "a rename may not start with 0x"

    private let projectId: String?
    private let functions: [ProjectFunction]
    private var annotations: [ProjectAnnotation]
    /// What Undo can take back, the newest last.
    private var undoable: [ProjectAnnotation] = []
    private var holdsAdds = false
    private var waitingAdds = 0
    private(set) var listRequests = 0
    private(set) var adds: [ProjectAnnotationRequest] = []
    private(set) var removes: [ProjectAnnotationRequest] = []
    private(set) var undoRequests = 0
    /// The requests that write, in the order they arrived.
    private(set) var writes: [String] = []
    private(set) var functionRequests: [ProjectFunctionsQuery] = []

    init(projectId: String?, functions: [ProjectFunction], annotations: [ProjectAnnotation]) {
        self.projectId = projectId
        self.functions = functions
        self.annotations = annotations
    }

    func holdAdds() {
        holdsAdds = true
    }

    func releaseAdds() {
        holdsAdds = false
    }

    var isWaiting: Bool {
        waitingAdds > 0
    }

    private func checkProject(_ id: String) throws {
        guard id == projectId else {
            throw noteRefusal(404, "project_not_found", "no analysed project with this id")
        }
    }

    /// The start address a request names with `0x` and hex digits. The
    /// app names a function in no other way.
    private func functionStart(_ text: String) throws -> UInt64 {
        guard text.hasPrefix("0x"), let address = UInt64(text.dropFirst(2), radix: 16) else {
            throw noteRefusal(400, "invalid_args", "bad address: \(text)")
        }
        guard functions.contains(where: { $0.address == address }) else {
            throw noteRefusal(404, "function_not_found", "no function at `\(text)`")
        }
        return address
    }

    private func currentName(of function: ProjectFunction) -> String? {
        let rename = annotations.first { $0.address == function.address && $0.kind == "rename" }
        return rename?.value ?? function.name
    }

    // MARK: Image routes

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        sampleNoteImage()
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        let rows: [UInt64]
        if payload.target.kind == .address,
           let address = AddressValue(text: payload.target.value)?.rawValue {
            rows = [address]
        } else {
            rows = [0x100000460, 0x100000464, 0x100000468]
        }
        let instructions = rows
            .map { address in
                "{\"address\": \(address), \"opcode\": 3573751839, \"mnemonic\": \"nop\", "
                    + "\"rendered\": \"nop\", \"references\": []}"
            }
            .joined(separator: ",")
        let json = """
        {
          "target": "\(payload.target.value)",
          "start_address": \(rows[0]),
          "end_address": \(rows[rows.count - 1] + 4),
          "instruction_count": \(rows.count),
          "stop_reason": "limit",
          "instructions": [\(instructions)]
        }
        """
        return try JSONDecoder().decode(DisassemblyResponse.self, from: Data(json.utf8))
    }

    // MARK: Project routes

    func serverSession() async throws -> SessionResponse {
        guard let projectId else {
            return SessionResponse(project: nil)
        }
        return SessionResponse(
            project: ProjectSession(id: projectId, name: "sample", sources: [], image: sampleNoteImage())
        )
    }

    func projectFunctions(projectId: String, query: ProjectFunctionsQuery) async throws -> [ProjectFunction] {
        functionRequests.append(query)
        try checkProject(projectId)
        var answer = functions.map { ProjectFunction(address: $0.address, name: currentName(of: $0)) }
        if let from = query.from {
            // The window starts at the function that holds `from`.
            let first = functions.map(\.address).filter { $0 <= from }.max() ?? from
            answer = answer.filter { $0.address >= first }
        }
        if let name = query.name {
            answer = answer.filter { $0.name?.contains(name) == true }
        }
        return Array(answer.prefix(query.limit))
    }

    func projectAnnotations(projectId: String) async throws -> [ProjectAnnotation] {
        listRequests += 1
        try checkProject(projectId)
        // The order of the server: by object, kind and value.
        return annotations.sorted { ($0.object, $0.kind, $0.value) < ($1.object, $1.kind, $1.value) }
    }

    func addProjectAnnotation(
        projectId: String,
        request payload: ProjectAnnotationRequest
    ) async throws -> ProjectAnnotation {
        adds.append(payload)
        writes.append("add \(payload.kind) \(payload.value)")
        if holdsAdds {
            waitingAdds += 1
            defer { waitingAdds -= 1 }
            while holdsAdds {
                try await Task.sleep(nanoseconds: 1_000_000)
            }
        }
        try checkProject(projectId)
        guard let kind = ProjectAnnotationKind(rawValue: payload.kind) else {
            throw noteRefusal(400, "invalid_args", "`kind` must be rename, comment or tag")
        }
        let address = try functionStart(payload.function)
        let value = payload.value
        let addressLike = kind == .rename && (value.hasPrefix("0x") || value.hasPrefix("0X"))
        let hidden = value.contains { character in
            character.isNewline && kind != .comment
        }
        if value.isEmpty
            || value.trimmingCharacters(in: .whitespacesAndNewlines) != value
            || value.utf8.count > 4096
            || hidden
            || addressLike {
            throw noteRefusal(400, "invalid_args", Self.refusedValue)
        }
        let added = note(address, kind, value, by: Self.writer)
        if kind == .rename {
            // The rename of any actor is replaced, and Undo forgets it.
            annotations.removeAll { $0.address == address && $0.kind == payload.kind }
            undoable.removeAll { $0.address == address && $0.kind == payload.kind }
        }
        if !annotations.contains(added) {
            annotations.append(added)
        }
        undoable.append(added)
        return added
    }

    func removeProjectAnnotation(projectId: String, request payload: ProjectAnnotationRequest) async throws {
        removes.append(payload)
        writes.append("remove \(payload.kind) \(payload.value)")
        try checkProject(projectId)
        guard let kind = ProjectAnnotationKind(rawValue: payload.kind) else {
            throw noteRefusal(400, "invalid_args", "`kind` must be rename, comment or tag")
        }
        let removed = note(try functionStart(payload.function), kind, payload.value, by: Self.writer)
        guard annotations.contains(removed) else {
            throw noteRefusal(404, "annotation_not_found", "this actor wrote no such annotation")
        }
        annotations.removeAll { $0 == removed }
        undoable.removeAll { $0 == removed }
    }

    func undoProjectAnnotation(projectId: String) async throws -> ProjectAnnotation? {
        undoRequests += 1
        writes.append("undo")
        try checkProject(projectId)
        guard let undone = undoable.popLast() else {
            return nil
        }
        annotations.removeAll { $0 == undone }
        return undone
    }
}

/// One request as the stand-in URL protocol saw it.
private struct CapturedNoteRequest {
    let method: String
    let url: String
    let token: String?
    let contentType: String?
    let body: Data?

    func jsonBody() throws -> [String: String]? {
        guard let body else {
            return nil
        }
        return try JSONSerialization.jsonObject(with: body) as? [String: String]
    }
}

/// The body of a request. The URL loading system hands the body of a
/// session request to a protocol as a stream.
private func noteBody(of request: URLRequest) -> Data? {
    if let body = request.httpBody {
        return body
    }
    guard let stream = request.httpBodyStream else {
        return nil
    }
    stream.open()
    defer { stream.close() }
    var body = Data()
    var buffer = [UInt8](repeating: 0, count: 4096)
    while stream.hasBytesAvailable {
        let count = stream.read(&buffer, maxLength: buffer.count)
        guard count > 0 else {
            break
        }
        body.append(contentsOf: buffer[0..<count])
    }
    return body
}

private final class NoteURLProtocol: URLProtocol {
    static var handler: ((URLRequest) throws -> (HTTPURLResponse, Data))?

    override class func canInit(with request: URLRequest) -> Bool {
        true
    }

    override class func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        guard let handler = Self.handler else {
            client?.urlProtocol(self, didFailWithError: URLError(.badServerResponse))
            return
        }

        do {
            let (response, data) = try handler(request)
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: data)
            client?.urlProtocolDidFinishLoading(self)
        } catch {
            client?.urlProtocol(self, didFailWithError: error)
        }
    }

    override func stopLoading() {}
}

import Foundation
import XCTest
@testable import DamselAppCore

/// The last session (MAC-F12): what is stored and when, a launch that
/// reopens a binary or a project at its place, a binary that is gone, a
/// stored value that is no session, the preference that turns it off,
/// a newer open that wins over the launch, the diagnostics report, and
/// Open Recent for projects.
///
/// The defaults are a suite of their own and the files are in a
/// temporary folder, so no test touches the defaults or the files of
/// the user.
final class SessionRestoreTests: XCTestCase {
    private static let textStart: UInt64 = 0x100000460
    private static let main: UInt64 = 0x1000004b8
    private static let mainSecondRow: UInt64 = 0x1000004bc
    private static let far: UInt64 = 0x100000500

    private var defaults: UserDefaults!
    private var suiteName = ""
    private var directory: URL!

    private var binaryURL: URL {
        directory.appendingPathComponent("hello", isDirectory: false)
    }

    private var otherBinaryURL: URL {
        directory.appendingPathComponent("other", isDirectory: false)
    }

    private var projectURL: URL {
        directory.appendingPathComponent("sample.damsel", isDirectory: true)
    }

    private var otherProjectURL: URL {
        directory.appendingPathComponent("other.damsel", isDirectory: true)
    }

    override func setUpWithError() throws {
        try super.setUpWithError()
        suiteName = "damsel.tests.session.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)
        directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("damsel-session-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try Data([0xCF, 0xFA, 0xED, 0xFE]).write(to: binaryURL)
        try Data([0xCF, 0xFA, 0xED, 0xFE]).write(to: otherBinaryURL)
        try FileManager.default.createDirectory(at: projectURL, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: otherProjectURL, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        defaults?.removePersistentDomain(forName: suiteName)
        defaults = nil
        if let directory {
            try? FileManager.default.removeItem(at: directory)
        }
        try super.tearDownWithError()
    }

    // MARK: - The stored session

    func testSessionReadsBackAsItWasStored() {
        let session = WorkbenchSession(
            documentKind: .project,
            path: "/damsel-tests/projects/sample.damsel",
            target: WorkbenchSession.Target(kind: .symbol, value: "_main", limit: 250),
            selectedAddress: Self.mainSecondRow,
            surface: "hex",
            showsPseudocodeSplit: true,
            filter: "bl _helper",
            back: [Self.textStart, Self.main],
            forward: [Self.far]
        )
        let store = SessionStore(defaults: defaults)
        XCTAssertNil(store.load(), "nothing is stored at first")

        store.save(session)

        XCTAssertEqual(session.version, 1)
        XCTAssertEqual(WorkbenchSession.currentVersion, 1)
        XCTAssertEqual(SessionStore.defaultsKey, "DamselLastSession")
        XCTAssertNotNil(defaults.object(forKey: SessionStore.defaultsKey) as? Data, "one JSON value")
        XCTAssertEqual(store.load(), session)
        XCTAssertEqual(SessionStore(defaults: defaults).load(), session)

        store.clear()
        XCTAssertNil(defaults.object(forKey: SessionStore.defaultsKey))
        XCTAssertNil(store.load())
    }

    /// The shape of the stored JSON, written by hand: a session without
    /// a listing, and one with all of it.
    func testStoredShape() {
        let store = SessionStore(defaults: defaults)

        defaults.set(Data(Self.sessionJSON(path: "/damsel-tests/bin/hello").utf8), forKey: SessionStore.defaultsKey)
        XCTAssertEqual(
            store.load(),
            WorkbenchSession(documentKind: .binary, path: "/damsel-tests/bin/hello")
        )

        let full = """
        {"version":1,"documentKind":"project","path":"/damsel-tests/projects/sample.damsel",
         "target":{"kind":"address","value":"0x1000004b8","limit":250},
         "selectedAddress":4294968508,"surface":"graph","showsPseudocodeSplit":true,
         "filter":"nop","back":[4294968416],"forward":[4294968576]}
        """
        defaults.set(Data(full.utf8), forKey: SessionStore.defaultsKey)
        XCTAssertEqual(
            store.load(),
            WorkbenchSession(
                documentKind: .project,
                path: "/damsel-tests/projects/sample.damsel",
                target: WorkbenchSession.Target(kind: .address, value: "0x1000004b8", limit: 250),
                selectedAddress: Self.mainSecondRow,
                surface: "graph",
                showsPseudocodeSplit: true,
                filter: "nop",
                back: [Self.textStart],
                forward: [Self.far]
            )
        )
    }

    /// A stored value that is no session counts as none: another type,
    /// damaged data, another version, an older shape with fields
    /// missing, a kind the app does not know and a path that is not a
    /// full path. The launch goes on empty and says nothing.
    @MainActor
    func testStoredValueThatIsNoSessionCountsAsNone() async {
        let path = binaryURL.path
        let unreadable: [Any] = [
            "a session",
            7,
            true,
            [path],
            Data("not JSON".utf8),
            Data(Self.sessionJSON(path: path, version: 2).utf8),
            Data(#"{"version":1,"documentKind":"binary","path":"\#(path)"}"#.utf8),
            Data(Self.sessionJSON(path: path, documentKind: "window").utf8),
            Data(Self.sessionJSON(path: "hello").utf8),
        ]

        for value in unreadable {
            // A key keeps one type at a time, so it is removed first.
            defaults.removeObject(forKey: SessionStore.defaultsKey)
            defaults.set(value, forKey: SessionStore.defaultsKey)
            XCTAssertNil(SessionStore(defaults: defaults).load(), "\(value)")

            let servers = SessionServers()
            let store = makeStore(servers)
            let result = await store.restoreLastSession()

            XCTAssertEqual(result, .nothingStored, "\(value)")
            XCTAssertNil(store.loadedImage, "\(value)")
            XCTAssertNil(store.bannerMessage, "\(value)")
            XCTAssertEqual(servers.clientCount, 0, "no server is needed")
        }

        // The same session with nothing wrong is read.
        defaults.removeObject(forKey: SessionStore.defaultsKey)
        defaults.set(Data(Self.sessionJSON(path: path).utf8), forKey: SessionStore.defaultsKey)
        XCTAssertEqual(
            SessionStore(defaults: defaults).load(),
            WorkbenchSession(documentKind: .binary, path: path)
        )
    }

    @MainActor
    func testFirstLaunchHasNothingToReopen() async {
        let store = makeStore(SessionServers())

        let result = await store.restoreLastSession()

        XCTAssertEqual(result, .nothingStored)
        XCTAssertNil(store.loadedImage)
        XCTAssertNil(store.bannerMessage)
    }

    // MARK: - The preference

    @MainActor
    func testReopenPreferenceIsOnByDefaultAndPersists() {
        let key = PreferenceKey.reopenLastSession
        XCTAssertEqual(key, "DamselReopenLastSession")
        XCTAssertTrue(PreferenceKey.all.contains(key), "Restore Defaults removes it")
        XCTAssertTrue(PreferenceDefaults.reopensLastSession)

        let first = PreferenceStore(defaults: defaults)
        XCTAssertTrue(first.reopensLastSession)
        XCTAssertNil(defaults.object(forKey: key))

        first.setReopensLastSession(false)
        XCTAssertFalse(first.reopensLastSession)
        XCTAssertEqual(defaults.object(forKey: key) as? Bool, false)
        XCTAssertFalse(PreferenceStore(defaults: defaults).reopensLastSession)

        first.restoreDefaults()
        XCTAssertTrue(first.reopensLastSession)
        XCTAssertNil(defaults.object(forKey: key))
        XCTAssertTrue(PreferenceStore(defaults: defaults).reopensLastSession)

        // A stored value that is not a flag counts as nothing stored.
        defaults.set("no", forKey: key)
        XCTAssertTrue(PreferenceStore(defaults: defaults).reopensLastSession)

        // The numbers 0 and 1 read as a flag, but they are not one. The
        // key is removed before a value of another type is stored.
        defaults.removeObject(forKey: key)
        defaults.set(0, forKey: key)
        XCTAssertTrue(PreferenceStore(defaults: defaults).reopensLastSession)
        defaults.removeObject(forKey: key)
        defaults.set(false, forKey: key)
        XCTAssertFalse(PreferenceStore(defaults: defaults).reopensLastSession)

        // Without a defaults database the choice is kept in memory.
        let memory = PreferenceStore()
        memory.setReopensLastSession(false)
        XCTAssertFalse(memory.reopensLastSession)
        XCTAssertTrue(PreferenceStore().reopensLastSession)
    }

    @MainActor
    func testPreferenceOffReopensNothing() async {
        SessionStore(defaults: defaults).save(WorkbenchSession(documentKind: .binary, path: binaryURL.path))
        defaults.set(false, forKey: PreferenceKey.reopenLastSession)
        let servers = SessionServers()
        let store = makeStore(servers)

        let result = await store.restoreLastSession()

        XCTAssertEqual(result, .disabled)
        XCTAssertNil(store.loadedImage)
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(servers.servers[0].startedProjects, [], "no server was started")
        XCTAssertEqual(servers.clientCount, 0)
        XCTAssertNil(
            SessionStore(defaults: defaults).load(),
            "a session from the time the preference was on is removed"
        )
    }

    /// With the preference off nothing is stored, and turning it off
    /// removes what was stored.
    @MainActor
    func testPreferenceOffStoresNothing() async {
        let sessions = SessionStore(defaults: defaults)
        let store = makeStore(SessionServers())
        store.preferences.setReopensLastSession(false)

        await store.loadFile(binaryURL)
        XCTAssertEqual(store.disassembly?.target, "__TEXT:__text")
        XCTAssertNil(sessions.load())
        store.saveSession()
        XCTAssertNil(sessions.load())

        // Turned on, the session of that moment is stored.
        store.preferences.setReopensLastSession(true)
        XCTAssertEqual(sessions.load()?.path, binaryURL.path)

        store.preferences.setReopensLastSession(false)
        XCTAssertNil(sessions.load(), "no path stays behind")
        XCTAssertNil(defaults.object(forKey: SessionStore.defaultsKey))
    }

    // MARK: - What is stored, and when

    @MainActor
    func testSessionIsStoredAfterAnOpenARouteAndASurfaceChange() async {
        let sessions = SessionStore(defaults: defaults)
        let store = makeStore(SessionServers())
        XCTAssertNil(store.currentSession, "nothing is open")
        store.saveSession()
        XCTAssertNil(sessions.load())

        await store.loadFile(binaryURL)
        var expected = WorkbenchSession(
            documentKind: .binary,
            path: binaryURL.path,
            target: WorkbenchSession.Target(kind: .section, value: "__TEXT:__text", limit: 1000),
            selectedAddress: Self.textStart
        )
        XCTAssertEqual(sessions.load(), expected)
        XCTAssertEqual(store.currentSession, expected)

        // A jump that decodes stores the listing and the Back stack.
        await store.jump(to: Self.main)
        expected.target = WorkbenchSession.Target(kind: .address, value: "0x1000004b8", limit: 1000)
        expected.selectedAddress = Self.main
        expected.back = [Self.textStart]
        XCTAssertEqual(sessions.load(), expected)

        // A jump inside the listing stores the selection and the stack.
        await store.jump(to: Self.mainSecondRow)
        expected.selectedAddress = Self.mainSecondRow
        expected.back = [Self.main, Self.textStart]
        XCTAssertEqual(sessions.load(), expected)

        await store.jump(to: Self.far)
        expected.target = WorkbenchSession.Target(kind: .address, value: "0x100000500", limit: 1000)
        expected.selectedAddress = Self.far
        expected.back = [Self.mainSecondRow, Self.main, Self.textStart]
        XCTAssertEqual(sessions.load(), expected)

        // A step Back stores the listing and both stacks.
        await store.navigateBack()
        expected.target = WorkbenchSession.Target(kind: .address, value: "0x1000004bc", limit: 1000)
        expected.selectedAddress = Self.mainSecondRow
        expected.back = [Self.main, Self.textStart]
        expected.forward = [Self.far]
        XCTAssertEqual(sessions.load(), expected)

        store.showSurface(.hex)
        expected.surface = "hex"
        XCTAssertEqual(sessions.load(), expected)

        store.togglePseudocodeSplit()
        expected.surface = "disassembly"
        expected.showsPseudocodeSplit = true
        XCTAssertEqual(sessions.load(), expected)
    }

    /// A row that is selected and a filter that is typed write nothing.
    /// They are stored with the next change above and when the app
    /// quits.
    @MainActor
    func testSelectionAndFilterAreStoredAtQuit() async {
        let sessions = SessionStore(defaults: defaults)
        let store = makeStore(SessionServers())
        await store.loadFile(binaryURL)
        let rows = store.visibleInstructions
        XCTAssertEqual(rows.map(\.address), [Self.textStart, 0x100000464, 0x100000468])

        sessions.clear()
        XCTAssertTrue(store.selectInstruction(rows[1]))
        store.instructionFilterText = "nop"
        XCTAssertNil(sessions.load(), "no write for a selection or a typed filter")

        // What the app does before it quits.
        store.saveSession()
        XCTAssertEqual(sessions.load()?.selectedAddress, 0x100000464)
        XCTAssertEqual(sessions.load()?.filter, "nop")
    }

    @MainActor
    func testStoreWithoutDefaultsKeepsNoSession() async {
        let store = makeStore(SessionServers(), defaults: nil)
        await store.loadFile(binaryURL)
        XCTAssertEqual(store.currentSession?.path, binaryURL.path)

        store.saveSession()
        let result = await store.restoreLastSession()

        XCTAssertEqual(result, .nothingStored)
        XCTAssertEqual(store.selectedFileURL, binaryURL, "the open binary stays")
    }

    // MARK: - A launch reopens a binary

    @MainActor
    func testLaunchReopensTheBinaryAtItsPlace() async throws {
        let sessions = SessionStore(defaults: defaults)
        let expected = WorkbenchSession(
            documentKind: .binary,
            path: binaryURL.path,
            target: WorkbenchSession.Target(kind: .address, value: "0x1000004b8", limit: 250),
            selectedAddress: Self.mainSecondRow,
            surface: "graph",
            filter: "nop",
            back: [Self.textStart],
            forward: [Self.far]
        )

        // The last use of the app.
        let last = makeStore(SessionServers())
        await last.loadFile(binaryURL)
        last.setLimitText("250")
        await last.jump(to: Self.main)
        await last.jump(to: Self.far)
        await last.navigateBack()
        XCTAssertTrue(last.selectInstruction(last.visibleInstructions[1]))
        last.showSurface(.graph)
        last.instructionFilterText = "nop"
        last.saveSession()
        XCTAssertEqual(sessions.load(), expected)

        // The next launch.
        let servers = SessionServers()
        var recentDocuments: [URL] = []
        let store = makeStore(servers, recordRecentDocument: { recentDocuments.append($0) })
        let result = await store.restoreLastSession()

        XCTAssertEqual(result, .restored)
        XCTAssertNil(store.bannerMessage)
        XCTAssertFalse(store.isBusy)

        // The binary was opened as the user opens it: one upload.
        let client = try XCTUnwrap(servers.client(of: servers.servers[0]))
        let uploads = await client.uploads
        XCTAssertEqual(uploads, [binaryURL.path])
        XCTAssertEqual(store.selectedFileURL?.path, binaryURL.path)
        XCTAssertEqual(store.loadedImage?.fileName, "hello")
        XCTAssertNil(store.project)
        XCTAssertEqual(recentDocuments.map(\.path), [binaryURL.path])

        // The open decodes the start, then the place is decoded once.
        var decodes = await client.disassemblyRequests
        XCTAssertEqual(decodes.map(\.target.value), ["__TEXT:__text", "0x1000004b8"])
        XCTAssertEqual(decodes.map(\.window.limit), ["0x3e8", "0xfa"])
        XCTAssertEqual(store.disassembly?.target, "0x1000004b8")
        XCTAssertEqual(store.targetKind, .address)
        XCTAssertEqual(store.addressText, "0x1000004b8")
        XCTAssertEqual(store.limitText, "250")
        XCTAssertFalse(store.disassemblyNeedsRefresh)
        XCTAssertEqual(store.selectedInstructionAddress, Self.mainSecondRow)
        XCTAssertEqual(store.instructionFilterText, "nop")
        XCTAssertEqual(store.surfaceMode, .graph)
        XCTAssertFalse(store.showsPseudocodeBesideListing)

        // The stacks are the stored ones. The place is not a Back entry.
        XCTAssertEqual(store.backAddressRoutes, [Self.textStart])
        XCTAssertEqual(store.forwardAddressRoutes, [Self.far])
        XCTAssertEqual(sessions.load(), expected, "the same session is stored again")

        // The path stays out of the diagnostics report.
        store.showBanner("cannot read \(binaryURL.path)")
        let report = store.diagnosticsReport
        XCTAssertTrue(report.contains("Banner: cannot read [omitted-path]"), report)
        XCTAssertFalse(report.contains(directory.path), report)
        store.clearBanner()

        // Back leaves the place once, as before the app quit.
        await store.navigateBack()
        decodes = await client.disassemblyRequests
        XCTAssertEqual(decodes.last?.target.value, "0x100000460")
        XCTAssertEqual(store.selectedInstructionAddress, Self.textStart)
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertEqual(store.forwardAddressRoutes, [Self.mainSecondRow, Self.far])
    }

    // MARK: - A launch reopens a project

    @MainActor
    func testLaunchReopensAProjectAsAProject() async throws {
        let sessions = SessionStore(defaults: defaults)

        // The last use of the app: a symbol of the project.
        let last = makeStore(SessionServers())
        await last.openProject(projectURL)
        XCTAssertEqual(last.project?.id, projectURL.path)
        last.targetKind = .symbol
        last.symbolText = "_main"
        let ran = try await last.runDisassembly()
        XCTAssertTrue(ran)
        XCTAssertEqual(
            sessions.load(),
            WorkbenchSession(
                documentKind: .project,
                path: projectURL.path,
                target: WorkbenchSession.Target(kind: .symbol, value: "_main", limit: 1000),
                selectedAddress: Self.main
            )
        )

        // The next launch.
        let servers = SessionServers()
        let store = makeStore(servers)
        let result = await store.restoreLastSession()

        XCTAssertEqual(result, .restored)
        XCTAssertNil(store.bannerMessage)
        XCTAssertFalse(store.isBusy)

        // A server bound to the folder, and no upload.
        XCTAssertEqual(servers.servers.count, 2)
        let bound = servers.servers[1]
        XCTAssertEqual(bound.startedProjects, [projectURL.path])
        let client = try XCTUnwrap(servers.client(of: bound))
        let uploads = await client.uploads
        let sessionRequests = await client.sessionRequests
        XCTAssertEqual(uploads, [])
        XCTAssertEqual(sessionRequests, 1)
        XCTAssertEqual(store.project?.id, projectURL.path)
        XCTAssertNil(store.selectedFileURL)

        // The symbol with its limit.
        let decodes = await client.disassemblyRequests
        XCTAssertEqual(decodes.map(\.target.kind), [.section, .symbol])
        XCTAssertEqual(decodes.map(\.target.value), ["__TEXT:__text", "_main"])
        XCTAssertEqual(decodes.map(\.window.limit), ["0x3e8", "0x3e8"])
        XCTAssertEqual(store.disassembly?.target, "_main")
        XCTAssertEqual(store.targetKind, .symbol)
        XCTAssertEqual(store.symbolText, "_main")
        XCTAssertEqual(store.selectedInstructionAddress, Self.main)
        XCTAssertEqual(store.surfaceMode, .disassembly)
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertEqual(store.forwardAddressRoutes, [])

        // The limit was the default one, so the field still follows the
        // preference.
        XCTAssertEqual(store.limitText, "1000")
        store.preferences.setDefaultDecodeLimit(500)
        XCTAssertEqual(store.limitText, "500")

        store.showBanner("cannot read \(projectURL.path)/project.db")
        let report = store.diagnosticsReport
        XCTAssertTrue(report.contains("Banner: cannot read [omitted-path]/project.db"), report)
        XCTAssertFalse(report.contains(directory.path), report)
    }

    // MARK: - A session that cannot be reopened

    @MainActor
    func testGoneBinaryStartsEmptyAndSaysSoOnce() async {
        let sessions = SessionStore(defaults: defaults)
        let missing = directory.appendingPathComponent("missing", isDirectory: false)
        sessions.save(
            WorkbenchSession(
                documentKind: .binary,
                path: missing.path,
                target: WorkbenchSession.Target(kind: .address, value: "0x1000004b8", limit: 250),
                surface: "hex",
                back: [Self.textStart]
            )
        )

        let servers = SessionServers()
        let store = makeStore(servers)
        let result = await store.restoreLastSession()

        XCTAssertEqual(result, .documentGone)
        XCTAssertEqual(
            store.bannerMessage,
            "Could not reopen the last session. The binary missing was moved or deleted."
        )
        XCTAssertNil(store.loadedImage)
        XCTAssertNil(store.selectedFileURL)
        XCTAssertEqual(store.surfaceMode, .disassembly)
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertFalse(store.isBusy)
        XCTAssertEqual(servers.servers[0].startedProjects, [], "no server was started")
        XCTAssertEqual(servers.clientCount, 0)

        // The path of the file that is gone stays out of the report.
        store.showBanner("no such file: \(missing.path)")
        let report = store.diagnosticsReport
        XCTAssertTrue(report.contains("Banner: no such file: [omitted-path]"), report)
        XCTAssertFalse(report.contains(directory.path), report)

        // The next launch has nothing to say.
        XCTAssertNil(sessions.load())
        let next = makeStore(SessionServers())
        let nextResult = await next.restoreLastSession()
        XCTAssertEqual(nextResult, .nothingStored)
        XCTAssertNil(next.bannerMessage)
    }

    /// A binary whose folder is not there either, as on a disk that is
    /// not connected, keeps its session. Each launch says so, and a
    /// launch with the folder back reopens the binary.
    @MainActor
    func testBinaryInAFolderThatIsNotThereKeepsItsSession() async throws {
        let sessions = SessionStore(defaults: defaults)
        let holder = directory.appendingPathComponent("unplugged", isDirectory: true)
        let missing = holder.appendingPathComponent("hello", isDirectory: false)
        let saved = WorkbenchSession(
            documentKind: .binary,
            path: missing.path,
            target: WorkbenchSession.Target(kind: .address, value: "0x1000004b8")
        )
        sessions.save(saved)
        let banner = "Could not reopen the last session. "
            + "The folder that holds the binary hello is not available now."

        let servers = SessionServers()
        let store = makeStore(servers)
        let result = await store.restoreLastSession()

        XCTAssertEqual(result, .documentUnavailable)
        XCTAssertEqual(store.bannerMessage, banner)
        XCTAssertNil(store.loadedImage)
        XCTAssertFalse(store.isBusy)
        XCTAssertEqual(servers.clientCount, 0)
        XCTAssertEqual(sessions.load(), saved, "the session is kept")

        store.showBanner("no such file: \(missing.path)")
        let report = store.diagnosticsReport
        XCTAssertTrue(report.contains("Banner: no such file: [omitted-path]"), report)
        XCTAssertFalse(report.contains(directory.path), report)

        // The next launch without the folder says the same.
        let next = makeStore(SessionServers())
        let nextResult = await next.restoreLastSession()
        XCTAssertEqual(nextResult, .documentUnavailable)
        XCTAssertEqual(next.bannerMessage, banner)
        XCTAssertEqual(sessions.load(), saved)

        // With the folder back, the binary is reopened at its place.
        try FileManager.default.createDirectory(at: holder, withIntermediateDirectories: true)
        try Data([0xCF, 0xFA, 0xED, 0xFE]).write(to: missing)
        let later = makeStore(SessionServers())
        let laterResult = await later.restoreLastSession()
        XCTAssertEqual(laterResult, .restored)
        XCTAssertNil(later.bannerMessage)
        XCTAssertEqual(later.selectedFileURL?.path, missing.path)
        XCTAssertEqual(later.disassembly?.target, "0x1000004b8")
        XCTAssertEqual(later.selectedInstructionAddress, Self.main)
    }

    /// A project is a folder and a binary is a file. What is there as
    /// the other kind is gone.
    @MainActor
    func testFileInPlaceOfAProjectFolderCountsAsGone() async {
        let sessions = SessionStore(defaults: defaults)

        sessions.save(WorkbenchSession(documentKind: .project, path: binaryURL.path))
        let first = makeStore(SessionServers())
        let firstResult = await first.restoreLastSession()
        XCTAssertEqual(firstResult, .documentGone)
        XCTAssertEqual(
            first.bannerMessage,
            "Could not reopen the last session. The project hello was moved or deleted."
        )
        XCTAssertNil(first.loadedImage)
        XCTAssertNil(sessions.load())

        sessions.save(WorkbenchSession(documentKind: .binary, path: projectURL.path))
        let second = makeStore(SessionServers())
        let secondResult = await second.restoreLastSession()
        XCTAssertEqual(secondResult, .documentGone)
        XCTAssertEqual(
            second.bannerMessage,
            "Could not reopen the last session. The binary sample.damsel was moved or deleted."
        )
        XCTAssertNil(second.loadedImage)
        XCTAssertNil(sessions.load())
    }

    /// A place that cannot be decoded leaves the binary open at its
    /// start, with the controls of that listing.
    @MainActor
    func testPlaceThatCannotBeShownOpensAtTheStart() async throws {
        let sessions = SessionStore(defaults: defaults)
        sessions.save(
            WorkbenchSession(
                documentKind: .binary,
                path: binaryURL.path,
                target: WorkbenchSession.Target(kind: .symbol, value: "_gone", limit: 250),
                selectedAddress: Self.main,
                surface: "hex",
                filter: "ret",
                back: [Self.far],
                forward: [Self.main]
            )
        )

        let servers = SessionServers()
        let store = makeStore(servers)
        let result = await store.restoreLastSession()

        XCTAssertEqual(result, .openedAtStart)
        let client = try XCTUnwrap(servers.client(of: servers.servers[0]))
        let decodes = await client.disassemblyRequests
        XCTAssertEqual(decodes.map(\.target.value), ["__TEXT:__text", "_gone"])
        XCTAssertEqual(store.bannerMessage, "The Damsel server returned a non-HTTP response.")
        XCTAssertEqual(store.selectedFileURL?.path, binaryURL.path)
        XCTAssertEqual(store.disassembly?.target, "__TEXT:__text")
        XCTAssertEqual(store.selectedInstructionAddress, Self.textStart)
        XCTAssertEqual(store.targetKind, .section)
        XCTAssertEqual(store.selectedSection, "__TEXT:__text")
        XCTAssertEqual(store.symbolText, "")
        XCTAssertEqual(store.limitText, "1000")
        XCTAssertFalse(store.disassemblyNeedsRefresh)
        XCTAssertEqual(store.instructionFilterText, "")
        XCTAssertEqual(store.surfaceMode, .disassembly)
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertEqual(store.forwardAddressRoutes, [])
        XCTAssertFalse(store.isBusy)
        // The limit field follows the preference again.
        store.preferences.setDefaultDecodeLimit(500)
        XCTAssertEqual(store.limitText, "500")

        // A section that the binary has not needs no request.
        sessions.save(
            WorkbenchSession(
                documentKind: .binary,
                path: binaryURL.path,
                target: WorkbenchSession.Target(kind: .section, value: "__TEXT:__stubs", limit: 250),
                surface: "graph"
            )
        )
        let otherServers = SessionServers()
        let other = makeStore(otherServers)
        let otherResult = await other.restoreLastSession()

        XCTAssertEqual(otherResult, .openedAtStart)
        let otherClient = try XCTUnwrap(otherServers.client(of: otherServers.servers[0]))
        let otherDecodes = await otherClient.disassemblyRequests
        XCTAssertEqual(otherDecodes.map(\.target.value), ["__TEXT:__text"])
        XCTAssertNil(other.bannerMessage)
        XCTAssertEqual(other.selectedSection, "__TEXT:__text")
        XCTAssertEqual(other.limitText, "500", "the default limit of the preferences")
        XCTAssertEqual(other.surfaceMode, .disassembly)
    }

    /// Cancel while the place is decoded leaves the binary open at its
    /// start, with the controls of that listing, and that is what is
    /// stored.
    @MainActor
    func testCancelWhileThePlaceIsDecodedOpensAtTheStart() async throws {
        let sessions = SessionStore(defaults: defaults)
        sessions.save(
            WorkbenchSession(
                documentKind: .binary,
                path: binaryURL.path,
                target: WorkbenchSession.Target(kind: .symbol, value: "_main", limit: 250),
                selectedAddress: Self.mainSecondRow,
                surface: "hex",
                filter: "nop",
                back: [Self.far]
            )
        )
        let servers = SessionServers()
        servers.held = [.symbolDecode]
        let store = makeStore(servers)

        let restore = Task { await store.restoreLastSession() }
        let waits = await waitUntil {
            guard let client = servers.client(of: servers.servers[0]) else {
                return false
            }
            return await client.isWaiting(.symbolDecode)
        }
        XCTAssertTrue(waits, "the decode of the place must wait for its answer")
        XCTAssertTrue(store.isBusy)
        XCTAssertEqual(store.symbolText, "_main")

        store.cancelCurrentOperation()
        let result = await restore.value

        XCTAssertEqual(result, .openedAtStart)
        XCTAssertEqual(store.statusText, "Canceled")
        XCTAssertNil(store.bannerMessage, "a cancelled decode is not an error")
        XCTAssertFalse(store.isBusy)
        XCTAssertEqual(store.disassembly?.target, "__TEXT:__text")
        XCTAssertEqual(store.targetKind, .section)
        XCTAssertEqual(store.selectedSection, "__TEXT:__text")
        XCTAssertEqual(store.symbolText, "")
        XCTAssertEqual(store.limitText, "1000")
        XCTAssertFalse(store.disassemblyNeedsRefresh)
        XCTAssertEqual(store.instructionFilterText, "")
        XCTAssertEqual(store.surfaceMode, .disassembly)
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertEqual(
            sessions.load(),
            WorkbenchSession(
                documentKind: .binary,
                path: binaryURL.path,
                target: WorkbenchSession.Target(kind: .section, value: "__TEXT:__text", limit: 1000),
                selectedAddress: Self.textStart
            )
        )
    }

    // MARK: - A newer open wins

    /// A project that the user opens while the launch still waits for
    /// the server of the last project stays as the user opened it. It
    /// is stored at once, also while the launch has not ended, so a
    /// quit in that time keeps it.
    @MainActor
    func testNewerProjectWinsOverTheLaunch() async throws {
        let sessions = SessionStore(defaults: defaults)
        let lastPath = projectURL.path
        sessions.save(
            WorkbenchSession(
                documentKind: .project,
                path: lastPath,
                target: WorkbenchSession.Target(kind: .symbol, value: "_main", limit: 250),
                selectedAddress: Self.main,
                surface: "hex",
                filter: "nop",
                back: [Self.far]
            )
        )
        let expected = WorkbenchSession(
            documentKind: .project,
            path: otherProjectURL.path,
            target: WorkbenchSession.Target(kind: .section, value: "__TEXT:__text", limit: 1000),
            selectedAddress: Self.textStart
        )
        let servers = SessionServers()
        servers.startGate.hold(lastPath)
        let store = makeStore(servers)

        let restore = Task { await store.restoreLastSession() }
        let waits = await waitUntil { servers.startGate.isWaiting(lastPath) }
        XCTAssertTrue(waits, "the server of the last project must be starting")

        await store.openProject(otherProjectURL)
        XCTAssertEqual(store.project?.id, otherProjectURL.path)
        XCTAssertEqual(sessions.load(), expected, "stored while the launch still waits")

        servers.startGate.release(lastPath)
        let result = await restore.value

        XCTAssertEqual(result, .notOpened)
        XCTAssertEqual(servers.servers.count, 3)
        XCTAssertEqual(servers.servers[1].startedProjects, [lastPath])
        XCTAssertEqual(servers.servers[2].startedProjects, [otherProjectURL.path])
        XCTAssertEqual(store.project?.id, otherProjectURL.path)
        let client = try XCTUnwrap(servers.client(of: servers.servers[2]))
        let decodes = await client.disassemblyRequests
        XCTAssertEqual(decodes.map(\.target.value), ["__TEXT:__text"], "the place was not decoded")
        XCTAssertEqual(store.disassembly?.target, "__TEXT:__text")
        XCTAssertEqual(store.targetKind, .section)
        XCTAssertEqual(store.symbolText, "")
        XCTAssertEqual(store.limitText, "1000")
        XCTAssertEqual(store.selectedInstructionAddress, Self.textStart)
        XCTAssertEqual(store.instructionFilterText, "")
        XCTAssertEqual(store.surfaceMode, .disassembly)
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertNil(store.bannerMessage)
        XCTAssertFalse(store.isBusy)
        XCTAssertEqual(sessions.load(), expected)
    }

    /// A binary that the user opens while the launch still reopens the
    /// last one stays as the user opened it: no place, no stacks and no
    /// surface of the last session.
    @MainActor
    func testNewerOpenWinsOverTheLaunch() async throws {
        let sessions = SessionStore(defaults: defaults)
        sessions.save(
            WorkbenchSession(
                documentKind: .binary,
                path: binaryURL.path,
                target: WorkbenchSession.Target(kind: .address, value: "0x1000004b8", limit: 250),
                selectedAddress: Self.mainSecondRow,
                surface: "hex",
                filter: "nop",
                back: [Self.textStart],
                forward: [Self.far]
            )
        )
        let servers = SessionServers()
        servers.held = [.upload]
        let store = makeStore(servers)

        let restore = Task { await store.restoreLastSession() }
        let waits = await waitUntil {
            guard let client = servers.client(of: servers.servers[0]) else {
                return false
            }
            return await client.isWaiting(.upload)
        }
        XCTAssertTrue(waits, "the upload of the last binary must wait for its answer")
        let client = try XCTUnwrap(servers.client(of: servers.servers[0]))

        let load = Task { await store.loadFile(otherBinaryURL) }
        let bothAsked = await waitUntil { await client.uploads.count == 2 }
        XCTAssertTrue(bothAsked, "the upload of the other binary must be asked for")

        await client.release(.upload)
        let result = await restore.value
        await load.value

        XCTAssertEqual(result, .notOpened)
        XCTAssertEqual(store.selectedFileURL, otherBinaryURL)
        XCTAssertEqual(store.loadedImage?.fileName, "other")
        let decodes = await client.disassemblyRequests
        XCTAssertEqual(decodes.map(\.target.value), ["__TEXT:__text"], "the place was not decoded")
        XCTAssertEqual(store.disassembly?.target, "__TEXT:__text")
        XCTAssertEqual(store.selectedInstructionAddress, Self.textStart)
        XCTAssertEqual(store.limitText, "1000")
        XCTAssertEqual(store.instructionFilterText, "")
        XCTAssertEqual(store.surfaceMode, .disassembly)
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertEqual(store.forwardAddressRoutes, [])
        XCTAssertNil(store.bannerMessage)
        XCTAssertFalse(store.isBusy)

        // The session is what the user opened.
        XCTAssertEqual(
            sessions.load(),
            WorkbenchSession(
                documentKind: .binary,
                path: otherBinaryURL.path,
                target: WorkbenchSession.Target(kind: .section, value: "__TEXT:__text", limit: 1000),
                selectedAddress: Self.textStart
            )
        )
    }

    // MARK: - Open Recent

    @MainActor
    func testOpenProjectIsRecordedForOpenRecent() async {
        var recentDocuments: [URL] = []
        let store = makeStore(SessionServers(), recordRecentDocument: { recentDocuments.append($0) })

        await store.openProject(projectURL)

        XCTAssertEqual(store.project?.id, projectURL.path)
        XCTAssertEqual(recentDocuments, [projectURL])
    }

    /// Open Recent opens a folder as a project and a file as a binary.
    @MainActor
    func testOpenRecentOpensAFolderAsAProject() async throws {
        let servers = SessionServers()
        var recentDocuments: [URL] = []
        let store = makeStore(servers, recordRecentDocument: { recentDocuments.append($0) })

        await store.openRecent(projectURL)

        XCTAssertEqual(servers.servers.count, 2)
        XCTAssertEqual(servers.servers[1].startedProjects, [projectURL.path])
        XCTAssertEqual(store.project?.id, projectURL.path)
        XCTAssertNil(store.selectedFileURL)
        XCTAssertEqual(store.disassembly?.target, "__TEXT:__text")
        let projectClient = try XCTUnwrap(servers.client(of: servers.servers[1]))
        let projectUploads = await projectClient.uploads
        XCTAssertEqual(projectUploads, [], "a project needs no upload")

        await store.openRecent(binaryURL)

        XCTAssertEqual(servers.servers.count, 3)
        XCTAssertEqual(servers.servers[2].startedProjects, [nil])
        let client = try XCTUnwrap(servers.client(of: servers.servers[2]))
        let uploads = await client.uploads
        XCTAssertEqual(uploads, [binaryURL.path])
        XCTAssertNil(store.project)
        XCTAssertEqual(store.selectedFileURL, binaryURL)
        XCTAssertEqual(recentDocuments, [projectURL, binaryURL])
        XCTAssertNil(store.bannerMessage)
    }

    // MARK: - Fixtures

    /// A stored session without a listing, as JSON.
    private static func sessionJSON(path: String, version: Int = 1, documentKind: String = "binary") -> String {
        """
        {"version":\(version),"documentKind":"\(documentKind)","path":"\(path)","surface":"disassembly",
         "showsPseudocodeSplit":false,"filter":"","back":[],"forward":[]}
        """
    }

    /// A store whose servers and clients are the stand-ins of `servers`,
    /// with the defaults of the test. Its first server is not started
    /// yet and it has no client, as at the launch of the app.
    @MainActor
    private func makeStore(
        _ servers: SessionServers,
        recordRecentDocument: @escaping (URL) -> Void = { _ in }
    ) -> WorkbenchStore {
        makeStore(servers, defaults: defaults, recordRecentDocument: recordRecentDocument)
    }

    @MainActor
    private func makeStore(
        _ servers: SessionServers,
        defaults: UserDefaults?,
        recordRecentDocument: @escaping (URL) -> Void = { _ in }
    ) -> WorkbenchStore {
        WorkbenchStore(
            serverProcess: servers.makeServer(),
            client: nil,
            recordRecentDocument: recordRecentDocument,
            defaults: defaults,
            makeServerProcess: { servers.makeServer() },
            makeClient: { servers.makeClient(for: $0) }
        )
    }
}

// MARK: - Stand-ins

/// Waits until `condition` holds, for about two seconds at most.
private func waitUntil(_ condition: @MainActor () async -> Bool) async -> Bool {
    for _ in 0..<2000 {
        if await condition() {
            return true
        }
        try? await Task.sleep(nanoseconds: 1_000_000)
    }
    return await condition()
}

/// A request that a stand-in client can keep waiting for its answer.
private enum SessionHeldRequest: Hashable, Sendable {
    case upload
    /// The decode of a symbol target.
    case symbolDecode
}

/// The project folders whose server does not get ready until the
/// folder is released. The state is behind a lock, because a start
/// reads it off the main thread.
private final class SessionStartGate: @unchecked Sendable {
    private let lock = NSLock()
    private var held: Set<String> = []
    private var waiting: Set<String> = []

    func hold(_ path: String) {
        lock.withLock { _ = held.insert(path) }
    }

    func release(_ path: String) {
        lock.withLock { _ = held.remove(path) }
    }

    func isHeld(_ path: String) -> Bool {
        lock.withLock { held.contains(path) }
    }

    func isWaiting(_ path: String) -> Bool {
        lock.withLock { waiting.contains(path) }
    }

    func setWaiting(_ path: String, _ waits: Bool) {
        lock.withLock {
            if waits {
                _ = waiting.insert(path)
            } else {
                _ = waiting.remove(path)
            }
        }
    }
}

/// The image of the stand-in servers: one section of code.
private func sessionSampleImage(fileName: String) -> ImageUploadResponse {
    ImageUploadResponse(
        imageId: "1",
        fileName: fileName,
        architecture: "arm64",
        entryPoint: 0x1000004b8,
        sections: [
            SectionSummary(
                name: "__TEXT:__text",
                shortName: "__text",
                segmentName: "__TEXT",
                address: 0x100000460,
                size: 0x200,
                executable: true
            ),
        ],
        defaultSection: "__TEXT:__text"
    )
}

/// Makes the servers and the clients of a store and keeps them, so a
/// test sees which server was started with which project and which
/// client was asked for what.
private final class SessionServers {
    /// The requests that the clients made from now on keep waiting.
    var held: Set<SessionHeldRequest> = []
    /// Holds the start of the servers of chosen project folders.
    let startGate = SessionStartGate()
    private(set) var servers: [SessionServer] = []
    private var clients: [URL: SessionClient] = [:]

    var clientCount: Int {
        clients.count
    }

    func makeServer() -> SessionServer {
        let url = URL(string: "http://127.0.0.1:\(32_000 + servers.count)/")!
        let server = SessionServer(url: url, gate: startGate)
        servers.append(server)
        return server
    }

    /// The client for the server at `url`. A server that was started
    /// with a folder is bound to a project whose id is the path of that
    /// folder.
    func makeClient(for url: URL) -> SessionClient {
        var bound: String?
        if let server = servers.first(where: { $0.url == url }), let last = server.startedProjects.last {
            bound = last
        }
        let project = bound.map { path in
            ProjectSession(id: path, name: "sample", sources: [], image: sessionSampleImage(fileName: "sample"))
        }
        let client = SessionClient(session: SessionResponse(project: project), holding: held)
        clients[url] = client
        return client
    }

    func client(of server: SessionServer) -> SessionClient? {
        clients[server.url]
    }
}

/// A server that starts at once, or for a folder that the gate holds,
/// when the folder is released or after about five seconds. It keeps
/// the project of each start. The store can stop a server from another
/// thread than the one that starts it, so the state is behind a lock.
private final class SessionServer: DamselServerStarting, @unchecked Sendable {
    let url: URL
    private let gate: SessionStartGate
    private let lock = NSLock()
    private var projects: [String?] = []

    init(url: URL, gate: SessionStartGate) {
        self.url = url
        self.gate = gate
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
        if let path, gate.isHeld(path) {
            gate.setWaiting(path, true)
            var turns = 0
            while gate.isHeld(path), turns < 5000 {
                try? await Task.sleep(nanoseconds: 1_000_000)
                turns += 1
            }
            gate.setWaiting(path, false)
        }
        return url
    }

    func stop() {}
}

/// Answers as one server does: the session it was started with, an
/// upload with an image named as the file, a section decode with three
/// rows from the start of the code, a symbol decode with three rows
/// from `_main`, and an address decode with three rows from the
/// address. The symbol `_gone` is refused. It keeps every request. An
/// upload or the decode of a symbol can be made to wait until it is
/// released or cancelled, for about five seconds at most.
private actor SessionClient: WorkbenchAPIClient {
    private let session: SessionResponse
    /// The requests that wait until `release`.
    private var held: Set<SessionHeldRequest>
    private var waiting: Set<SessionHeldRequest> = []
    private(set) var uploads: [String] = []
    private(set) var sessionRequests = 0
    private(set) var disassemblyRequests: [DisasmAPIRequest] = []

    init(session: SessionResponse, holding held: Set<SessionHeldRequest>) {
        self.session = session
        self.held = held
    }

    func release(_ request: SessionHeldRequest) {
        held.remove(request)
    }

    func isWaiting(_ request: SessionHeldRequest) -> Bool {
        waiting.contains(request)
    }

    /// Waits while `request` is held, for about five seconds at most.
    /// A cancelled wait throws.
    private func waitWhileHeld(_ request: SessionHeldRequest) async throws {
        guard held.contains(request) else {
            return
        }
        waiting.insert(request)
        defer { waiting.remove(request) }
        var turns = 0
        while held.contains(request), turns < 5000 {
            try await Task.sleep(nanoseconds: 1_000_000)
            turns += 1
        }
    }

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        uploads.append(fileURL.path)
        try await waitWhileHeld(.upload)
        return sessionSampleImage(fileName: fileURL.lastPathComponent)
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        disassemblyRequests.append(payload)
        let first: UInt64
        switch payload.target.kind {
        case .address:
            first = AddressValue(text: payload.target.value)?.rawValue ?? 0x100000460
        case .symbol:
            guard payload.target.value != "_gone" else {
                throw DamselClientError.invalidResponse
            }
            try await waitWhileHeld(.symbolDecode)
            first = 0x1000004b8
        case .section:
            first = 0x100000460
        }
        let rows: [UInt64] = [first, first + 4, first + 8]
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
          "end_address": \(rows[2] + 4),
          "instruction_count": \(rows.count),
          "stop_reason": "limit",
          "instructions": [\(instructions)]
        }
        """
        return try JSONDecoder().decode(DisassemblyResponse.self, from: Data(json.utf8))
    }

    func serverSession() async throws -> SessionResponse {
        sessionRequests += 1
        return session
    }

    func projectFunctions(projectId: String, query: ProjectFunctionsQuery) async throws -> [ProjectFunction] {
        []
    }
}

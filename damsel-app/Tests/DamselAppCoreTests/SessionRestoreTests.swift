import Foundation
import XCTest
@testable import DamselAppCore

/// Reopening the last session at launch (MAC-F12): the stored session as
/// data, damaged and old data, the preference, the restore flow in the
/// store against stand-in servers and clients, a jump and Cancel while
/// the restored place decodes, the recent list with projects, and the
/// diagnostics report.
final class SessionRestoreTests: XCTestCase {
    private var defaults: UserDefaults!
    private var suiteName = ""
    private var directory: URL!

    override func setUpWithError() throws {
        try super.setUpWithError()
        suiteName = "damsel.tests.session.\(UUID().uuidString)"
        defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("damsel-session-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        defaults?.removePersistentDomain(forName: suiteName)
        defaults = nil
        if let directory {
            try? FileManager.default.removeItem(at: directory)
        }
        directory = nil
        try super.tearDownWithError()
    }

    // MARK: - The stored session as data

    func testSessionRoundTrip() throws {
        let session = StoredSession(
            kind: .project,
            path: "/damsel-tests/projects/sample.damsel",
            route: StoredSession.Route(kind: .address, value: "0x100000500", limit: 64),
            selectedAddress: 0xffff_fff0_0700_4000,
            surface: "graph",
            filter: "bl ",
            back: [0x100000460, 0xffff_fff0_0700_4000],
            forward: [0x100000700]
        )

        let data = try XCTUnwrap(session.encoded())
        XCTAssertEqual(StoredSession.decode(data), session)

        // The window of the listing and the place of the Hex surface.
        let windowed = StoredSession(
            kind: .binary,
            path: "/damsel-tests/bin/hello",
            route: StoredSession.Route(kind: .section, value: "__TEXT:__text", from: "0x100000500", to: "0x100000600"),
            surface: "hex",
            hexAddress: "0x100000470",
            hexLength: "64"
        )
        XCTAssertEqual(StoredSession.decode(try XCTUnwrap(windowed.encoded())), windowed)
        let bytes = StoredSession(
            kind: .binary,
            path: "/damsel-tests/bin/hello",
            route: StoredSession.Route(kind: .address, value: "0x100000500", bytes: "0x20")
        )
        XCTAssertEqual(StoredSession.decode(try XCTUnwrap(bytes.encoded())), bytes)
        let pseudocode = StoredSession(
            kind: .binary,
            path: "/damsel-tests/bin/hello",
            route: StoredSession.Route(kind: .section, value: "__TEXT:__text", limit: 1000),
            surface: "pseudocode",
            surfaceTarget: StoredSession.Target(kind: .symbol, value: "_helper")
        )
        XCTAssertEqual(StoredSession.decode(try XCTUnwrap(pseudocode.encoded())), pseudocode)

        // An address above 2^53 is kept as exact hex text.
        let text = String(decoding: data, as: UTF8.self)
        XCTAssertTrue(text.contains("\"0xfffffff007004000\""), text)
        XCTAssertTrue(text.contains("\"version\":1"), text)
        XCTAssertTrue(text.contains("\"path\":\"/damsel-tests/projects/sample.damsel\""), text)

        // Through the defaults database.
        session.save(to: defaults)
        XCTAssertEqual(StoredSession.read(from: defaults), session)
        StoredSession.clear(in: defaults)
        XCTAssertNil(StoredSession.read(from: defaults))
        XCTAssertNil(defaults.object(forKey: StoredSession.defaultsKey))
    }

    /// The surface target keeps the start of its function when the
    /// surface was asked for with one. Data from before the start was
    /// kept reads as a target without one, and so does a start that is
    /// not a number. A target without a start is written as before.
    func testSurfaceTargetKeepsTheFunctionStart() throws {
        let head: String = #"{"version":1,"kind":"binary","path":"/damsel-tests/bin/hello","#
            + #""surface":"pseudocode","filter":"","back":[],"forward":[],"#
        let plain = StoredSession.Target(kind: .symbol, value: "_main")
        let started = StoredSession.Target(kind: .symbol, value: "_main", functionStart: 0x100000700)
        XCTAssertNotEqual(plain, started)

        let old: String = head + #""surfaceTarget":{"kind":"symbol","value":"_main"}}"#
        XCTAssertEqual(StoredSession.decode(Data(old.utf8))?.surfaceTarget, plain)
        let damaged: String = head + #""surfaceTarget":{"kind":"symbol","value":"_main","start":"zz"}}"#
        XCTAssertEqual(StoredSession.decode(Data(damaged.utf8))?.surfaceTarget, plain)
        let kept: String = head + #""surfaceTarget":{"kind":"symbol","value":"_main","start":"0x100000700"}}"#
        XCTAssertEqual(StoredSession.decode(Data(kept.utf8))?.surfaceTarget, started)

        let session = StoredSession(
            kind: .binary,
            path: "/damsel-tests/bin/hello",
            surface: "pseudocode",
            surfaceTarget: started
        )
        let data = try XCTUnwrap(session.encoded())
        XCTAssertEqual(StoredSession.decode(data), session)
        let text = String(decoding: data, as: UTF8.self)
        XCTAssertTrue(text.contains("\"start\":\"0x100000700\""), text)

        var withoutStart = session
        withoutStart.surfaceTarget = plain
        let plainText = String(decoding: try XCTUnwrap(withoutStart.encoded()), as: UTF8.self)
        XCTAssertTrue(plainText.contains(#""surfaceTarget":{"kind":"symbol","value":"_main"}"#), plainText)
    }

    /// A path edited by hand with a slash at the end names the same
    /// folder as `URL.path` does.
    func testPathWithASlashAtTheEndIsTheSamePath() throws {
        let json = """
        {"version":1,"kind":"project","path":"/damsel-tests/projects/sample.damsel/",\
        "surface":"disassembly","filter":"","back":[],"forward":[]}
        """
        let session = try XCTUnwrap(StoredSession.decode(Data(json.utf8)))

        XCTAssertEqual(session.kind, .project)
        XCTAssertEqual(session.path, "/damsel-tests/projects/sample.damsel")
        XCTAssertEqual(session.location.path, "/damsel-tests/projects/sample.damsel")
        XCTAssertEqual(session.location.path, URL(fileURLWithPath: "/damsel-tests/projects/sample.damsel/").path)
        XCTAssertEqual(session.name, "sample.damsel")
        XCTAssertNil(session.route)
        XCTAssertNil(session.selectedAddress)

        XCTAssertEqual(StoredSession(kind: .binary, path: "/damsel-tests/bin/hello//").path, "/damsel-tests/bin/hello")
        XCTAssertEqual(StoredSession(kind: .binary, path: "/").path, "/")
    }

    /// Data that cannot be read, of another version, or of an app from
    /// before the version field counts as no session.
    func testDamagedAndOldDataCountsAsNoSession() {
        let tail: String = #""surface":"disassembly","filter":"","back":[],"forward":[]}"#
        let cases: [String] = [
            "not json",
            "{}",
            "[]",
            #"{"version":2,"kind":"binary","path":"/damsel-tests/bin/hello","# + tail,
            #"{"version":0,"kind":"binary","path":"/damsel-tests/bin/hello","# + tail,
            #"{"kind":"binary","path":"/damsel-tests/bin/hello","# + tail,
            #"{"version":1,"kind":"binary","path":"/damsel-tests/bin/hello"}"#,
            #"{"version":1,"kind":"folder","path":"/damsel-tests/bin/hello","# + tail,
            #"{"version":1,"kind":"binary","path":"","# + tail,
            #"{"version":1,"kind":"binary","path":"bin/hello","# + tail,
            #"{"version":1,"kind":"binary","path":"/damsel-tests/bin/hello","route":{"kind":"function","value":"_main"},"# + tail,
            #"{"version":1,"kind":"binary","path":"/damsel-tests/bin/hello","route":{"kind":"symbol","value":""},"# + tail,
            #"{"version":1,"kind":"binary","path":"/damsel-tests/bin/hello","surface":"disassembly","filter":"","back":[4096],"forward":[]}"#,
        ]
        for text in cases {
            XCTAssertNil(StoredSession.decode(Data(text.utf8)), text)
        }

        // Addresses that are not numbers are left out, the rest stays.
        let lenient: String = #"{"version":1,"kind":"binary","path":"/damsel-tests/bin/hello","selected":"zz","#
            + #""route":{"kind":"symbol","value":"_main","limit":0},"#
            + #""surface":"nowhere","filter":"","back":["0x10","zz","32"],"forward":[]}"#
        let session = StoredSession.decode(Data(lenient.utf8))
        XCTAssertEqual(session?.back, [0x10, 32])
        XCTAssertNil(session?.selectedAddress)
        XCTAssertEqual(session?.route, StoredSession.Route(kind: .symbol, value: "_main", limit: nil))
        XCTAssertEqual(session?.surface, "nowhere")
        XCTAssertNil(session?.hexAddress)
        XCTAssertNil(session?.hexLength)

        // A route from before From, To and Bytes were kept has none of
        // them. A window number that is not a number is left out, the
        // others read as request text.
        let window: String = #"{"version":1,"kind":"binary","path":"/damsel-tests/bin/hello","#
            + #""route":{"kind":"section","value":"__TEXT:__text","limit":64,"from":"zz","to":"4096","bytes":"0x20"},"#
            + #""surface":"disassembly","filter":"","back":[],"forward":[]}"#
        XCTAssertEqual(
            StoredSession.decode(Data(window.utf8))?.route,
            StoredSession.Route(kind: .section, value: "__TEXT:__text", limit: 64, from: nil, to: "0x1000", bytes: "0x20")
        )

        // The Hex place reads as request text and a decimal length; a
        // surface target of an unknown kind is left out.
        let shown: String = #"{"version":1,"kind":"binary","path":"/damsel-tests/bin/hello","#
            + #""surface":"hex","filter":"","back":[],"forward":[],"#
            + #""hexAddress":"4096","hexLength":"0x40","surfaceTarget":{"kind":"function","value":"_main"}}"#
        let shownSession = StoredSession.decode(Data(shown.utf8))
        XCTAssertEqual(shownSession?.hexAddress, "0x1000")
        XCTAssertEqual(shownSession?.hexLength, "64")
        XCTAssertNil(shownSession?.surfaceTarget)
        let empty: String = #"{"version":1,"kind":"binary","path":"/damsel-tests/bin/hello","#
            + #""surface":"hex","filter":"","back":[],"forward":[],"#
            + #""hexAddress":"zz","hexLength":"0","surfaceTarget":{"kind":"symbol","value":""}}"#
        let emptySession = StoredSession.decode(Data(empty.utf8))
        XCTAssertNotNil(emptySession)
        XCTAssertNil(emptySession?.hexAddress)
        XCTAssertNil(emptySession?.hexLength)
        XCTAssertNil(emptySession?.surfaceTarget)

        // A value of another type under the key reads as none.
        defaults.set("hello", forKey: StoredSession.defaultsKey)
        XCTAssertNil(StoredSession.read(from: defaults))
        defaults.set(Data("{".utf8), forKey: StoredSession.defaultsKey)
        XCTAssertNil(StoredSession.read(from: defaults))
    }

    // MARK: - The preference

    /// The preference is on by default. Only a stored flag turns it off:
    /// any other stored value counts as nothing stored.
    @MainActor
    func testReopenPreferenceIsOnByDefaultAndOnlyAFlagTurnsItOff() {
        XCTAssertTrue(PreferenceDefaults.reopenLastSession)
        XCTAssertTrue(PreferenceKey.all.contains(PreferenceKey.reopenLastSession))
        XCTAssertTrue(PreferenceStore().reopensLastSession)
        XCTAssertTrue(PreferenceStore(defaults: defaults).reopensLastSession)

        let others: [Any] = ["NO", "false", 0, 0.0, [false], ["on": false]]
        for value in others {
            defaults.set(value, forKey: PreferenceKey.reopenLastSession)
            XCTAssertTrue(PreferenceStore(defaults: defaults).reopensLastSession, "\(value)")
        }

        defaults.set(false, forKey: PreferenceKey.reopenLastSession)
        XCTAssertFalse(PreferenceStore(defaults: defaults).reopensLastSession)

        let preferences = PreferenceStore(defaults: defaults)
        preferences.setReopensLastSession(true)
        XCTAssertTrue(preferences.reopensLastSession)
        XCTAssertEqual(defaults.object(forKey: PreferenceKey.reopenLastSession) as? Bool, true)
        preferences.setReopensLastSession(false)
        XCTAssertFalse(PreferenceStore(defaults: defaults).reopensLastSession)

        preferences.restoreDefaults()
        XCTAssertTrue(preferences.reopensLastSession)
        XCTAssertNil(defaults.object(forKey: PreferenceKey.reopenLastSession))
    }

    // MARK: - The restore flow

    /// A binary comes back with its listing, the selected row, the
    /// limit, the surface and the Back stack, and Back goes to the place
    /// before. What is shown afterwards is stored again.
    @MainActor
    func testReopensABinaryAtTheSamePlace() async throws {
        let binary = try makeBinary()
        let stored = StoredSession(
            kind: .binary,
            path: binary.path,
            route: StoredSession.Route(kind: .symbol, value: "_main", limit: 64),
            selectedAddress: 0x1000004bc,
            surface: "hex",
            filter: "",
            back: [0x100000460],
            forward: [],
            hexAddress: "0x100000470",
            hexLength: "64"
        )
        stored.save(to: defaults)
        let servers = SessionServers()
        let store = makeStore(servers)

        let outcome = await store.restoreSessionAtLaunch(openedFile: false)

        XCTAssertEqual(outcome, .restored)
        XCTAssertNil(store.project)
        XCTAssertEqual(store.selectedFileURL?.path, binary.path)
        let client = try XCTUnwrap(servers.client(of: servers.servers[0]))
        let uploads = await client.uploads
        XCTAssertEqual(uploads, [binary.path])
        let decodes = await client.disassemblyRequests
        XCTAssertEqual(decodes.map(\.target.kind), [.section, .symbol])
        XCTAssertEqual(decodes.last?.target.value, "_main")
        XCTAssertEqual(decodes.last?.window.limit, "0x40")
        XCTAssertEqual(store.disassembly?.target, "_main")
        XCTAssertEqual(store.targetKind, .symbol)
        XCTAssertEqual(store.symbolText, "_main")
        XCTAssertEqual(store.limitText, "64")
        XCTAssertFalse(store.disassemblyNeedsRefresh, "the controls match the listing")
        XCTAssertEqual(store.selectedInstructionAddress, 0x1000004bc)
        XCTAssertEqual(store.surfaceMode, .hex)
        XCTAssertEqual(store.backAddressRoutes, [0x100000460])
        XCTAssertEqual(store.forwardAddressRoutes, [])
        // The Hex surface shows its bytes again, at its place.
        let hexRequests = await client.hexRequests
        XCTAssertEqual(hexRequests, ["0x100000470 64"])
        XCTAssertEqual(store.hexAddressText, "0x100000470")
        XCTAssertEqual(store.hexLengthText, "64")
        XCTAssertEqual(store.hexData?.address, "0x100000470")
        XCTAssertNil(store.bannerMessage)
        XCTAssertFalse(store.isBusy)
        XCTAssertEqual(StoredSession.read(from: defaults), stored, "what is shown is stored again")

        // A Hex place typed but not loaded is not what is shown.
        store.hexAddressText = "0x100000480"
        store.hexLengthText = "16"
        store.saveSession()
        XCTAssertEqual(StoredSession.read(from: defaults)?.hexAddress, "0x100000470")
        XCTAssertEqual(StoredSession.read(from: defaults)?.hexLength, "64")

        await store.navigateBack()
        XCTAssertEqual(store.disassembly?.target, "0x100000460")
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertEqual(store.forwardAddressRoutes.first, 0x1000004bc)
    }

    /// The acceptance case: a project at an address, in the split view,
    /// with a filter. The stored folder was edited by hand and ends with
    /// a slash.
    @MainActor
    func testReopensAProjectAsAProjectAtTheSamePlace() async throws {
        defaults.set(true, forKey: PseudocodeLink.splitDefaultsKey)
        let folder = try makeProjectFolder()
        let json = """
        {"version":1,"kind":"project","path":"\(folder.path)/",\
        "route":{"kind":"address","value":"0x100000500","limit":1000},"selected":"0x100000504",\
        "surface":"disassembly","filter":"nop","back":["0x100000460"],"forward":["0x100000700"]}
        """
        defaults.set(Data(json.utf8), forKey: StoredSession.defaultsKey)
        let servers = SessionServers()
        let store = makeStore(servers)

        let outcome = await store.restoreSessionAtLaunch(openedFile: false)

        XCTAssertEqual(outcome, .restored)
        XCTAssertEqual(servers.servers.count, 2)
        XCTAssertEqual(servers.servers[0].startedProjects, [], "the server without a project was not needed")
        XCTAssertEqual(servers.servers[1].startedProjects, [folder.path])
        XCTAssertEqual(store.project?.id, folder.path)
        XCTAssertNil(store.selectedFileURL)
        let client = try XCTUnwrap(servers.client(of: servers.servers[1]))
        let uploads = await client.uploads
        XCTAssertEqual(uploads, [], "a project needs no upload")
        let decodes = await client.disassemblyRequests
        XCTAssertEqual(decodes.map(\.target.value), ["__TEXT:__text", "0x100000500"])
        XCTAssertEqual(store.disassembly?.target, "0x100000500")
        XCTAssertEqual(store.targetKind, .address)
        XCTAssertEqual(store.limitText, "1000")
        XCTAssertFalse(store.disassemblyNeedsRefresh)
        XCTAssertEqual(store.selectedInstructionAddress, 0x100000504)
        XCTAssertEqual(store.instructionFilterText, "nop")
        XCTAssertTrue(store.isPseudocodeSplitVisible)
        XCTAssertEqual(store.backAddressRoutes, [0x100000460])
        XCTAssertEqual(store.forwardAddressRoutes, [0x100000700])
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(store.recentItems.items.first, RecentItem(kind: .project, path: folder.path))

        let saved = try XCTUnwrap(StoredSession.read(from: defaults))
        XCTAssertEqual(saved.kind, .project)
        XCTAssertEqual(saved.path, folder.path)
        XCTAssertEqual(saved.filter, "nop")

        // The paths stay out of the diagnostics report.
        store.showBanner("cannot read \(folder.path)/project.db")
        let report = store.diagnosticsReport
        XCTAssertFalse(report.contains(directory.path), report)

        await store.navigateBack()
        XCTAssertEqual(store.disassembly?.target, "0x100000460")
    }

    /// A stored binary whose folder is gone too, as a deleted build
    /// folder: the app starts empty, says so once, and the next launch
    /// says nothing.
    @MainActor
    func testMissingFileStartsEmptyAndSaysSoOnce() async throws {
        let gone = directory.appendingPathComponent("build", isDirectory: true).appendingPathComponent("hello")
        StoredSession(
            kind: .binary,
            path: gone.path,
            route: StoredSession.Route(kind: .section, value: "__TEXT:__text", limit: 1000)
        ).save(to: defaults)
        let servers = SessionServers()
        let store = makeStore(servers)

        let outcome = await store.restoreSessionAtLaunch(openedFile: false)

        XCTAssertEqual(outcome, .missing)
        XCTAssertEqual(store.bannerMessage, "The last session could not be reopened: hello is no longer there.")
        XCTAssertNil(store.loadedImage)
        XCTAssertFalse(store.isBusy)
        XCTAssertEqual(servers.servers.count, 1)
        XCTAssertEqual(servers.servers[0].startedProjects, [])
        XCTAssertNil(defaults.object(forKey: StoredSession.defaultsKey), "the session is gone after it was said")

        store.showBanner("cannot read \(gone.path)")
        let report = store.diagnosticsReport
        XCTAssertFalse(report.contains(directory.path), report)

        let next = makeStore(SessionServers())
        let nextOutcome = await next.restoreSessionAtLaunch(openedFile: false)
        XCTAssertEqual(nextOutcome, .nothingStored)
        XCTAssertNil(next.bannerMessage)
    }

    /// A missing project folder is said once too.
    @MainActor
    func testMissingProjectFolderStartsEmpty() async throws {
        let gone = directory.appendingPathComponent("gone.damsel", isDirectory: true)
        StoredSession(kind: .project, path: gone.path).save(to: defaults)
        let servers = SessionServers()
        let store = makeStore(servers)

        let outcome = await store.restoreSessionAtLaunch(openedFile: false)

        XCTAssertEqual(outcome, .missing)
        XCTAssertEqual(store.bannerMessage, "The last session could not be reopened: gone.damsel is no longer there.")
        XCTAssertNil(store.project)
        XCTAssertEqual(servers.servers.count, 1, "no server was started for the folder")
        XCTAssertNil(StoredSession.read(from: defaults))
    }

    @MainActor
    func testPreferenceOffStartsEmptyAndClearsTheSession() async throws {
        let binary = try makeBinary()
        StoredSession(kind: .binary, path: binary.path).save(to: defaults)
        defaults.set(false, forKey: PreferenceKey.reopenLastSession)
        let servers = SessionServers()
        let store = makeStore(servers)
        XCTAssertFalse(store.preferences.reopensLastSession)

        let outcome = await store.restoreSessionAtLaunch(openedFile: false)

        XCTAssertEqual(outcome, .turnedOff)
        XCTAssertNil(store.loadedImage)
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(servers.servers[0].startedProjects, [])
        XCTAssertNil(defaults.object(forKey: StoredSession.defaultsKey))
    }

    /// A file that opened the app wins over the last session. With the
    /// preference off the stored session is cleared as well.
    @MainActor
    func testLaunchWithAFileSkipsTheRestore() async throws {
        let binary = try makeBinary()
        StoredSession(kind: .binary, path: binary.path).save(to: defaults)
        let servers = SessionServers()
        let store = makeStore(servers)

        let outcome = await store.restoreSessionAtLaunch(openedFile: true)

        XCTAssertEqual(outcome, .openedFile)
        XCTAssertNil(store.loadedImage)
        XCTAssertEqual(servers.servers[0].startedProjects, [], "the restore loaded nothing")
        XCTAssertNotNil(StoredSession.read(from: defaults), "the file that opened takes its place once it shows")

        defaults.set(false, forKey: PreferenceKey.reopenLastSession)
        let off = makeStore(SessionServers())
        let offOutcome = await off.restoreSessionAtLaunch(openedFile: true)
        XCTAssertEqual(offOutcome, .turnedOff)
        XCTAssertNil(defaults.object(forKey: StoredSession.defaultsKey))
    }

    @MainActor
    func testDamagedSessionNeverBlocksTheLaunch() async throws {
        defaults.set(Data(#"{"version":1,"kind":"#.utf8), forKey: StoredSession.defaultsKey)
        let servers = SessionServers()
        let store = makeStore(servers)

        let outcome = await store.restoreSessionAtLaunch(openedFile: false)

        XCTAssertEqual(outcome, .nothingStored)
        XCTAssertNil(store.bannerMessage)
        XCTAssertNil(store.loadedImage)
        XCTAssertFalse(store.isBusy)
        XCTAssertEqual(servers.servers[0].startedProjects, [])
        XCTAssertNil(defaults.object(forKey: StoredSession.defaultsKey), "the damaged session is gone")
    }

    // MARK: - Newer actions win over the restore

    /// A jump while the restored place decodes, then Cancel: the
    /// controls go back to the listing that is on screen, and nothing of
    /// the stored place is applied halfway.
    @MainActor
    func testJumpThenCancelWhileThePlaceDecodesLeavesNoHalfRestore() async throws {
        let binary = try makeBinary()
        StoredSession(
            kind: .binary,
            path: binary.path,
            route: StoredSession.Route(kind: .address, value: "0x100000500", limit: 64),
            selectedAddress: 0x100000504,
            surface: "graph",
            filter: "nop",
            back: [0x100000700],
            forward: [0x100000800]
        ).save(to: defaults)
        let servers = SessionServers()
        servers.heldTargets = ["0x100000500", "0x100000600"]
        let store = makeStore(servers)

        let restore = Task { await store.restoreSessionAtLaunch(openedFile: false) }
        let placeWaits = await waitUntil {
            guard let client = servers.firstClient else {
                return false
            }
            return await client.isWaiting("0x100000500")
        }
        XCTAssertTrue(placeWaits)
        XCTAssertEqual(store.limitText, "64", "the restore owns the controls while it decodes")

        let jump = Task { await store.jump(to: 0x100000600) }
        let jumpWaits = await waitUntil {
            await servers.firstClient?.isWaiting("0x100000600") ?? false
        }
        XCTAssertTrue(jumpWaits)

        store.cancelCurrentOperation()
        let outcome = await restore.value
        await jump.value

        XCTAssertEqual(outcome, .interrupted)
        XCTAssertEqual(store.statusText, "Canceled")
        XCTAssertEqual(store.disassembly?.target, "__TEXT:__text")
        XCTAssertEqual(store.targetKind, .section)
        XCTAssertEqual(store.selectedSection, "__TEXT:__text")
        XCTAssertEqual(store.addressText, "")
        XCTAssertEqual(store.limitText, "1000")
        XCTAssertFalse(store.disassemblyNeedsRefresh, "the controls match the listing")
        XCTAssertEqual(store.selectedInstructionAddress, 0x100000460)
        XCTAssertEqual(store.instructionFilterText, "")
        XCTAssertEqual(store.surfaceMode, .disassembly)
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertEqual(store.forwardAddressRoutes, [])
        XCTAssertFalse(store.isBusy)

        // What is on screen is stored, not the place that did not come back.
        let saved = try XCTUnwrap(StoredSession.read(from: defaults))
        XCTAssertEqual(saved.route, StoredSession.Route(kind: .section, value: "__TEXT:__text", limit: 1000))
        XCTAssertEqual(saved.back, [])
        XCTAssertEqual(saved.filter, "")
    }

    /// A row selected in the first listing while the stored place
    /// decodes is newer than the stored view: the restore ends, and the
    /// stored row, filter, stacks and surface are not put back.
    @MainActor
    func testRowSelectedWhileThePlaceDecodesEndsTheRestore() async throws {
        let binary = try makeBinary()
        StoredSession(
            kind: .binary,
            path: binary.path,
            route: StoredSession.Route(kind: .address, value: "0x100000500", limit: 64),
            selectedAddress: 0x100000504,
            surface: "graph",
            filter: "nop",
            back: [0x100000700],
            forward: [0x100000800],
            surfaceTarget: StoredSession.Target(kind: .address, value: "0x100000500")
        ).save(to: defaults)
        let servers = SessionServers()
        servers.heldTargets = ["0x100000500"]
        let store = makeStore(servers)

        let restore = Task { await store.restoreSessionAtLaunch(openedFile: false) }
        let placeWaits = await waitUntil {
            await servers.firstClient?.isWaiting("0x100000500") ?? false
        }
        XCTAssertTrue(placeWaits)
        let row = try XCTUnwrap(store.disassembly?.instructions.first(where: { $0.address == 0x100000464 }))
        XCTAssertTrue(store.selectInstruction(row))

        await servers.firstClient?.release("0x100000500")
        let outcome = await restore.value

        XCTAssertEqual(outcome, .interrupted)
        XCTAssertEqual(store.disassembly?.target, "0x100000500", "the decode itself was not superseded")
        XCTAssertNotEqual(store.selectedInstructionAddress, 0x100000504)
        XCTAssertEqual(store.instructionFilterText, "")
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertEqual(store.forwardAddressRoutes, [])
        XCTAssertEqual(store.surfaceMode, .disassembly)
        let client = try XCTUnwrap(servers.firstClient)
        let graphs = await client.cfgRequests
        XCTAssertEqual(graphs.count, 0)
    }

    /// A filter typed while the stored place decodes ends the restore
    /// the same way, and the typed filter stays.
    @MainActor
    func testFilterTypedWhileThePlaceDecodesEndsTheRestore() async throws {
        let binary = try makeBinary()
        StoredSession(
            kind: .binary,
            path: binary.path,
            route: StoredSession.Route(kind: .address, value: "0x100000500", limit: 64),
            selectedAddress: 0x100000504,
            surface: "graph",
            back: [0x100000700],
            surfaceTarget: StoredSession.Target(kind: .address, value: "0x100000500")
        ).save(to: defaults)
        let servers = SessionServers()
        servers.heldTargets = ["0x100000500"]
        let store = makeStore(servers)

        let restore = Task { await store.restoreSessionAtLaunch(openedFile: false) }
        let placeWaits = await waitUntil {
            await servers.firstClient?.isWaiting("0x100000500") ?? false
        }
        XCTAssertTrue(placeWaits)
        store.instructionFilterText = "nop"

        await servers.firstClient?.release("0x100000500")
        let outcome = await restore.value

        XCTAssertEqual(outcome, .interrupted)
        XCTAssertEqual(store.instructionFilterText, "nop")
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertEqual(store.surfaceMode, .disassembly)
        let client = try XCTUnwrap(servers.firstClient)
        let graphs = await client.cfgRequests
        XCTAssertEqual(graphs.count, 0)
    }

    /// A jump that ends while the restored place still decodes wins: the
    /// late place is dropped with the rest of the stored view.
    @MainActor
    func testNewerJumpWinsOverTheRestore() async throws {
        let binary = try makeBinary()
        StoredSession(
            kind: .binary,
            path: binary.path,
            route: StoredSession.Route(kind: .address, value: "0x100000500", limit: 64),
            selectedAddress: 0x100000504,
            surface: "graph",
            filter: "nop",
            back: [0x100000700],
            forward: [0x100000800]
        ).save(to: defaults)
        let servers = SessionServers()
        servers.heldTargets = ["0x100000500"]
        let store = makeStore(servers)

        let restore = Task { await store.restoreSessionAtLaunch(openedFile: false) }
        let placeWaits = await waitUntil {
            await servers.firstClient?.isWaiting("0x100000500") ?? false
        }
        XCTAssertTrue(placeWaits)

        await store.jump(to: 0x100000600)
        await servers.firstClient?.release("0x100000500")
        let outcome = await restore.value

        XCTAssertEqual(outcome, .interrupted)
        XCTAssertEqual(store.disassembly?.target, "0x100000600")
        XCTAssertEqual(store.targetKind, .address)
        XCTAssertEqual(store.addressText, "0x100000600")
        XCTAssertEqual(store.limitText, "1000", "the jump decodes with the limit of the listing it left")
        XCTAssertFalse(store.disassemblyNeedsRefresh)
        XCTAssertEqual(store.selectedInstructionAddress, 0x100000600)
        XCTAssertEqual(store.backAddressRoutes, [0x100000460], "the Back entry of the jump, not the stored stack")
        XCTAssertEqual(store.forwardAddressRoutes, [])
        XCTAssertEqual(store.instructionFilterText, "")
        XCTAssertEqual(store.surfaceMode, .disassembly)
        XCTAssertNil(store.bannerMessage)

        // The limit field follows the default again.
        store.preferences.setDefaultDecodeLimit(250)
        XCTAssertEqual(store.limitText, "250")
    }

    /// Cancel while the restored project still reads its functions ends
    /// the restore: the stored place is not decoded and nothing of the
    /// stored view is applied.
    @MainActor
    func testCancelWhileTheProjectOpensEndsTheRestore() async throws {
        let folder = try makeProjectFolder()
        StoredSession(
            kind: .project,
            path: folder.path,
            route: StoredSession.Route(kind: .address, value: "0x100000500", limit: 64),
            selectedAddress: 0x100000504,
            surface: "graph",
            filter: "nop",
            back: [0x100000700]
        ).save(to: defaults)
        let servers = SessionServers()
        servers.heldTargets = ["functions"]
        let store = makeStore(servers)

        let restore = Task { await store.restoreSessionAtLaunch(openedFile: false) }
        let functionsWait = await waitUntil {
            await servers.firstClient?.isWaiting("functions") ?? false
        }
        XCTAssertTrue(functionsWait)
        XCTAssertEqual(store.disassembly?.target, "__TEXT:__text", "the first listing is on screen")

        store.cancelCurrentOperation()
        await servers.firstClient?.release("functions")
        let outcome = await restore.value

        XCTAssertEqual(outcome, .interrupted)
        let client = try XCTUnwrap(servers.firstClient)
        let decodes = await client.disassemblyRequests
        XCTAssertEqual(decodes.map(\.target.value), ["__TEXT:__text"], "the stored place is not decoded")
        XCTAssertEqual(store.disassembly?.target, "__TEXT:__text")
        XCTAssertEqual(store.limitText, "1000")
        XCTAssertEqual(store.selectedInstructionAddress, 0x100000460)
        XCTAssertEqual(store.instructionFilterText, "")
        XCTAssertEqual(store.surfaceMode, .disassembly)
        XCTAssertEqual(store.backAddressRoutes, [])
        XCTAssertEqual(store.project?.id, folder.path, "Cancel leaves the project open")
    }

    /// A row the user selects while the restored project still opens
    /// stays selected, and the restore ends there.
    @MainActor
    func testRowSelectedWhileTheProjectOpensWins() async throws {
        let folder = try makeProjectFolder()
        StoredSession(
            kind: .project,
            path: folder.path,
            route: StoredSession.Route(kind: .address, value: "0x100000500", limit: 64),
            selectedAddress: 0x100000504,
            surface: "graph"
        ).save(to: defaults)
        let servers = SessionServers()
        servers.heldTargets = ["functions"]
        let store = makeStore(servers)

        let restore = Task { await store.restoreSessionAtLaunch(openedFile: false) }
        let functionsWait = await waitUntil {
            await servers.firstClient?.isWaiting("functions") ?? false
        }
        XCTAssertTrue(functionsWait)
        let row = try XCTUnwrap(store.disassembly?.instructions.first(where: { $0.address == 0x100000464 }))
        XCTAssertTrue(store.selectInstruction(row))

        await servers.firstClient?.release("functions")
        let outcome = await restore.value

        XCTAssertEqual(outcome, .interrupted)
        XCTAssertEqual(store.selectedInstructionAddress, 0x100000464)
        XCTAssertEqual(store.disassembly?.target, "__TEXT:__text")
        XCTAssertEqual(store.surfaceMode, .disassembly)
    }

    /// A listing that had no limit comes back without one, not with the
    /// default limit of a newly opened binary.
    @MainActor
    func testListingWithoutALimitComesBackWithoutOne() async throws {
        let binary = try makeBinary()
        let stored = StoredSession(
            kind: .binary,
            path: binary.path,
            route: StoredSession.Route(kind: .address, value: "0x100000500", limit: nil),
            selectedAddress: 0x100000504
        )
        stored.save(to: defaults)
        let servers = SessionServers()
        let store = makeStore(servers)

        let outcome = await store.restoreSessionAtLaunch(openedFile: false)

        XCTAssertEqual(outcome, .restored)
        let client = try XCTUnwrap(servers.firstClient)
        let decodes = await client.disassemblyRequests
        XCTAssertEqual(decodes.map(\.target.value), ["__TEXT:__text", "0x100000500"])
        XCTAssertEqual(decodes.first?.window.limit, "0x3e8")
        XCTAssertNil(decodes.last?.window.limit)
        XCTAssertEqual(store.limitText, "")
        XCTAssertFalse(store.disassemblyNeedsRefresh)
        XCTAssertEqual(store.selectedInstructionAddress, 0x100000504)
        XCTAssertNil(StoredSession.read(from: defaults)?.route?.limit, "no limit is stored again")
        XCTAssertEqual(StoredSession.read(from: defaults), stored)

        // A new default limit does not reach a field the restore emptied.
        store.preferences.setDefaultDecodeLimit(250)
        XCTAssertEqual(store.limitText, "")
    }

    // MARK: - The window of the listing and the restored surface

    /// A section listing from an address on, and a listing bounded by
    /// bytes, come back with their window. A jump afterwards clears the
    /// window as before.
    @MainActor
    func testListingWindowComesBack() async throws {
        let binary = try makeBinary()
        let stored = StoredSession(
            kind: .binary,
            path: binary.path,
            route: StoredSession.Route(kind: .section, value: "__TEXT:__text", from: "0x100000500", to: "0x100000600"),
            selectedAddress: 0x100000464
        )
        stored.save(to: defaults)
        let servers = SessionServers()
        let store = makeStore(servers)

        let outcome = await store.restoreSessionAtLaunch(openedFile: false)

        XCTAssertEqual(outcome, .restored)
        let client = try XCTUnwrap(servers.firstClient)
        var decodes = await client.disassemblyRequests
        XCTAssertEqual(decodes.count, 2, "the first listing has no window, so the stored one is decoded")
        XCTAssertEqual(decodes.last?.target.value, "__TEXT:__text")
        XCTAssertEqual(decodes.last?.window.from, "0x100000500")
        XCTAssertEqual(decodes.last?.window.to, "0x100000600")
        XCTAssertNil(decodes.last?.window.limit)
        XCTAssertNil(decodes.last?.window.bytes)
        XCTAssertEqual(store.fromText, "0x100000500")
        XCTAssertEqual(store.toText, "0x100000600")
        XCTAssertEqual(store.limitText, "")
        XCTAssertFalse(store.disassemblyNeedsRefresh)
        XCTAssertEqual(store.selectedInstructionAddress, 0x100000464)
        XCTAssertEqual(StoredSession.read(from: defaults), stored, "the window is stored again")

        await store.jump(to: 0x100000700)
        decodes = await client.disassemblyRequests
        XCTAssertEqual(decodes.last?.target.value, "0x100000700")
        XCTAssertNil(decodes.last?.window.from)
        XCTAssertNil(decodes.last?.window.to)
        XCTAssertNil(decodes.last?.window.bytes)
        XCTAssertEqual(store.fromText, "")
        XCTAssertEqual(store.toText, "")
    }

    @MainActor
    func testListingBoundedByBytesComesBack() async throws {
        let binary = try makeBinary()
        StoredSession(
            kind: .binary,
            path: binary.path,
            route: StoredSession.Route(kind: .address, value: "0x100000500", bytes: "0x20")
        ).save(to: defaults)
        let servers = SessionServers()
        let store = makeStore(servers)

        let outcome = await store.restoreSessionAtLaunch(openedFile: false)

        XCTAssertEqual(outcome, .restored)
        let client = try XCTUnwrap(servers.firstClient)
        let decodes = await client.disassemblyRequests
        XCTAssertEqual(decodes.last?.target.value, "0x100000500")
        XCTAssertEqual(decodes.last?.window.bytes, "0x20")
        XCTAssertNil(decodes.last?.window.limit)
        XCTAssertEqual(store.bytesText, "0x20")
        XCTAssertEqual(store.limitText, "")
        XCTAssertFalse(store.disassemblyNeedsRefresh)
        XCTAssertEqual(StoredSession.read(from: defaults)?.route?.bytes, "0x20")
    }

    /// The Pseudocode surface is decompiled again for the restored
    /// listing, as its Decompile button does.
    @MainActor
    func testRestoredPseudocodeSurfaceIsLoaded() async throws {
        let binary = try makeBinary()
        StoredSession(
            kind: .binary,
            path: binary.path,
            route: StoredSession.Route(kind: .symbol, value: "_main", limit: 64),
            surface: "pseudocode",
            surfaceTarget: StoredSession.Target(kind: .symbol, value: "_main")
        ).save(to: defaults)
        let servers = SessionServers()
        let store = makeStore(servers)

        let outcome = await store.restoreSessionAtLaunch(openedFile: false)

        XCTAssertEqual(outcome, .restored)
        XCTAssertEqual(store.surfaceMode, .pseudocode)
        let client = try XCTUnwrap(servers.firstClient)
        let decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.map(\.target.kind), [.symbol])
        XCTAssertEqual(decompiles.first?.target.value, "_main")
        XCTAssertEqual(store.pseudocode?.function, "_main")
        XCTAssertNil(store.bannerMessage)
        XCTAssertFalse(store.isBusy)
        XCTAssertEqual(
            StoredSession.read(from: defaults)?.surfaceTarget,
            StoredSession.Target(kind: .symbol, value: "_main")
        )
    }

    /// The Graph surface is asked again for the function it showed,
    /// which is not the function of the listing.
    @MainActor
    func testRestoredGraphSurfaceIsLoaded() async throws {
        let binary = try makeBinary()
        StoredSession(
            kind: .binary,
            path: binary.path,
            route: StoredSession.Route(kind: .address, value: "0x100000500", limit: 64),
            surface: "graph",
            surfaceTarget: StoredSession.Target(kind: .symbol, value: "_helper")
        ).save(to: defaults)
        let servers = SessionServers()
        let store = makeStore(servers)

        let outcome = await store.restoreSessionAtLaunch(openedFile: false)

        XCTAssertEqual(outcome, .restored)
        XCTAssertEqual(store.surfaceMode, .graph)
        let client = try XCTUnwrap(servers.firstClient)
        let graphs = await client.cfgRequests
        XCTAssertEqual(graphs.map(\.target.kind), [.symbol])
        XCTAssertEqual(graphs.map(\.target.value), ["_helper"])
        XCTAssertEqual(store.cfg?.function, "_helper")
        XCTAssertEqual(store.disassembly?.target, "0x100000500")
        XCTAssertNil(store.bannerMessage)

        // A surface that showed nothing stays empty.
        StoredSession(
            kind: .binary,
            path: binary.path,
            route: StoredSession.Route(kind: .address, value: "0x100000500", limit: 64),
            surface: "graph"
        ).save(to: defaults)
        let emptyServers = SessionServers()
        let empty = makeStore(emptyServers)
        let emptyOutcome = await empty.restoreSessionAtLaunch(openedFile: false)
        XCTAssertEqual(emptyOutcome, .restored)
        XCTAssertEqual(empty.surfaceMode, .graph)
        let emptyClient = try XCTUnwrap(emptyServers.firstClient)
        let noGraphs = await emptyClient.cfgRequests
        XCTAssertEqual(noGraphs.count, 0)
        XCTAssertNil(empty.cfg)
    }

    /// A surface that was asked for with the start of its function, one
    /// of several functions of the name, is asked for with that start
    /// again, and the start is stored again.
    @MainActor
    func testRestoredGraphAsksForTheStoredFunctionStart() async throws {
        try await checkRestoredSurfaceAsksForTheStoredFunctionStart(.graph)
    }

    @MainActor
    func testRestoredPseudocodeAsksForTheStoredFunctionStart() async throws {
        try await checkRestoredSurfaceAsksForTheStoredFunctionStart(.pseudocode)
    }

    @MainActor
    private func checkRestoredSurfaceAsksForTheStoredFunctionStart(_ surface: WorkbenchStore.SurfaceMode) async throws {
        let binary = try makeBinary()
        let target = StoredSession.Target(kind: .symbol, value: "_helper", functionStart: 0x100000700)
        StoredSession(
            kind: .binary,
            path: binary.path,
            route: StoredSession.Route(kind: .address, value: "0x100000500", limit: 64),
            surface: surface.rawValue,
            surfaceTarget: target
        ).save(to: defaults)
        let servers = SessionServers()
        let store = makeStore(servers)

        let outcome = await store.restoreSessionAtLaunch(openedFile: false)

        XCTAssertEqual(outcome, .restored)
        XCTAssertEqual(store.surfaceMode, surface)
        let client = try XCTUnwrap(servers.firstClient)
        let requests: [DisasmAPIRequest]
        if surface == .graph {
            requests = await client.cfgRequests
        } else {
            requests = await client.decompileRequests
        }
        XCTAssertEqual(requests.map(\.target.value), ["_helper"])
        XCTAssertEqual(requests.map(\.window.from), ["0x100000700"])
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(store.currentSession?.surfaceTarget, target)
        store.saveSession()
        XCTAssertEqual(StoredSession.read(from: defaults)?.surfaceTarget, target, "the start is stored again")
    }

    /// Pseudocode of another function than the listing's, decompiled
    /// without a new listing, is stored with that function and comes
    /// back with it.
    @MainActor
    func testPseudocodeOfAnotherFunctionComesBack() async throws {
        let binary = try makeBinary()
        let first = makeStore(SessionServers())
        let none = await first.restoreSessionAtLaunch(openedFile: false)
        XCTAssertEqual(none, .nothingStored)
        await first.loadFile(binary)
        first.targetKind = .symbol
        first.symbolText = "_helper"
        first.showSurface(.pseudocode)
        await first.loadPseudocode()
        XCTAssertEqual(first.pseudocode?.function, "_helper")
        XCTAssertEqual(first.disassembly?.target, "__TEXT:__text", "the listing was not refreshed")
        first.saveSession()
        let saved = try XCTUnwrap(StoredSession.read(from: defaults))
        XCTAssertEqual(saved.route?.kind, .section)
        XCTAssertEqual(saved.surfaceTarget, StoredSession.Target(kind: .symbol, value: "_helper"))

        let servers = SessionServers()
        let store = makeStore(servers)
        let outcome = await store.restoreSessionAtLaunch(openedFile: false)

        XCTAssertEqual(outcome, .restored)
        let client = try XCTUnwrap(servers.firstClient)
        let decodes = await client.disassemblyRequests
        XCTAssertEqual(decodes.map(\.target.value), ["__TEXT:__text"])
        let decompiles = await client.decompileRequests
        XCTAssertEqual(decompiles.map(\.target.value), ["_helper"])
        XCTAssertEqual(store.pseudocode?.function, "_helper")
        XCTAssertEqual(store.disassembly?.target, "__TEXT:__text")
        XCTAssertEqual(StoredSession.read(from: defaults), saved)
    }

    /// Cancel while the restored surface loads drops its answer, as for
    /// the button of the surface.
    @MainActor
    func testCancelWhileTheRestoredSurfaceLoadsDropsIt() async throws {
        let binary = try makeBinary()
        StoredSession(
            kind: .binary,
            path: binary.path,
            route: StoredSession.Route(kind: .symbol, value: "_main", limit: 64),
            surface: "pseudocode",
            surfaceTarget: StoredSession.Target(kind: .symbol, value: "_main")
        ).save(to: defaults)
        let servers = SessionServers()
        servers.heldTargets = ["decompile"]
        let store = makeStore(servers)

        let restore = Task { await store.restoreSessionAtLaunch(openedFile: false) }
        let decompileWaits = await waitUntil {
            await servers.firstClient?.isWaiting("decompile") ?? false
        }
        XCTAssertTrue(decompileWaits)

        store.cancelCurrentOperation()
        await servers.firstClient?.release("decompile")
        let outcome = await restore.value

        XCTAssertEqual(outcome, .restored, "the place came back before the surface was asked")
        XCTAssertEqual(store.disassembly?.target, "_main")
        XCTAssertNil(store.pseudocode)
        XCTAssertNil(store.bannerMessage)
        XCTAssertEqual(store.statusText, "Canceled")
        XCTAssertFalse(store.isBusy)
    }

    // MARK: - Storing the session

    /// A change is stored by itself after a moment, and Quit stores at
    /// once.
    @MainActor
    func testSessionIsStoredWhenItChanges() async throws {
        let binary = try makeBinary()
        let defaults = self.defaults!
        let store = makeStore(SessionServers())
        let outcome = await store.restoreSessionAtLaunch(openedFile: false)
        XCTAssertEqual(outcome, .nothingStored)
        XCTAssertNil(StoredSession.read(from: defaults))

        await store.loadFile(binary)
        let storedBinary = await waitUntil {
            StoredSession.read(from: defaults)?.path == binary.path
        }
        XCTAssertTrue(storedBinary)

        store.showSurface(.graph)
        let storedSurface = await waitUntil {
            StoredSession.read(from: defaults)?.surface == "graph"
        }
        XCTAssertTrue(storedSurface)

        store.instructionFilterText = "nop"
        store.saveSession()
        XCTAssertEqual(StoredSession.read(from: defaults)?.filter, "nop")
        XCTAssertEqual(StoredSession.read(from: defaults)?.kind, .binary)
    }

    /// Before the launch decided about the last session nothing is
    /// stored, so an empty start does not wipe it.
    @MainActor
    func testNothingIsStoredBeforeTheLaunchDecided() throws {
        let binary = try makeBinary()
        let stored = StoredSession(kind: .binary, path: binary.path)
        stored.save(to: defaults)
        let store = makeStore(SessionServers())

        store.saveSession()

        XCTAssertEqual(StoredSession.read(from: defaults), stored)
    }

    // MARK: - Open Recent

    func testRecentListKeepsProjectsAndBinariesNewestFirst() {
        var recent = RecentItems()
        XCTAssertTrue(recent.isEmpty)
        recent.record(.binary, url: URL(fileURLWithPath: "/damsel-tests/bin/hello"))
        recent.record(.project, url: URL(fileURLWithPath: "/damsel-tests/projects/sample.damsel", isDirectory: true))
        recent.record(.binary, url: URL(fileURLWithPath: "/damsel-tests/bin/other"))
        recent.record(.binary, url: URL(fileURLWithPath: "/damsel-tests/bin/hello"))

        XCTAssertEqual(
            recent.items,
            [
                RecentItem(kind: .binary, path: "/damsel-tests/bin/hello"),
                RecentItem(kind: .binary, path: "/damsel-tests/bin/other"),
                RecentItem(kind: .project, path: "/damsel-tests/projects/sample.damsel"),
            ]
        )
        XCTAssertEqual(recent.items.map(\.menuTitle), ["hello", "other", "sample.damsel (project)"])
        XCTAssertEqual(recent.items[2].url.path, "/damsel-tests/projects/sample.damsel")

        // The folder with a slash at the end is the same entry.
        recent.record(.project, url: URL(fileURLWithPath: "/damsel-tests/projects/sample.damsel/"))
        XCTAssertEqual(recent.items.count, 3)
        XCTAssertEqual(recent.items.first, RecentItem(kind: .project, path: "/damsel-tests/projects/sample.damsel/"))
        XCTAssertEqual(recent.items.first?.path, "/damsel-tests/projects/sample.damsel")

        for index in 0..<15 {
            recent.record(.binary, url: URL(fileURLWithPath: "/damsel-tests/bin/b\(index)"))
        }
        XCTAssertEqual(recent.items.count, RecentItems.limit)
        XCTAssertEqual(recent.items.first?.path, "/damsel-tests/bin/b14")

        recent.save(to: defaults)
        XCTAssertEqual(RecentItems(defaults: defaults), recent)

        let entries: [Any] = [
            ["kind": "project", "path": "/damsel-tests/projects/one.damsel"],
            ["kind": "folder", "path": "/damsel-tests/projects/two.damsel"],
            ["path": "/damsel-tests/bin/three"],
            "text",
            ["kind": "binary", "path": "bin/relative"],
        ]
        defaults.set(entries, forKey: RecentItems.defaultsKey)
        XCTAssertEqual(
            RecentItems(defaults: defaults).items,
            [RecentItem(kind: .project, path: "/damsel-tests/projects/one.damsel")]
        )
        defaults.set("nonsense", forKey: RecentItems.defaultsKey)
        XCTAssertTrue(RecentItems(defaults: defaults).isEmpty)
    }

    /// Open Recent lists the project that was opened and reopens it as a
    /// project, and a binary as a binary.
    @MainActor
    func testOpenRecentReopensAProjectAsAProject() async throws {
        let binary = try makeBinary()
        let folder = try makeProjectFolder()
        let servers = SessionServers()
        let store = makeStore(servers)

        await store.loadFile(binary)
        await store.openProject(folder)
        XCTAssertEqual(
            store.recentItems.items,
            [RecentItem(kind: .project, path: folder.path), RecentItem(kind: .binary, path: binary.path)]
        )
        XCTAssertEqual(RecentItems(defaults: defaults), store.recentItems, "the list is kept")

        await store.openRecentItem(RecentItem(kind: .binary, path: binary.path))
        XCTAssertNil(store.project)
        XCTAssertEqual(store.selectedFileURL?.path, binary.path)
        XCTAssertEqual(store.recentItems.items.map(\.kind), [.binary, .project])

        await store.openRecentItem(store.recentItems.items[1])
        XCTAssertEqual(store.project?.id, folder.path)
        XCTAssertEqual(servers.servers.last?.startedProjects, [folder.path])
        XCTAssertEqual(store.recentItems.items.first, RecentItem(kind: .project, path: folder.path))

        store.clearRecentItems()
        XCTAssertTrue(store.recentItems.isEmpty)
        XCTAssertTrue(RecentItems(defaults: defaults).isEmpty)
    }

    // MARK: - Fixtures

    /// A binary on disk. Its bytes do not matter: the stand-in server
    /// reads none.
    private func makeBinary() throws -> URL {
        let url = directory.appendingPathComponent("hello")
        try Data([0xcf, 0xfa, 0xed, 0xfe]).write(to: url)
        return url
    }

    private func makeProjectFolder() throws -> URL {
        let url = directory.appendingPathComponent("sample.damsel", isDirectory: true)
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        return url
    }

    /// A store whose servers and clients are the stand-ins of `servers`,
    /// with no server started yet, as at the launch of the app.
    @MainActor
    private func makeStore(_ servers: SessionServers) -> WorkbenchStore {
        WorkbenchStore(
            serverProcess: servers.makeServer(),
            client: nil,
            defaults: defaults,
            makeServerProcess: { servers.makeServer() },
            makeClient: { servers.makeClient(for: $0) }
        )
    }
}

// MARK: - Stand-ins

/// Waits until `condition` holds, for about five seconds at most.
private func waitUntil(_ condition: @MainActor () async -> Bool) async -> Bool {
    for _ in 0..<5000 {
        if await condition() {
            return true
        }
        try? await Task.sleep(nanoseconds: 1_000_000)
    }
    return await condition()
}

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
                size: 0x400,
                executable: true
            ),
        ],
        defaultSection: "__TEXT:__text"
    )
}

/// Makes the servers and the clients of a store and keeps them. A
/// client answers the session with a project when its server was
/// started with a project folder.
private final class SessionServers {
    /// The decode targets that the clients made from now on hold.
    var heldTargets: Set<String> = []
    private(set) var servers: [SessionServer] = []
    private var clients: [URL: SessionClient] = [:]
    private var madeClients: [SessionClient] = []

    func makeServer() -> SessionServer {
        let url = URL(string: "http://127.0.0.1:\(32_000 + servers.count)/")!
        let server = SessionServer(url: url)
        servers.append(server)
        return server
    }

    func makeClient(for url: URL) -> SessionClient {
        var session = SessionResponse(project: nil)
        if let server = servers.first(where: { $0.url == url }),
           let last = server.startedProjects.last,
           let path = last {
            session = SessionResponse(
                project: ProjectSession(
                    id: path,
                    name: "sample",
                    sources: [],
                    image: sessionSampleImage(fileName: "sample")
                )
            )
        }
        let client = SessionClient(session: session, holding: heldTargets)
        clients[url] = client
        madeClients.append(client)
        return client
    }

    func client(of server: SessionServer) -> SessionClient? {
        clients[server.url]
    }

    /// The client of the first server that got ready.
    var firstClient: SessionClient? {
        madeClients.first
    }
}

/// A server that starts at once and keeps the project of each start.
private final class SessionServer: DamselServerStarting, @unchecked Sendable {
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

/// Answers as one server does: an upload with the sample image, the
/// session it was started with, no functions and no annotations, a
/// pseudocode, a graph and hex named after what was asked, and a
/// decode of three rows from the section start, from the address, or
/// from `_main` for a symbol. A held target, or the functions of a
/// project, wait until released or cancelled.
private actor SessionClient: WorkbenchAPIClient {
    private let session: SessionResponse
    private var held: Set<String>
    private var waiting: Set<String> = []
    private(set) var uploads: [String] = []
    private(set) var disassemblyRequests: [DisasmAPIRequest] = []
    private(set) var decompileRequests: [DisasmAPIRequest] = []
    private(set) var cfgRequests: [DisasmAPIRequest] = []
    /// The address and the length of each hex request.
    private(set) var hexRequests: [String] = []

    init(session: SessionResponse, holding held: Set<String>) {
        self.session = session
        self.held = held
    }

    func isWaiting(_ target: String) -> Bool {
        waiting.contains(target)
    }

    func release(_ target: String) {
        held.remove(target)
    }

    func uploadImage(fileURL: URL) async throws -> ImageUploadResponse {
        uploads.append(fileURL.path)
        return sessionSampleImage(fileName: fileURL.lastPathComponent)
    }

    func symbolSuggestions(imageId: String, query: String, limit: Int) async throws -> [String] {
        []
    }

    /// Waits while `key` is held. A cancelled wait throws.
    private func waitWhileHeld(_ key: String) async throws {
        guard held.contains(key) else {
            return
        }
        waiting.insert(key)
        defer { waiting.remove(key) }
        while held.contains(key) {
            try await Task.sleep(nanoseconds: 1_000_000)
        }
    }

    func disassemble(imageId: String, request payload: DisasmAPIRequest) async throws -> DisassemblyResponse {
        disassemblyRequests.append(payload)
        let target = payload.target.value
        try await waitWhileHeld(target)
        let first: UInt64
        switch payload.target.kind {
        case .section:
            first = 0x100000460
        case .symbol:
            first = 0x1000004b8
        case .address:
            first = AddressValue(text: target)?.rawValue ?? 0x100000460
        }
        let rows = [first, first + 4, first + 8]
        let instructions = rows
            .map { address in
                "{\"address\": \(address), \"opcode\": 3573751839, \"mnemonic\": \"nop\", "
                    + "\"rendered\": \"nop\", \"references\": []}"
            }
            .joined(separator: ",")
        let json = """
        {
          "target": "\(target)",
          "start_address": \(first),
          "end_address": \(first + 12),
          "instruction_count": 3,
          "stop_reason": "limit",
          "instructions": [\(instructions)]
        }
        """
        return try JSONDecoder().decode(DisassemblyResponse.self, from: Data(json.utf8))
    }

    /// Held under the key `decompile`.
    func decompile(imageId: String, request payload: DisasmAPIRequest) async throws -> PseudocodeResponse {
        decompileRequests.append(payload)
        try await waitWhileHeld("decompile")
        return PseudocodeResponse(function: payload.target.value, unknownCount: 0, lines: [])
    }

    func cfg(imageId: String, request payload: DisasmAPIRequest) async throws -> CfgResponse {
        cfgRequests.append(payload)
        return CfgResponse(function: payload.target.value, blocks: [], edges: [])
    }

    func hex(imageId: String, address: String?, length: Int) async throws -> HexResponse {
        hexRequests.append("\(address ?? "none") \(length)")
        return HexResponse(address: address ?? "0x100000460", section: "__TEXT:__text", length: length, rows: [])
    }

    func serverSession() async throws -> SessionResponse {
        session
    }

    /// Held under the key `functions`.
    func projectFunctions(projectId: String, query: ProjectFunctionsQuery) async throws -> [ProjectFunction] {
        try await waitWhileHeld("functions")
        return []
    }

    func projectAnnotations(projectId: String) async throws -> [ProjectAnnotation] {
        []
    }
}

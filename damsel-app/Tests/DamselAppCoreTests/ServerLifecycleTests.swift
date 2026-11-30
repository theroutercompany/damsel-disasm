import XCTest
@testable import DamselAppCore

/// Drives `DamselServerProcess` against a stand-in executable: a shell
/// script, named by `DAMSEL_CLI_PATH`, that behaves like `damsel-cli ui`
/// (prints the ready line, then serves until its stdin closes).
final class ServerLifecycleTests: XCTestCase {
    private var directory: URL!
    private var savedCLIPath: String?

    override func setUpWithError() throws {
        directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("damsel-server-lifecycle-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        savedCLIPath = ProcessInfo.processInfo.environment["DAMSEL_CLI_PATH"]
    }

    override func tearDownWithError() throws {
        if let savedCLIPath {
            setenv("DAMSEL_CLI_PATH", savedCLIPath, 1)
        } else {
            unsetenv("DAMSEL_CLI_PATH")
        }
        try? FileManager.default.removeItem(at: directory)
    }

    /// Writes the stand-in server. `before` runs before the ready line.
    /// The script records its pid and the number of times it started.
    private func installServer(before: String = "") throws {
        let script = """
        #!/bin/sh
        echo $$ > "\(directory.path)/pid"
        echo started >> "\(directory.path)/starts"
        \(before)
        echo "UI available at http://127.0.0.1:9/#token=lifecycle"
        cat > /dev/null
        exit 0
        """
        let url = directory.appendingPathComponent("fake-damsel-cli")
        try script.write(to: url, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: url.path)
        setenv("DAMSEL_CLI_PATH", url.path, 1)
    }

    private func serverPID() throws -> pid_t {
        let text = try String(contentsOf: directory.appendingPathComponent("pid"), encoding: .utf8)
        return try XCTUnwrap(pid_t(text.trimmingCharacters(in: .whitespacesAndNewlines)))
    }

    private func startCount() -> Int {
        let text = (try? String(contentsOf: directory.appendingPathComponent("starts"), encoding: .utf8)) ?? ""
        return text.split(whereSeparator: \.isNewline).count
    }

    private func isAlive(_ pid: pid_t) -> Bool {
        kill(pid, 0) == 0
    }

    @MainActor
    private func waitUntil(seconds: Double, _ condition: () -> Bool) async -> Bool {
        let deadline = Date().addingTimeInterval(seconds)
        while Date() < deadline {
            if condition() {
                return true
            }
            try? await Task.sleep(nanoseconds: 20_000_000)
        }
        return condition()
    }

    /// MAC-D06: the app hands the server a stdin pipe and asks it to exit
    /// when that pipe closes, so the server cannot outlive the app.
    func testStartPassesStdinPipe() async throws {
        try installServer(before: """
        if [ ! -p /dev/stdin ] || [ "$DAMSEL_UI_EXIT_ON_STDIN_EOF" != "1" ]; then
          echo "server started without a stdin pipe" >&2
          exit 3
        fi
        """)
        let server = DamselServerProcess()
        _ = try await server.start()
        let pid = try serverPID()
        XCTAssertTrue(isAlive(pid))

        server.stop()
        let exited = await waitUntil(seconds: 5) { !isAlive(pid) }
        XCTAssertTrue(exited, "the server must exit after stop")
    }

    /// MAC-D23: stderr is read while the server runs. A server that writes
    /// more than a pipe buffer to stderr before its ready line must still
    /// start.
    func testStderrIsDrained() async throws {
        try installServer(before: """
        i=0
        while [ $i -lt 4096 ]; do
          echo "warning line $i padded to make the pipe buffer overflow quickly" >&2
          i=$((i + 1))
        done
        """)
        let server = DamselServerProcess()
        defer { server.stop() }
        let url = try await server.start()
        XCTAssertEqual(url.host, "127.0.0.1")
    }

    /// MAC-D05: when the server dies after it reported ready, the store
    /// marks it failed and drops the client; the next action starts a new
    /// server.
    @MainActor
    func testServerDeathTriggersRestart() async throws {
        try installServer()
        let store = WorkbenchStore(serverProcess: DamselServerProcess())
        defer { store.shutdown() }

        await store.bootstrap()
        guard case .ready = store.serverState else {
            return XCTFail("server should be ready, got \(store.serverState)")
        }
        let firstPID = try serverPID()
        XCTAssertEqual(kill(firstPID, SIGKILL), 0)

        let noticed = await waitUntil(seconds: 5) {
            if case .failed = store.serverState { return true }
            return false
        }
        XCTAssertTrue(noticed, "server death must be observed, state is \(store.serverState)")

        await store.bootstrap()
        guard case .ready = store.serverState else {
            return XCTFail("a new server should start, got \(store.serverState)")
        }
        XCTAssertEqual(startCount(), 2, "the next action starts a new server")
        XCTAssertNotEqual(try serverPID(), firstPID)
    }
}

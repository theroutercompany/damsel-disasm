import Foundation

public enum ServerState: Equatable, Sendable {
    case stopped
    case starting
    case ready(URL)
    case failed(String)

    public var displayText: String {
        switch self {
        case .stopped:
            return "Server stopped"
        case .starting:
            return "Starting Damsel server"
        case let .ready(url):
            // The fragment holds the session token; keep it out of the UI
            // and the diagnostics report.
            var components = URLComponents(url: url, resolvingAgainstBaseURL: false)
            components?.fragment = nil
            return "Ready at \(components?.string ?? "the local server")"
        case let .failed(message):
            return "Server failed: \(message)"
        }
    }
}

public enum DamselServerError: LocalizedError, Equatable, Sendable {
    case executableNotFound
    case launchFailed(String)
    case startupTimedOut(String)
    case terminatedBeforeReady(String)

    public var errorDescription: String? {
        switch self {
        case .executableNotFound:
            return "Could not find the damsel CLI. Set DAMSEL_CLI_PATH or launch the bundled app."
        case let .launchFailed(message):
            return "Could not launch the Damsel server: \(message)"
        case let .startupTimedOut(message):
            return "The Damsel server did not become ready in time. \(message)"
        case let .terminatedBeforeReady(message):
            return "The Damsel server exited before it reported a URL. \(message)"
        }
    }
}

protocol DamselServerStarting: AnyObject {
    func start() async throws -> URL
    /// Starts the server bound to the analysed project in `project`, or
    /// without a project for nil. The binding lasts for the life of the
    /// server.
    func start(project: URL?) async throws -> URL
    func stop()
    /// Called, on any thread, when a server that reported ready exits
    /// without `stop()`. The argument is the tail of its stderr.
    var onUnexpectedExit: (@Sendable (String) -> Void)? { get set }
}

extension DamselServerStarting {
    var onUnexpectedExit: (@Sendable (String) -> Void)? {
        get { nil }
        set {}
    }

    /// A server that knows no projects starts as it always does.
    func start(project: URL?) async throws -> URL {
        try await start()
    }
}

/// Launches and supervises `damsel-cli ui`.
///
/// The server gets a stdin pipe and `DAMSEL_UI_EXIT_ON_STDIN_EOF=1`, so it
/// exits when the app closes the pipe or dies for any reason (MAC-D06).
/// Every handler is installed before `run()`, stdout and stderr are read
/// for the life of the process (MAC-D23), and an exit after the ready
/// line is reported through `onUnexpectedExit` (MAC-D05). State changes
/// are serialized by one lock; `stop()` during `start()` ends the launch.
///
/// A server can be bound to one analysed project (`--project`). The
/// binding is an argument of the process, so another binding needs
/// another process.
public final class DamselServerProcess: @unchecked Sendable {
    static let exitOnStdinEOFVariable = "DAMSEL_UI_EXIT_ON_STDIN_EOF"

    /// How many seconds a start waits for the ready line of a server
    /// without a project.
    static let plainStartDeadlineSeconds = 10
    /// How many seconds a start waits for the ready line of a server that
    /// is bound to a project. Such a server loads the image of the
    /// project before that line, which takes long for a large image.
    static let projectStartDeadlineSeconds = 60

    /// How many seconds a start with this binding waits for the ready
    /// line before it fails with `startupTimedOut`.
    static func startDeadlineSeconds(project: URL?) -> Int {
        project == nil ? plainStartDeadlineSeconds : projectStartDeadlineSeconds
    }

    /// How long a start that ended with the exit of the server waits for
    /// the end of its stderr, which holds the reason.
    private static let stderrDrainLimit: DispatchTimeInterval = .milliseconds(500)

    private let lock = NSLock()
    private var process: Process?
    private var stdinPipe: Pipe?
    private var readyURL: URL?
    /// The project directory of the running server, nil without one.
    private var boundProjectPath: String?
    private var generation = 0
    private var unexpectedExitHandler: (@Sendable (String) -> Void)?
    private let stderrTail = OutputTail(capacity: 16 * 1024)

    public init() {}

    deinit {
        stop()
    }

    public var onUnexpectedExit: (@Sendable (String) -> Void)? {
        get { lock.withLock { unexpectedExitHandler } }
        set { lock.withLock { unexpectedExitHandler = newValue } }
    }

    /// The last bytes the server wrote to stderr, for diagnostics.
    public var recentStderr: String {
        stderrTail.text
    }

    /// The arguments of `damsel-cli` for a server, bound to the analysed
    /// project in `project` when there is one.
    static func arguments(project: URL?) -> [String] {
        var arguments = ["ui", "--no-open", "--port", "0"]
        if let project {
            arguments += ["--project", project.path]
        }
        return arguments
    }

    public func start() async throws -> URL {
        try await start(project: nil)
    }

    /// Starts the server bound to the analysed project in `project`, or
    /// without a project for nil. A server that runs with another
    /// binding is stopped first. The server refuses a directory that is
    /// not an analysed project: it exits before its ready line, and the
    /// start throws `terminatedBeforeReady` with the text of its stderr.
    public func start(project: URL?) async throws -> URL {
        if let externalURL = externalBaseURL() {
            lock.withLock { readyURL = externalURL }
            return externalURL
        }

        let bindingChanged = lock.withLock { self.process != nil && boundProjectPath != project?.path }
        if bindingChanged {
            stop()
        }
        let (running, launchGeneration): (URL?, Int) = lock.withLock {
            if let readyURL = self.readyURL, self.process?.isRunning == true {
                return (readyURL, generation)
            }
            generation += 1
            boundProjectPath = project?.path
            return (nil, generation)
        }
        if let running {
            return running
        }

        let executable = try resolveExecutable()
        let process = Process()
        process.executableURL = executable
        process.arguments = Self.arguments(project: project)
        var environment = ProcessInfo.processInfo.environment
        environment[Self.exitOnStdinEOFVariable] = "1"
        process.environment = environment

        let stdin = Pipe()
        let stdout = Pipe()
        let stderr = Pipe()
        process.standardInput = stdin
        process.standardOutput = stdout
        process.standardError = stderr

        let tail = stderrTail
        tail.reset()
        let deadlineSeconds = Self.startDeadlineSeconds(project: project)
        let stderrEnded = DispatchSemaphore(value: 0)
        stderr.fileHandleForReading.readabilityHandler = { handle in
            let chunk = handle.availableData
            if chunk.isEmpty {
                handle.readabilityHandler = nil
                stderrEnded.signal()
            } else {
                tail.append(chunk)
            }
        }

        let url: URL
        do {
            url = try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<URL, Error>) in
                let coordinator = ServerStartupCoordinator(stderrTail: tail, continuation: continuation)
                stdout.fileHandleForReading.readabilityHandler = { handle in
                    let chunk = handle.availableData
                    if chunk.isEmpty {
                        handle.readabilityHandler = nil
                    } else {
                        coordinator.appendStdout(chunk)
                    }
                }
                process.terminationHandler = { [weak self] exited in
                    coordinator.failFromTermination(afterEndOf: stderrEnded, within: DamselServerProcess.stderrDrainLimit)
                    self?.handleExit(of: exited)
                }

                let launchError: Error? = lock.withLock {
                    guard launchGeneration == generation else {
                        return DamselServerError.launchFailed("The server was stopped while it was starting.")
                    }
                    do {
                        try process.run()
                    } catch {
                        return DamselServerError.launchFailed(error.localizedDescription)
                    }
                    self.process = process
                    self.stdinPipe = stdin
                    return nil
                }
                if let launchError {
                    stdout.fileHandleForReading.readabilityHandler = nil
                    stderr.fileHandleForReading.readabilityHandler = nil
                    process.terminationHandler = nil
                    coordinator.fail(launchError)
                    return
                }

                DispatchQueue.global(qos: .userInitiated).asyncAfter(deadline: .now() + .seconds(deadlineSeconds)) {
                    coordinator.failFromTimeout()
                }
            }
        } catch {
            // A launched server that never became ready must not linger.
            stop(ifGeneration: launchGeneration)
            throw error
        }

        let current = lock.withLock { () -> Bool in
            guard launchGeneration == generation, self.process === process else {
                return false
            }
            readyURL = url
            return true
        }
        guard current else {
            throw DamselServerError.launchFailed("The server was stopped while it was starting.")
        }
        return url
    }

    public func stop() {
        let (process, stdin): (Process?, Pipe?) = lock.withLock {
            generation += 1
            defer {
                self.process = nil
                self.stdinPipe = nil
                readyURL = nil
            }
            return (self.process, stdinPipe)
        }
        // Closing stdin asks the server to shut down; SIGTERM makes sure.
        try? stdin?.fileHandleForWriting.close()
        if let process, process.isRunning {
            process.terminate()
        }
    }

    private func stop(ifGeneration launchGeneration: Int) {
        let matches = lock.withLock { launchGeneration == generation }
        if matches {
            stop()
        }
    }

    /// Runs when a launched server exits. A deliberate `stop()` already
    /// cleared `process`, so only an unexpected exit reaches the handler.
    private func handleExit(of exited: Process) {
        let handler: (@Sendable (String) -> Void)? = lock.withLock {
            guard self.process === exited else {
                return nil
            }
            let wasReady = readyURL != nil
            self.process = nil
            self.stdinPipe = nil
            readyURL = nil
            return wasReady ? unexpectedExitHandler : nil
        }
        handler?(stderrTail.text)
    }

    private func externalBaseURL() -> URL? {
        guard let rawValue = ProcessInfo.processInfo.environment["DAMSEL_UI_BASE_URL"],
              let url = URL(string: rawValue),
              url.scheme?.hasPrefix("http") == true
        else {
            return nil
        }
        return url
    }

    private func resolveExecutable() throws -> URL {
        let environment = ProcessInfo.processInfo.environment
        if let path = environment["DAMSEL_CLI_PATH"], !path.isEmpty {
            let url = URL(fileURLWithPath: path)
            if FileManager.default.isExecutableFile(atPath: url.path) {
                return url
            }
        }

        let bundleCandidates = [
            Bundle.main.resourceURL?.appendingPathComponent("damsel-cli"),
            Bundle.main.executableURL?
                .deletingLastPathComponent()
                .deletingLastPathComponent()
                .appendingPathComponent("Resources/damsel-cli"),
        ].compactMap { $0 }

        for candidate in bundleCandidates where FileManager.default.isExecutableFile(atPath: candidate.path) {
            return candidate
        }

        let workingDirectory = URL(fileURLWithPath: FileManager.default.currentDirectoryPath)
        let repoCandidates = [
            workingDirectory.appendingPathComponent("target/debug/damsel-cli"),
            workingDirectory.appendingPathComponent("target/release/damsel-cli"),
            workingDirectory.deletingLastPathComponent().appendingPathComponent("target/debug/damsel-cli"),
        ]

        for candidate in repoCandidates where FileManager.default.isExecutableFile(atPath: candidate.path) {
            return candidate
        }

        throw DamselServerError.executableNotFound
    }

    static func parseReadyURL(from text: String) -> URL? {
        for line in text.split(whereSeparator: \.isNewline) {
            guard let range = line.range(of: "http://") ?? line.range(of: "https://") else {
                continue
            }
            let candidate = line[range.lowerBound...]
                .split(whereSeparator: \.isWhitespace)
                .first
                .map(String.init)
            if let candidate, let url = URL(string: candidate) {
                return url
            }
        }
        return nil
    }
}

extension DamselServerProcess: DamselServerStarting {}

/// The last `capacity` bytes written to a stream.
final class OutputTail: @unchecked Sendable {
    private let lock = NSLock()
    private let capacity: Int
    private var buffer = Data()

    init(capacity: Int) {
        self.capacity = capacity
    }

    func append(_ chunk: Data) {
        lock.withLock {
            buffer.append(chunk)
            if buffer.count > capacity {
                buffer = Data(buffer.suffix(capacity))
            }
        }
    }

    func reset() {
        lock.withLock { buffer = Data() }
    }

    var text: String {
        lock.withLock { String(decoding: buffer, as: UTF8.self) }
    }
}

private final class ServerStartupCoordinator: @unchecked Sendable {
    private let stderrTail: OutputTail
    private let continuation: CheckedContinuation<URL, Error>
    private let lock = NSLock()
    private var output = Data()
    private var completed = false

    init(stderrTail: OutputTail, continuation: CheckedContinuation<URL, Error>) {
        self.stderrTail = stderrTail
        self.continuation = continuation
    }

    func appendStdout(_ chunk: Data) {
        let text: String? = lock.withLock {
            guard !completed else {
                return nil
            }
            // The ready line is short; stop collecting once it is past.
            if output.count < 64 * 1024 {
                output.append(chunk)
            }
            return String(data: output, encoding: .utf8)
        }
        guard let text, let url = DamselServerProcess.parseReadyURL(from: text) else {
            return
        }
        finish(.success(url))
    }

    /// Fails a start that has not ended yet. The server writes the
    /// reason of an early exit to stderr, and the exit can be seen before
    /// those bytes are read, so the end of stderr is awaited first, for
    /// at most `limit`.
    func failFromTermination(afterEndOf stderrEnded: DispatchSemaphore, within limit: DispatchTimeInterval) {
        let pending = lock.withLock { !completed }
        guard pending else {
            return
        }
        _ = stderrEnded.wait(timeout: .now() + limit)
        finish(.failure(DamselServerError.terminatedBeforeReady(stderrTail.text)))
    }

    func failFromTimeout() {
        finish(.failure(DamselServerError.startupTimedOut("No readiness banner arrived on stdout.")))
    }

    func fail(_ error: Error) {
        finish(.failure(error))
    }

    private func finish(_ result: Result<URL, Error>) {
        let first: Bool = lock.withLock {
            guard !completed else {
                return false
            }
            completed = true
            return true
        }
        guard first else {
            return
        }
        switch result {
        case let .success(url):
            continuation.resume(returning: url)
        case let .failure(error):
            continuation.resume(throwing: error)
        }
    }
}

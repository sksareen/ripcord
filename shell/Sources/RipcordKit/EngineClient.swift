import Foundation

/// The engine as a child process. Messages go to its standard input and come back on its
/// standard output, one JSON object per line. Nothing listens on a port, so no other program
/// and no web page can talk to the engine.
///
/// The engine stops whatever it is doing when its input closes, so it cannot outlive the app
/// and keep acting.
public final class EngineClient: @unchecked Sendable {
    public enum Event: Equatable, Sendable {
        case message(ServerMsg)
        /// A line the engine wrote that this client could not read.
        case unreadable(line: String, why: String)
        /// The engine has gone. `stderr` is the end of what it wrote for a person.
        case exited(status: Int32, stderr: String)
    }

    public struct NotRunning: Error {
        public init() {}
    }

    private let process = Process()
    private let input = Pipe()
    private let output = Pipe()
    private let errors = Pipe()
    private let queue: DispatchQueue
    private let handler: @Sendable (Event) -> Void
    private let lock = NSLock()
    private var stderrTail = ""
    private var started = false

    /// - Parameters:
    ///   - queue: where `handler` is called. Events arrive in order.
    public init(
        executable: URL,
        arguments: [String],
        environment: [String: String]? = nil,
        queue: DispatchQueue = .main,
        handler: @escaping @Sendable (Event) -> Void
    ) {
        process.executableURL = executable
        process.arguments = arguments
        if let environment {
            process.environment = environment
        }
        process.standardInput = input
        process.standardOutput = output
        process.standardError = errors
        self.queue = queue
        self.handler = handler
    }

    /// Start the engine and say hello.
    public func start(client: String) throws {
        // Writing to an engine that has just gone must be an error to handle, not the end of
        // the app.
        signal(SIGPIPE, SIG_IGN)
        try process.run()
        lock.lock()
        started = true
        lock.unlock()

        let errors = self.errors.fileHandleForReading
        let stderrDone = DispatchSemaphore(value: 0)
        Thread.detachNewThread { [weak self] in
            while true {
                let bytes = errors.availableData
                if bytes.isEmpty { break }
                self?.keepStderr(String(decoding: bytes, as: UTF8.self))
            }
            stderrDone.signal()
        }

        let output = self.output.fileHandleForReading
        let process = self.process
        let queue = self.queue
        let handler = self.handler
        Thread.detachNewThread { [weak self] in
            var splitter = LineSplitter()
            while true {
                let bytes = output.availableData
                if bytes.isEmpty { break }
                for line in splitter.push(bytes) {
                    let event: Event
                    do {
                        event = .message(try ServerMsg.parse(line: line))
                    } catch {
                        event = .unreadable(line: String(decoding: line, as: UTF8.self), why: "\(error)")
                    }
                    queue.async { handler(event) }
                }
            }
            process.waitUntilExit()
            _ = stderrDone.wait(timeout: .now() + 1)
            let status = process.terminationStatus
            let tail = self?.takeStderr() ?? ""
            queue.async { handler(.exited(status: status, stderr: tail)) }
        }

        try send(.hello(client: client))
    }

    public func send(_ message: ClientMsg) throws {
        lock.lock()
        defer { lock.unlock() }
        guard started, process.isRunning else { throw NotRunning() }
        var line = try message.line()
        line.append(0x0A)
        try input.fileHandleForWriting.write(contentsOf: line)
    }

    /// Close the engine's input. It stops what it is doing and exits; `.exited` follows.
    public func close() {
        lock.lock()
        defer { lock.unlock() }
        try? input.fileHandleForWriting.close()
    }

    /// Close the engine's input and, if it has not gone shortly after, end the process.
    public func shutDown(grace: TimeInterval = 1) {
        close()
        let deadline = Date().addingTimeInterval(grace)
        while process.isRunning, Date() < deadline {
            Thread.sleep(forTimeInterval: 0.01)
        }
        if process.isRunning {
            process.terminate()
        }
    }

    private func keepStderr(_ text: String) {
        lock.lock()
        defer { lock.unlock() }
        stderrTail = String((stderrTail + text).suffix(2000))
    }

    private func takeStderr() -> String {
        lock.lock()
        defer { lock.unlock() }
        return stderrTail.trimmingCharacters(in: .whitespacesAndNewlines)
    }
}

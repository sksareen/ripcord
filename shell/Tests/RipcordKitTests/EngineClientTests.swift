import Foundation
import XCTest
@testable import RipcordKit

/// The client against a real engine process: the demo engine, which runs the whole engine on an
/// in-memory mail desktop. Build it with `cargo build -p ripcord-engine --example demo`
/// (`cargo test` builds it too). Without the binary these tests are skipped.
final class EngineClientTests: XCTestCase {
    private func demoEngine() throws -> URL {
        let environment = ProcessInfo.processInfo.environment
        let path = environment["RIPCORD_DEMO_ENGINE"]
            ?? Golden.directory.appendingPathComponent("../../../target/debug/examples/demo").standardized.path
        guard FileManager.default.isExecutableFile(atPath: path) else {
            throw XCTSkip("no demo engine at \(path)")
        }
        return URL(fileURLWithPath: path)
    }

    /// Events as they arrive, for a test thread to wait on.
    private final class Inbox: @unchecked Sendable {
        private let condition = NSCondition()
        private var events: [EngineClient.Event] = []

        func add(_ event: EngineClient.Event) {
            condition.lock()
            events.append(event)
            condition.broadcast()
            condition.unlock()
        }

        /// Wait until an event satisfies `wanted` and return everything up to and including it.
        func take(until wanted: (EngineClient.Event) -> Bool) throws -> [EngineClient.Event] {
            let deadline = Date().addingTimeInterval(10)
            condition.lock()
            defer { condition.unlock() }
            while true {
                if let index = events.firstIndex(where: wanted) {
                    let taken = Array(events[...index])
                    events.removeFirst(index + 1)
                    return taken
                }
                if !condition.wait(until: deadline) {
                    XCTFail("timed out; got \(events)")
                    throw XCTSkip("timed out")
                }
            }
        }
    }

    private func isFinished(_ event: EngineClient.Event) -> Bool {
        if case .message(.finished) = event { return true }
        return false
    }

    func testAWholeConversationWithARealEngine() throws {
        let inbox = Inbox()
        let client = EngineClient(
            executable: try demoEngine(),
            arguments: ["--mode", "drive"],
            queue: DispatchQueue(label: "engine-events")
        ) { inbox.add($0) }
        try client.start(client: "tests")
        defer { client.shutDown() }

        var state = AppState()
        func apply(_ events: [EngineClient.Event]) {
            for case .message(let message) in events {
                state.apply(message)
            }
        }

        apply(try inbox.take { $0 == .message(.welcome(engine: "ripcord 0.0.1", mode: .drive)) })
        XCTAssertEqual(state.connection, .ready(engine: "ripcord 0.0.1"))

        try client.send(.text("send bob an email about lunch"))
        apply(try inbox.take { $0 == .message(.phase(.awaitingConfirm)) })
        let card = try XCTUnwrap(state.confirmation)
        XCTAssertEqual(card.text, "Click “Send” button")

        try client.send(.confirm(id: card.id, allow: true))
        apply(try inbox.take(until: isFinished))
        XCTAssertEqual(state.outcome, AppState.Outcome(ok: true, summary: "Sent the email to Bob"))
        XCTAssertNil(state.confirmation)

        try client.send(.setMode(.guide))
        apply(try inbox.take { $0 == .message(.welcome(engine: "ripcord 0.0.1", mode: .guide)) })
        try client.send(.text("how do I archive a message?"))
        apply(try inbox.take(until: isFinished))
        XCTAssertEqual(state.highlights.compactMap(\.note), ["Select the message first", "Then click Archive"])

        client.close()
        let end = try inbox.take { if case .exited = $0 { return true } else { return false } }
        XCTAssertEqual(end.last, .exited(status: 0, stderr: ""))
        XCTAssertThrowsError(try client.send(.stop))
    }

    func testAnEngineThatCannotStartSaysWhy() throws {
        let inbox = Inbox()
        let client = EngineClient(
            executable: try demoEngine(),
            arguments: ["--mode", "sideways"],
            queue: DispatchQueue(label: "engine-events")
        ) { inbox.add($0) }
        // The engine may be gone before hello is written. Either way the reason must arrive.
        try? client.start(client: "tests")
        let end = try inbox.take { if case .exited = $0 { return true } else { return false } }
        guard case .exited(let status, let stderr)? = end.last else { return XCTFail() }
        XCTAssertNotEqual(status, 0)
        XCTAssertTrue(stderr.contains("sideways"), stderr)
    }

    func testAMissingEngineIsAnErrorNotACrash() {
        let client = EngineClient(executable: URL(fileURLWithPath: "/nonexistent/ripcord"), arguments: []) { _ in }
        XCTAssertThrowsError(try client.start(client: "tests"))
        XCTAssertThrowsError(try client.send(.stop))
        client.shutDown(grace: 0)
    }
}

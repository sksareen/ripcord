import Foundation
import XCTest
@testable import RipcordKit

/// The conversation recorded from the real engine by `crates/ripcord-engine/tests/golden.rs`.
enum Golden {
    struct Line {
        var fromEngine: Bool
        /// The message alone, as JSON.
        var message: Data
    }

    static let directory = URL(fileURLWithPath: #filePath).deletingLastPathComponent()

    static func lines() throws -> [Line] {
        let file = directory.appendingPathComponent("Fixtures/session.jsonl")
        let text = try String(contentsOf: file, encoding: .utf8)
        return try text.split(separator: "\n").map { raw in
            // The wrapper is {"from": ..., "msg": {...}}. Cut the message out as text instead of
            // parsing and writing it again, so the test reads exactly the bytes the engine wrote.
            let line = String(raw)
            let start = try XCTUnwrap(line.range(of: "\"msg\":"))
            let message = String(line[start.upperBound...].dropLast())
            return Line(fromEngine: line.hasPrefix("{\"from\":\"engine\""), message: Data(message.utf8))
        }
    }

    static func engineMessages() throws -> [ServerMsg] {
        try lines().filter(\.fromEngine).map { try ServerMsg.parse(line: $0.message) }
    }
}

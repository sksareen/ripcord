import Foundation
import XCTest
@testable import RipcordKit

final class ProtocolTests: XCTestCase {
    func testEveryLineTheEngineWroteIsUnderstood() throws {
        let messages = try Golden.engineMessages()
        XCTAssertGreaterThan(messages.count, 80)
        for message in messages {
            if case .unknown(let type) = message {
                XCTFail("the app does not know the engine's \(type) message")
            }
            if case .acting(let action, _) = message, case .unknown(let kind) = action.action {
                XCTFail("the app does not know the engine's \(kind) action")
            }
        }
    }

    func testTheConversationCoversEveryKindOfMessage() throws {
        var kinds = Set<String>()
        for message in try Golden.engineMessages() {
            switch message {
            case .welcome: kinds.insert("welcome")
            case .phase: kinds.insert("phase")
            case .transcript: kinds.insert("transcript")
            case .acting: kinds.insert("acting")
            case .annotate: kinds.insert("annotate")
            case .confirmRequest: kinds.insert("confirm_request")
            case .refused: kinds.insert("refused")
            case .finished: kinds.insert("finished")
            case .mark: kinds.insert("mark")
            case .listening: kinds.insert("listening")
            case .error: kinds.insert("error")
            case .unknown: break
            }
        }
        XCTAssertEqual(kinds.count, 11)
    }

    func testMessagesSurviveBeingWrittenAndReadAgain() throws {
        for message in try Golden.engineMessages() {
            let written = try JSONEncoder().encode(message)
            XCTAssertEqual(try ServerMsg.parse(line: written), message)
        }
    }

    func testLargeNumbersKeepEveryDigit() throws {
        // Fingerprints use all 64 bits, more than a floating point number holds exactly.
        let asked = try Golden.engineMessages().compactMap { message -> Target? in
            if case .confirmRequest(let action, _, _, _, _) = message, case .click(let target, _, _) = action.action {
                return target
            }
            return nil
        }
        XCTAssertEqual(
            asked,
            [
                .element(id: 11, fingerprint: 9_797_466_247_954_232_875),
                .element(id: 7, fingerprint: 11_572_411_049_795_096_636),
            ]
        )
    }

    func testTheAppWritesWhatTheRecordedClientWrote() throws {
        for line in try Golden.lines() where !line.fromEngine {
            let recorded = try XCTUnwrap(JSONSerialization.jsonObject(with: line.message) as? NSDictionary)
            let message: ClientMsg
            switch recorded["type"] as? String {
            case "hello": message = .hello(client: try XCTUnwrap(recorded["client"] as? String))
            case "set_mode": message = .setMode(try XCTUnwrap(Mode(rawValue: recorded["mode"] as? String ?? "")))
            case "text": message = .text(try XCTUnwrap(recorded["text"] as? String))
            case "listen": message = .listen(on: try XCTUnwrap(recorded["on"] as? Bool))
            case "confirm":
                message = .confirm(
                    id: try XCTUnwrap(recorded["id"] as? UInt64),
                    allow: try XCTUnwrap(recorded["allow"] as? Bool)
                )
            case "resume": message = .resume
            case "stop": message = .stop
            case "hologram":
                // Recorded to show what the engine says to a message it does not know.
                continue
            case let other:
                XCTFail("the app cannot say \(other ?? "nothing")")
                continue
            }
            let written = try XCTUnwrap(JSONSerialization.jsonObject(with: try message.line()) as? NSDictionary)
            XCTAssertEqual(written, recorded)
        }
    }

    func testAClientMessageIsOneLine() throws {
        let line = String(decoding: try ClientMsg.text("say \"hi\"\nthen wait").line(), as: UTF8.self)
        XCTAssertFalse(line.contains("\n"))
        XCTAssertEqual(line, #"{"text":"say \"hi\"\nthen wait","type":"text","v":1}"#)
    }

    func testANewerEngineDoesNotBreakAnOlderApp() throws {
        func parse(_ json: String) throws -> ServerMsg {
            try ServerMsg.parse(line: Data(json.utf8))
        }
        XCTAssertEqual(try parse(#"{"v":1,"type":"hologram","depth":3}"#), .unknown(type: "hologram"))

        let action = #"{"id":1,"utterance":1,"seen_rev":1,"action":{"do":"teleport","to":"mars"}}"#
        XCTAssertEqual(
            try parse(#"{"v":1,"type":"acting","action":\#(action)}"#),
            .acting(action: PlannedAction(id: 1, utterance: 1, action: .unknown("teleport"), seenRev: 1), seen: nil)
        )

        let click = #"{"id":2,"utterance":1,"seen_rev":1,"action":{"do":"click","target":{"kind":"point","x":1.5,"y":2}}}"#
        let seen = #"{"label":"Volume","role":{"other":"AXSlider"},"bounds":{"x":0,"y":0,"w":1,"h":1}}"#
        let asked = try parse(#"{"v":1,"type":"confirm_request","action":\#(click),"seen":\#(seen),"class":"launch_rocket","unrequested":true,"reason":"new"}"#)
        guard case .confirmRequest(let planned, let aimed, let riskClass, true, "new") = asked else {
            return XCTFail("\(asked)")
        }
        // Defaults the engine leaves out, a role and a risk class this app has no name for.
        XCTAssertEqual(planned.action, .click(target: .point(x: 1.5, y: 2), button: .left, count: 1))
        XCTAssertEqual(aimed?.role, .other("AXSlider"))
        XCTAssertEqual(riskClass, .unknown)

        let role = try JSONDecoder().decode([Role].self, from: Data(#"["text_field","hologram"]"#.utf8))
        XCTAssertEqual(role, [.textField, .other("hologram")])
    }

    func testAnotherProtocolVersionIsRefused() {
        XCTAssertThrowsError(try ServerMsg.parse(line: Data(#"{"v":2,"type":"phase","phase":"idle"}"#.utf8))) { error in
            XCTAssertEqual(error as? ServerMsg.WrongVersion, ServerMsg.WrongVersion(got: 2))
        }
    }

    func testLinesAreCutWhereverThePipeBreaksThem() {
        var splitter = LineSplitter()
        XCTAssertEqual(splitter.push(Data("{\"a\":".utf8)), [])
        XCTAssertEqual(splitter.push(Data("1}\r\n\n{\"b\":2}\n{\"c\"".utf8)), [Data("{\"a\":1}".utf8), Data("{\"b\":2}".utf8)])
        XCTAssertEqual(splitter.push(Data(":3}\n".utf8)), [Data("{\"c\":3}".utf8)])
    }
}

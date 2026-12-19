// The wire protocol, version 1: one JSON object per line each way. The Rust side is the source
// of truth (crates/ripcord-core/src/protocol.rs); Tests/RipcordKitTests/Fixtures/session.jsonl
// is a conversation recorded from the real engine that these types must read.

import Foundation

public let protocolVersion = 1

public enum Mode: String, Codable, Sendable, CaseIterable {
    /// Plan and check as usual, perform nothing.
    case dryRun = "dry_run"
    /// Explain and point, never act.
    case guide
    /// Act through accessibility calls so the user's pointer stays put.
    case background
    /// Move the real pointer and keyboard.
    case drive
}

public enum Phase: String, Codable, Sendable {
    case idle, listening, planning, acting, frozen
    case awaitingConfirm = "awaiting_confirm"
}

public enum Mark: String, Codable, Sendable {
    case firstHeard = "first_heard"
    case speechEnd = "speech_end"
    case firstActionIssued = "first_action_issued"
    case firstActionDone = "first_action_done"
    case finished
}

/// Why an action needs a second look. A class this client does not know arrives as `.unknown`
/// and is shown as risky, so the question still reaches the user.
public enum RiskClass: String, Codable, Sendable {
    case safe, move, send, delete, purchase, credential, unknown

    public init(from decoder: Decoder) throws {
        let name = try decoder.singleValueContainer().decode(String.self)
        self = RiskClass(rawValue: name) ?? .unknown
    }
}

public enum MouseButton: String, Codable, Sendable {
    case left, right
}

public struct ScreenRect: Codable, Equatable, Sendable {
    public var x, y, w, h: Double

    public init(x: Double, y: Double, w: Double, h: Double) {
        self.x = x
        self.y = y
        self.w = w
        self.h = h
    }
}

/// What kind of control an element is. Kinds this client does not know arrive as `.other`.
public enum Role: Equatable, Sendable {
    case button, textField, secureTextField, link, menuItem, checkbox, tab, row, window
    case other(String)

    private static let names: [(Role, String)] = [
        (.button, "button"), (.textField, "text_field"), (.secureTextField, "secure_text_field"),
        (.link, "link"), (.menuItem, "menu_item"), (.checkbox, "checkbox"), (.tab, "tab"),
        (.row, "row"), (.window, "window"),
    ]
}

extension Role: Codable {
    private struct Other: Codable {
        var other: String
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        if let name = try? container.decode(String.self) {
            self = Role.names.first { $0.1 == name }?.0 ?? .other(name)
        } else {
            self = .other(try container.decode(Other.self).other)
        }
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        if case .other(let name) = self {
            try container.encode(Other(other: name))
        } else {
            try container.encode(Role.names.first { $0.0 == self }!.1)
        }
    }
}

/// What an action is aimed at.
public enum Target: Equatable, Sendable {
    case element(id: UInt64, fingerprint: UInt64)
    case point(x: Double, y: Double)
}

extension Target: Codable {
    private enum Key: String, CodingKey {
        case kind, id, fingerprint, x, y
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Key.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "element":
            self = .element(
                id: try c.decode(UInt64.self, forKey: .id),
                fingerprint: try c.decode(UInt64.self, forKey: .fingerprint)
            )
        case "point":
            self = .point(x: try c.decode(Double.self, forKey: .x), y: try c.decode(Double.self, forKey: .y))
        case let kind:
            throw DecodingError.dataCorruptedError(forKey: .kind, in: c, debugDescription: "unknown target kind \(kind)")
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Key.self)
        switch self {
        case .element(let id, let fingerprint):
            try c.encode("element", forKey: .kind)
            try c.encode(id, forKey: .id)
            try c.encode(fingerprint, forKey: .fingerprint)
        case .point(let x, let y):
            try c.encode("point", forKey: .kind)
            try c.encode(x, forKey: .x)
            try c.encode(y, forKey: .y)
        }
    }
}

/// One thing the engine does. An action this client does not know arrives as `.unknown`, so a
/// newer engine cannot make an older app drop the whole message.
public enum Action: Equatable, Sendable {
    case click(target: Target, button: MouseButton, count: Int)
    case typeText(String)
    case key(chord: String)
    case scroll(target: Target?, dx: Double, dy: Double)
    case drag(from: Target, to: Target)
    case openApp(String)
    case annotate(target: Target?, note: String)
    case wait(ms: Int)
    case done(summary: String)
    case unknown(String)
}

extension Action: Codable {
    private enum Key: String, CodingKey {
        case kind = "do"
        case target, button, count, text, chord, dx, dy, from, to, app, note, ms, summary
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Key.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "click":
            self = .click(
                target: try c.decode(Target.self, forKey: .target),
                button: try c.decodeIfPresent(MouseButton.self, forKey: .button) ?? .left,
                count: try c.decodeIfPresent(Int.self, forKey: .count) ?? 1
            )
        case "type_text":
            self = .typeText(try c.decode(String.self, forKey: .text))
        case "key":
            self = .key(chord: try c.decode(String.self, forKey: .chord))
        case "scroll":
            self = .scroll(
                target: try c.decodeIfPresent(Target.self, forKey: .target),
                dx: try c.decode(Double.self, forKey: .dx),
                dy: try c.decode(Double.self, forKey: .dy)
            )
        case "drag":
            self = .drag(from: try c.decode(Target.self, forKey: .from), to: try c.decode(Target.self, forKey: .to))
        case "open_app":
            self = .openApp(try c.decode(String.self, forKey: .app))
        case "annotate":
            self = .annotate(
                target: try c.decodeIfPresent(Target.self, forKey: .target),
                note: try c.decode(String.self, forKey: .note)
            )
        case "wait":
            self = .wait(ms: try c.decode(Int.self, forKey: .ms))
        case "done":
            self = .done(summary: try c.decode(String.self, forKey: .summary))
        case let kind:
            self = .unknown(kind)
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Key.self)
        switch self {
        case .click(let target, let button, let count):
            try c.encode("click", forKey: .kind)
            try c.encode(target, forKey: .target)
            try c.encode(button, forKey: .button)
            try c.encode(count, forKey: .count)
        case .typeText(let text):
            try c.encode("type_text", forKey: .kind)
            try c.encode(text, forKey: .text)
        case .key(let chord):
            try c.encode("key", forKey: .kind)
            try c.encode(chord, forKey: .chord)
        case .scroll(let target, let dx, let dy):
            try c.encode("scroll", forKey: .kind)
            try c.encodeIfPresent(target, forKey: .target)
            try c.encode(dx, forKey: .dx)
            try c.encode(dy, forKey: .dy)
        case .drag(let from, let to):
            try c.encode("drag", forKey: .kind)
            try c.encode(from, forKey: .from)
            try c.encode(to, forKey: .to)
        case .openApp(let app):
            try c.encode("open_app", forKey: .kind)
            try c.encode(app, forKey: .app)
        case .annotate(let target, let note):
            try c.encode("annotate", forKey: .kind)
            try c.encodeIfPresent(target, forKey: .target)
            try c.encode(note, forKey: .note)
        case .wait(let ms):
            try c.encode("wait", forKey: .kind)
            try c.encode(ms, forKey: .ms)
        case .done(let summary):
            try c.encode("done", forKey: .kind)
            try c.encode(summary, forKey: .summary)
        case .unknown(let kind):
            try c.encode(kind, forKey: .kind)
        }
    }
}

/// An action with its place in a request.
public struct PlannedAction: Codable, Equatable, Sendable {
    public var id: UInt64
    public var utterance: UInt64
    public var action: Action
    /// The revision of the screen the planner was looking at.
    public var seenRev: UInt64
    public var why: String?

    private enum CodingKeys: String, CodingKey {
        case id, utterance, action, why
        case seenRev = "seen_rev"
    }

    public init(id: UInt64, utterance: UInt64, action: Action, seenRev: UInt64 = 0, why: String? = nil) {
        self.id = id
        self.utterance = utterance
        self.action = action
        self.seenRev = seenRev
        self.why = why
    }
}

/// The element an action is aimed at, as it was when the engine decided. `bounds` are in global
/// display points with the origin at the top left of the main display.
public struct Seen: Codable, Equatable, Sendable {
    public var label: String
    public var role: Role
    public var bounds: ScreenRect

    public init(label: String, role: Role, bounds: ScreenRect) {
        self.label = label
        self.role = role
        self.bounds = bounds
    }
}

/// What the app tells the engine.
public enum ClientMsg: Equatable, Sendable {
    case hello(client: String)
    case setMode(Mode)
    case text(String)
    case listen(on: Bool)
    case confirm(id: UInt64, allow: Bool)
    case resume
    case stop
}

extension ClientMsg: Encodable {
    private enum Key: String, CodingKey {
        case v, type, client, mode, text, on, id, allow
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Key.self)
        try c.encode(protocolVersion, forKey: .v)
        switch self {
        case .hello(let client):
            try c.encode("hello", forKey: .type)
            try c.encode(client, forKey: .client)
        case .setMode(let mode):
            try c.encode("set_mode", forKey: .type)
            try c.encode(mode, forKey: .mode)
        case .text(let text):
            try c.encode("text", forKey: .type)
            try c.encode(text, forKey: .text)
        case .listen(let on):
            try c.encode("listen", forKey: .type)
            try c.encode(on, forKey: .on)
        case .confirm(let id, let allow):
            try c.encode("confirm", forKey: .type)
            try c.encode(id, forKey: .id)
            try c.encode(allow, forKey: .allow)
        case .resume:
            try c.encode("resume", forKey: .type)
        case .stop:
            try c.encode("stop", forKey: .type)
        }
    }

    /// The message as one line of JSON, without the newline.
    public func line() throws -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        return try encoder.encode(self)
    }
}

/// What the engine tells the app. A message type this client does not know arrives as
/// `.unknown`, to be ignored.
public enum ServerMsg: Equatable, Sendable {
    case welcome(engine: String, mode: Mode)
    case phase(Phase)
    case transcript(utterance: UInt64, text: String, isFinal: Bool)
    case acting(action: PlannedAction, seen: Seen?)
    case annotate(action: PlannedAction, seen: Seen?)
    case confirmRequest(action: PlannedAction, seen: Seen?, riskClass: RiskClass, unrequested: Bool, reason: String)
    case refused(action: PlannedAction, seen: Seen?, reason: String)
    case finished(utterance: UInt64, ok: Bool, summary: String)
    case mark(utterance: UInt64, mark: Mark, atMs: UInt64)
    /// The microphone was turned on or off.
    case listening(on: Bool)
    case error(message: String)
    case unknown(type: String)
}

extension ServerMsg: Codable {
    private enum Key: String, CodingKey {
        case v, type, engine, mode, phase, utterance, text, action, seen, unrequested, reason, ok, summary, mark, message, on
        case isFinal = "is_final"
        case riskClass = "class"
        case atMs = "at_ms"
    }

    public struct WrongVersion: Error, Equatable {
        public var got: Int
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Key.self)
        let version = try c.decode(Int.self, forKey: .v)
        guard version == protocolVersion else { throw WrongVersion(got: version) }
        switch try c.decode(String.self, forKey: .type) {
        case "welcome":
            self = .welcome(engine: try c.decode(String.self, forKey: .engine), mode: try c.decode(Mode.self, forKey: .mode))
        case "phase":
            self = .phase(try c.decode(Phase.self, forKey: .phase))
        case "transcript":
            self = .transcript(
                utterance: try c.decode(UInt64.self, forKey: .utterance),
                text: try c.decode(String.self, forKey: .text),
                isFinal: try c.decode(Bool.self, forKey: .isFinal)
            )
        case "acting":
            self = .acting(
                action: try c.decode(PlannedAction.self, forKey: .action),
                seen: try c.decodeIfPresent(Seen.self, forKey: .seen)
            )
        case "annotate":
            self = .annotate(
                action: try c.decode(PlannedAction.self, forKey: .action),
                seen: try c.decodeIfPresent(Seen.self, forKey: .seen)
            )
        case "confirm_request":
            self = .confirmRequest(
                action: try c.decode(PlannedAction.self, forKey: .action),
                seen: try c.decodeIfPresent(Seen.self, forKey: .seen),
                riskClass: try c.decode(RiskClass.self, forKey: .riskClass),
                unrequested: try c.decode(Bool.self, forKey: .unrequested),
                reason: try c.decode(String.self, forKey: .reason)
            )
        case "refused":
            self = .refused(
                action: try c.decode(PlannedAction.self, forKey: .action),
                seen: try c.decodeIfPresent(Seen.self, forKey: .seen),
                reason: try c.decode(String.self, forKey: .reason)
            )
        case "finished":
            self = .finished(
                utterance: try c.decode(UInt64.self, forKey: .utterance),
                ok: try c.decode(Bool.self, forKey: .ok),
                summary: try c.decode(String.self, forKey: .summary)
            )
        case "mark":
            self = .mark(
                utterance: try c.decode(UInt64.self, forKey: .utterance),
                mark: try c.decode(Mark.self, forKey: .mark),
                atMs: try c.decode(UInt64.self, forKey: .atMs)
            )
        case "listening":
            self = .listening(on: try c.decode(Bool.self, forKey: .on))
        case "error":
            self = .error(message: try c.decode(String.self, forKey: .message))
        case let type:
            self = .unknown(type: type)
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Key.self)
        try c.encode(protocolVersion, forKey: .v)
        switch self {
        case .welcome(let engine, let mode):
            try c.encode("welcome", forKey: .type)
            try c.encode(engine, forKey: .engine)
            try c.encode(mode, forKey: .mode)
        case .phase(let phase):
            try c.encode("phase", forKey: .type)
            try c.encode(phase, forKey: .phase)
        case .transcript(let utterance, let text, let isFinal):
            try c.encode("transcript", forKey: .type)
            try c.encode(utterance, forKey: .utterance)
            try c.encode(text, forKey: .text)
            try c.encode(isFinal, forKey: .isFinal)
        case .acting(let action, let seen):
            try c.encode("acting", forKey: .type)
            try c.encode(action, forKey: .action)
            try c.encodeIfPresent(seen, forKey: .seen)
        case .annotate(let action, let seen):
            try c.encode("annotate", forKey: .type)
            try c.encode(action, forKey: .action)
            try c.encodeIfPresent(seen, forKey: .seen)
        case .confirmRequest(let action, let seen, let riskClass, let unrequested, let reason):
            try c.encode("confirm_request", forKey: .type)
            try c.encode(action, forKey: .action)
            try c.encodeIfPresent(seen, forKey: .seen)
            try c.encode(riskClass, forKey: .riskClass)
            try c.encode(unrequested, forKey: .unrequested)
            try c.encode(reason, forKey: .reason)
        case .refused(let action, let seen, let reason):
            try c.encode("refused", forKey: .type)
            try c.encode(action, forKey: .action)
            try c.encodeIfPresent(seen, forKey: .seen)
            try c.encode(reason, forKey: .reason)
        case .finished(let utterance, let ok, let summary):
            try c.encode("finished", forKey: .type)
            try c.encode(utterance, forKey: .utterance)
            try c.encode(ok, forKey: .ok)
            try c.encode(summary, forKey: .summary)
        case .mark(let utterance, let mark, let atMs):
            try c.encode("mark", forKey: .type)
            try c.encode(utterance, forKey: .utterance)
            try c.encode(mark, forKey: .mark)
            try c.encode(atMs, forKey: .atMs)
        case .listening(let on):
            try c.encode("listening", forKey: .type)
            try c.encode(on, forKey: .on)
        case .error(let message):
            try c.encode("error", forKey: .type)
            try c.encode(message, forKey: .message)
        case .unknown(let type):
            try c.encode(type, forKey: .type)
        }
    }

    /// Read one line from the engine.
    public static func parse(line: Data) throws -> ServerMsg {
        try JSONDecoder().decode(ServerMsg.self, from: line)
    }
}

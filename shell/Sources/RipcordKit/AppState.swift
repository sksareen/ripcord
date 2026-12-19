// Everything the windows draw, and how each engine message changes it. No screen, no clock, no
// engine: messages in, state out, so it is tested as plain data.

public struct AppState: Equatable, Sendable {
    public enum Connection: Equatable, Sendable {
        case starting
        case ready(engine: String)
        /// The engine could not be started or has gone. The text is for the user.
        case failed(String)
    }

    public struct Step: Equatable, Sendable, Identifiable {
        public enum Status: Equatable, Sendable {
            case running, done
            case refused(String)
        }

        public var id: UInt64
        public var text: String
        public var status: Status
    }

    public struct Confirmation: Equatable, Sendable {
        public var id: UInt64
        public var question: String
        /// What would happen: `Click “Send” button`.
        public var text: String
        public var reason: String
        /// The action is not something the user's words asked for. The card must say so.
        public var unrequested: Bool
        public var riskClass: RiskClass
    }

    /// Something to draw over the screen, in global display points from the top left.
    public struct Highlight: Equatable, Sendable, Identifiable {
        public enum Kind: Equatable, Sendable {
            /// Where the engine is acting right now.
            case acting
            /// Something pointed out to the user. Stays until the next request.
            case note
            /// What a pending confirmation is about.
            case question
        }

        public var id: UInt64
        public var bounds: ScreenRect
        public var kind: Kind
        public var note: String?
    }

    public struct Outcome: Equatable, Sendable {
        public var ok: Bool
        public var summary: String
    }

    public var connection: Connection = .starting
    public var mode: Mode = .drive
    public var phase: Phase = .idle
    /// The request being worked on, or the last one.
    public var utterance: UInt64?
    public var request: String = ""
    /// `request` is what has been heard so far, and the user may still be speaking.
    public var requestIsDraft = false
    /// The microphone is open.
    public var listening = false
    public var steps: [Step] = []
    public var confirmation: Confirmation?
    public var highlights: [Highlight] = []
    public var outcome: Outcome?
    /// Something the engine could not do with the last message, in its words.
    public var error: String?
    /// Milliseconds from the end of the request to the first action, once known.
    public var firstActionMs: UInt64?
    private var speechEndMs: UInt64?

    public init() {}

    /// A request is under way.
    public var isBusy: Bool {
        phase != .idle
    }

    public mutating func apply(_ message: ServerMsg) {
        switch message {
        case .welcome(let engine, let mode):
            connection = .ready(engine: engine)
            self.mode = mode
        case .phase(let phase):
            self.phase = phase
            if phase != .awaitingConfirm, confirmation != nil {
                confirmation = nil
                highlights.removeAll { $0.kind == .question }
            }
            if phase != .acting {
                finishRunningSteps()
            }
        case .transcript(let utterance, let text, let isFinal):
            if self.utterance != utterance {
                startRequest(utterance)
            }
            request = text
            requestIsDraft = !isFinal
        case .acting(let action, let seen):
            startRequestIfNew(action.utterance)
            finishRunningSteps()
            steps.append(Step(id: action.id, text: Wording.action(action.action, seen: seen), status: .running))
            if confirmation?.id == action.id {
                // The answer was yes.
                confirmation = nil
            }
            highlights.removeAll { $0.kind == .acting || $0.id == action.id }
            if let seen {
                highlights.append(Highlight(id: action.id, bounds: seen.bounds, kind: .acting, note: nil))
            }
        case .annotate(let action, let seen):
            startRequestIfNew(action.utterance)
            finishRunningSteps()
            let note = Wording.action(action.action, seen: seen)
            steps.append(Step(id: action.id, text: note, status: .done))
            if let seen {
                highlights.append(Highlight(id: action.id, bounds: seen.bounds, kind: .note, note: note))
            }
        case .confirmRequest(let action, let seen, let riskClass, let unrequested, let reason):
            startRequestIfNew(action.utterance)
            confirmation = Confirmation(
                id: action.id,
                question: Wording.question(riskClass),
                text: Wording.action(action.action, seen: seen),
                reason: reason,
                unrequested: unrequested,
                riskClass: riskClass
            )
            highlights.removeAll { $0.kind == .question || $0.kind == .acting }
            if let seen {
                highlights.append(Highlight(id: action.id, bounds: seen.bounds, kind: .question, note: nil))
            }
        case .refused(let action, let seen, let reason):
            startRequestIfNew(action.utterance)
            finishRunningSteps()
            steps.removeAll { $0.id == action.id }
            steps.append(Step(id: action.id, text: Wording.action(action.action, seen: seen), status: .refused(reason)))
            if confirmation?.id == action.id {
                confirmation = nil
            }
            highlights.removeAll { $0.id == action.id }
        case .finished(let utterance, let ok, let summary):
            startRequestIfNew(utterance)
            finishRunningSteps()
            outcome = Outcome(ok: ok, summary: summary)
            confirmation = nil
            highlights.removeAll { $0.kind != .note }
        case .mark(let utterance, let mark, let atMs):
            guard utterance == self.utterance else { return }
            switch mark {
            case .speechEnd:
                speechEndMs = atMs
            case .firstActionIssued:
                if let from = speechEndMs, atMs >= from {
                    firstActionMs = atMs - from
                }
            default:
                break
            }
        case .listening(let on):
            listening = on
        case .error(let message):
            error = message
        case .unknown:
            break
        }
    }

    /// The engine process has gone, or never started.
    public mutating func engineLost(_ why: String) {
        connection = .failed(why)
        listening = false
        phase = .idle
        confirmation = nil
        highlights.removeAll()
        finishRunningSteps()
    }

    /// The user dismissed what is pointed out on the screen.
    public mutating func clearNotes() {
        highlights.removeAll { $0.kind == .note }
    }

    private mutating func startRequestIfNew(_ utterance: UInt64) {
        if self.utterance != utterance {
            startRequest(utterance)
        }
    }

    private mutating func startRequest(_ utterance: UInt64) {
        self.utterance = utterance
        request = ""
        requestIsDraft = false
        steps = []
        confirmation = nil
        highlights = []
        outcome = nil
        error = nil
        firstActionMs = nil
        speechEndMs = nil
    }

    private mutating func finishRunningSteps() {
        for index in steps.indices where steps[index].status == .running {
            steps[index].status = .done
        }
    }
}

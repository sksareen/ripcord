#if canImport(AppKit)
import AppKit
import Combine
import RipcordKit

/// The engine's mode, under a name nothing in AppKit or Carbon can also claim.
typealias EngineMode = RipcordKit.Mode

/// The app's one source of truth: the engine process, the state its messages add up to, and
/// what the user is typing. Used from the main thread only.
final class AppModel: ObservableObject {
    @Published private(set) var state = AppState()
    /// What is in the command field.
    @Published var draft = ""
    /// The palette is taking a request, as opposed to showing progress.
    @Published var asking = false

    private var client: EngineClient?
    /// One settings domain whether the app runs from a bundle or from `swift run`.
    private let defaults = UserDefaults(suiteName: "app.ripcord.Ripcord") ?? .standard

    /// The mode to start the engine in. Until Ripcord has been measured on real apps, a new
    /// install starts in guide mode, which shows where to click and touches nothing.
    private var savedMode: EngineMode {
        get { defaults.string(forKey: "mode").flatMap(EngineMode.init(rawValue:)) ?? .guide }
        set { defaults.set(newValue.rawValue, forKey: "mode") }
    }

    /// What plans the steps: `claude`, `ollama:NAME`, `lmstudio:NAME`, `openai:NAME`. Set with
    /// `defaults write app.ripcord.Ripcord model claude`, or RIPCORD_MODEL in the environment.
    private var savedModel: String? {
        defaults.string(forKey: "model")
    }

    func start() {
        client?.shutDown(grace: 0.2)
        client = nil
        state = AppState()
        guard let engine = EngineLocator.find() else {
            state.engineLost("The ripcord engine is not installed. Build it with: cargo install --path crates/ripcord-cli")
            return
        }
        let client = EngineClient(
            executable: engine,
            arguments: EngineLaunch.arguments(mode: savedMode, model: savedModel)
        ) { [weak self] event in
            self?.receive(event)
        }
        do {
            try client.start(client: "ripcord-mac")
            self.client = client
        } catch {
            state.engineLost("The engine at \(engine.path) could not be started: \(error.localizedDescription)")
        }
    }

    func shutDown() {
        client?.shutDown(grace: 0.5)
        client = nil
    }

    private func receive(_ event: EngineClient.Event) {
        switch event {
        case .message(let message):
            state.apply(message)
            // One press of the microphone is one request. It closes when the request ends, so
            // the microphone is never left open behind the user's back.
            if case .finished = message, state.listening {
                send(.listen(on: false))
            }
        case .unreadable(let line, let why):
            NSLog("Ripcord: could not read a line from the engine (%@): %@", why, line)
        case .exited(let status, let stderr):
            client = nil
            state.engineLost(EngineLaunch.explain(status: status, stderr: stderr))
        }
    }

    private func send(_ message: ClientMsg) {
        do {
            guard let client else { throw EngineClient.NotRunning() }
            try client.send(message)
        } catch {
            state.engineLost("The engine is not running.")
        }
    }

    var hasDraft: Bool {
        !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    /// Send what is in the command field.
    func submit() {
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        draft = ""
        asking = false
        send(.text(text))
    }

    func answer(allow: Bool) {
        guard let card = state.confirmation else { return }
        send(.confirm(id: card.id, allow: allow))
    }

    func stop() {
        send(.stop)
    }

    /// Open or close the microphone.
    func toggleListening() {
        if !state.listening {
            // Speaking needs no keyboard: leave it with the window the user is in.
            asking = false
        }
        send(.listen(on: !state.listening))
    }

    func resume() {
        send(.resume)
    }

    func setMode(_ mode: EngineMode) {
        savedMode = mode
        send(.setMode(mode))
    }

    func clearNotes() {
        state.clearNotes()
    }
}
#endif

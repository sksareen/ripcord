#if canImport(AppKit)
import RipcordKit
import SwiftUI

/// The one window the user talks to: a command field when asking, a progress card while the
/// engine works, a question when something needs a yes.
struct PaletteView: View {
    @ObservedObject var model: AppModel
    var submit: () -> Void
    var close: () -> Void
    @FocusState private var fieldFocused: Bool

    init(model: AppModel, submit: @escaping () -> Void, close: @escaping () -> Void) {
        self.model = model
        self.submit = submit
        self.close = close
    }

    private var state: AppState { model.state }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            header
            if case .failed(let why) = state.connection {
                problem(why)
            }
            if !model.asking || state.isBusy {
                progress
            }
            if let card = state.confirmation {
                ConfirmCard(card: card) { model.answer(allow: $0) }
            }
            if let error = state.error {
                Label(error, systemImage: "exclamationmark.bubble")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
        }
        .padding(14)
        .frame(width: 560, alignment: .leading)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(.quaternary))
        .onExitCommand(perform: close)
        .onChange(of: model.asking) { asking in
            fieldFocused = asking
        }
        .onAppear { fieldFocused = model.asking }
    }

    private var header: some View {
        HStack(spacing: 10) {
            Image(systemName: state.phase == .frozen ? "pause.circle.fill" : "cursorarrow.rays")
                .font(.system(size: 18))
                .foregroundStyle(state.isBusy ? Color.accentColor : Color.secondary)
            if model.asking {
                TextField("What should I do?", text: $model.draft)
                    .textFieldStyle(.plain)
                    .font(.system(size: 18))
                    .focused($fieldFocused)
                    .onSubmit(submit)
            } else {
                Text(state.request.isEmpty ? (state.listening ? "Listening…" : "Ripcord") : state.request)
                    .font(.system(size: 16, weight: .medium))
                    .lineLimit(2)
                    .opacity(state.requestIsDraft || state.request.isEmpty ? 0.6 : 1)
                Spacer(minLength: 0)
            }
            Button(action: { model.toggleListening() }) {
                Image(systemName: state.listening ? "mic.fill" : "mic")
                    .font(.system(size: 15))
                    .foregroundStyle(state.listening ? Color.red : Color.secondary)
            }
            .buttonStyle(.plain)
            .help(state.listening ? "Stop listening" : "Talk to Ripcord (⌃⌥M)")
            modeMenu
            if !model.asking {
                Button(action: close) {
                    Image(systemName: "xmark.circle.fill").foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)
                .help("Hide")
            }
        }
    }

    private var modeMenu: some View {
        Menu(Wording.mode(state.mode)) {
            ForEach(EngineMode.allCases, id: \.self) { mode in
                Button("\(Wording.mode(mode)): \(Wording.modeHint(mode))") { model.setMode(mode) }
            }
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .help(Wording.modeHint(state.mode))
    }

    private func problem(_ why: String) -> some View {
        HStack(alignment: .firstTextBaseline) {
            Label(why, systemImage: "exclamationmark.triangle.fill")
                .foregroundStyle(.orange)
                .textSelection(.enabled)
            Spacer()
            Button("Try again") { model.start() }
        }
        .font(.callout)
    }

    @ViewBuilder private var progress: some View {
        let hidden = max(0, state.steps.count - 5)
        if hidden > 0 {
            Text("\(hidden) earlier step\(hidden == 1 ? "" : "s")")
                .font(.caption)
                .foregroundStyle(.tertiary)
        }
        ForEach(state.steps.suffix(5)) { step in
            StepRow(step: step)
        }
        HStack(spacing: 8) {
            if state.isBusy {
                if state.phase == .planning || state.phase == .acting {
                    ProgressView().controlSize(.small)
                }
                Text(Wording.phase(state.phase)).foregroundStyle(.secondary)
                if let ms = state.firstActionMs {
                    Text("first action in \(ms) ms").foregroundStyle(.tertiary)
                }
                Spacer()
                if state.phase == .frozen {
                    Button("Carry on") { model.resume() }
                }
                Button("Stop") { model.stop() }
            } else if let outcome = state.outcome {
                Image(systemName: outcome.ok ? "checkmark.circle.fill" : "xmark.octagon.fill")
                    .foregroundStyle(outcome.ok ? Color.green : Color.orange)
                Text(outcome.summary.isEmpty ? (outcome.ok ? "Done" : "Stopped") : outcome.summary)
                Spacer()
                if state.highlights.contains(where: { $0.kind == .note }) {
                    Button("Clear the notes") { model.clearNotes() }
                }
            }
        }
        .font(.callout)
    }
}

private struct StepRow: View {
    let step: AppState.Step

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            switch step.status {
            case .running:
                Image(systemName: "circle.dotted").foregroundStyle(Color.accentColor)
            case .done:
                Image(systemName: "checkmark").foregroundStyle(.secondary)
            case .refused:
                Image(systemName: "hand.raised.fill").foregroundStyle(.orange)
            }
            VStack(alignment: .leading, spacing: 1) {
                Text(step.text).lineLimit(2)
                if case .refused(let why) = step.status {
                    Text("Not done: \(why)").font(.caption).foregroundStyle(.secondary)
                }
            }
        }
        .font(.callout)
    }
}

/// The question the engine cannot answer for the user. The safe answer is the default one, and
/// an action the user's words did not ask for says so in plain sight.
private struct ConfirmCard: View {
    let card: AppState.Confirmation
    var answer: (Bool) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if card.unrequested {
                Label("You did not ask for this. Something on the screen may be steering Ripcord.", systemImage: "exclamationmark.shield.fill")
                    .font(.callout.weight(.semibold))
                    .foregroundStyle(.red)
            }
            Text(card.question).font(.headline)
            Text(card.text).font(.body)
            Text(card.reason).font(.caption).foregroundStyle(.secondary)
            HStack {
                Spacer()
                Button("Allow") { answer(true) }
                Button("Don't") { answer(false) }
                    .keyboardShortcut(.defaultAction)
            }
        }
        .padding(12)
        .background(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .fill(card.unrequested ? Color.red.opacity(0.12) : Color.orange.opacity(0.12))
        )
    }
}
#endif

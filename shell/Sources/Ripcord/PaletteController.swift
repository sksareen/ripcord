#if canImport(AppKit)
import AppKit
import Combine
import RipcordKit
import SwiftUI

/// A panel that can take typing without making Ripcord the active app, so the app the user was
/// in stays in front and stays the one the engine looks at.
private final class PalettePanel: NSPanel {
    var takesKeys = false

    override var canBecomeKey: Bool { takesKeys }
    override var canBecomeMain: Bool { false }
}

/// Buttons in the panel must work on the first click even though Ripcord is never the active app.
private final class FirstClickHostingView<Content: View>: NSHostingView<Content> {
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
}

final class PaletteController {
    private let model: AppModel
    private let panel: PalettePanel
    private var host: NSView!
    private var watching: Set<AnyCancellable> = []
    private var hideLater: DispatchWorkItem?

    init(model: AppModel) {
        self.model = model
        panel = PalettePanel(
            contentRect: NSRect(x: 0, y: 0, width: 560, height: 60),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: true
        )
        panel.isFloatingPanel = true
        panel.level = .statusBar
        panel.hidesOnDeactivate = false
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        panel.isReleasedWhenClosed = false

        let view = FirstClickHostingView(
            rootView: PaletteView(
                model: model,
                submit: { [weak self] in self?.submit() },
                close: { [weak self] in self?.hide() }
            )
        )
        host = view
        panel.contentView = view

        // The card grows and shrinks with what it shows. Lay it out again after every change,
        // once SwiftUI has had its turn.
        model.objectWillChange
            .receive(on: DispatchQueue.main)
            .sink { [weak self] _ in self?.stateChanged() }
            .store(in: &watching)
    }

    var isAsking: Bool {
        panel.isVisible && model.asking
    }

    /// The shortcut: open the command field, or put it away if it is open and empty.
    func toggle() {
        if isAsking && model.draft.isEmpty {
            hide()
        } else {
            ask()
        }
    }

    /// Show the command field and take the keyboard.
    func ask() {
        hideLater?.cancel()
        model.asking = true
        panel.takesKeys = true
        place()
        panel.makeKeyAndOrderFront(nil)
    }

    func hide() {
        hideLater?.cancel()
        model.asking = false
        panel.takesKeys = false
        panel.orderOut(nil)
    }

    /// Return in the command field. The keyboard goes back to the user's window before the
    /// engine hears the request, because the engine may start typing at once.
    private func submit() {
        guard model.hasDraft else { return }
        giveBackTheKeyboard()
        model.submit()
    }

    /// Stop taking the keyboard but stay on screen. The window the user was in gets the
    /// keyboard back, which matters because that is where the engine is about to type.
    private func giveBackTheKeyboard() {
        guard panel.takesKeys else { return }
        panel.takesKeys = false
        panel.orderOut(nil)
        panel.orderFrontRegardless()
    }

    private func stateChanged() {
        if !model.asking {
            giveBackTheKeyboard()
        }
        let state = model.state
        // A question or a problem must be seen even if the palette was put away.
        let needsEyes = state.confirmation != nil || state.isBusy || state.listening
        if needsEyes && !panel.isVisible {
            panel.orderFrontRegardless()
        }
        if panel.isVisible {
            place()
        }
        hideLater?.cancel()
        if panel.isVisible, !model.asking, !state.isBusy, !state.listening, let outcome = state.outcome {
            // The result stays long enough to read, longer when it is not what was asked for.
            let later = DispatchWorkItem { [weak self] in
                guard let self, !self.model.asking, !self.model.state.isBusy, !self.model.state.listening else { return }
                self.hide()
            }
            hideLater = later
            DispatchQueue.main.asyncAfter(deadline: .now() + (outcome.ok ? 4 : 10), execute: later)
        }
    }

    /// Size the panel to its content and keep its top edge a fifth of the way down the screen
    /// that has the keyboard.
    private func place() {
        host.layoutSubtreeIfNeeded()
        let size = host.fittingSize
        guard let screen = NSScreen.main ?? NSScreen.screens.first, size.width > 0 else { return }
        let visible = screen.visibleFrame
        let top = visible.maxY - visible.height * 0.2
        let frame = NSRect(x: visible.midX - size.width / 2, y: top - size.height, width: size.width, height: size.height)
        if panel.frame != frame {
            panel.setFrame(frame, display: true)
        }
    }
}
#endif

#if canImport(AppKit)
import AppKit
import Carbon.HIToolbox
import Combine
import RipcordKit

final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate {
    private let model = AppModel()
    private var statusItem: NSStatusItem!
    private var palette: PaletteController!
    private var overlay: OverlayController!
    private var hotKey: HotKey?
    private var micHotKey: HotKey?
    private var watching: Set<AnyCancellable> = []

    func applicationDidFinishLaunching(_ notification: Notification) {
        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        let menu = NSMenu()
        menu.delegate = self
        statusItem.menu = menu

        palette = PaletteController(model: model)
        overlay = OverlayController(model: model)
        // Control-Option-Space, from anywhere.
        hotKey = HotKey(keyCode: kVK_Space, modifiers: controlKey | optionKey, id: 1) { [weak self] in
            self?.palette.toggle()
        }

        // Control-Option-M opens and closes the microphone.
        micHotKey = HotKey(keyCode: kVK_ANSI_M, modifiers: controlKey | optionKey, id: 2) { [weak self] in
            self?.model.toggleListening()
        }

        model.objectWillChange
            .receive(on: DispatchQueue.main)
            .sink { [weak self] _ in self?.showStatus() }
            .store(in: &watching)
        showStatus()
        model.start()
    }

    func applicationWillTerminate(_ notification: Notification) {
        // The engine stops whatever it is doing when the app that started it goes.
        model.shutDown()
    }

    private func showStatus() {
        let state = model.state
        let symbol: String
        if case .failed = state.connection {
            symbol = "exclamationmark.triangle"
        } else if state.confirmation != nil {
            symbol = "questionmark.circle.fill"
        } else if state.phase == .frozen {
            symbol = "pause.circle"
        } else if state.listening {
            symbol = "mic.fill"
        } else if state.isBusy {
            symbol = "cursorarrow.motionlines"
        } else {
            symbol = "cursorarrow.rays"
        }
        let image = NSImage(systemSymbolName: symbol, accessibilityDescription: "Ripcord")
        statusItem.button?.image = image
        // Never an invisible menu bar item, even on a system without the symbol.
        statusItem.button?.title = image == nil ? "Ripcord" : ""
    }

    /// The menu is built each time it opens, so it always shows the current state.
    func menuNeedsUpdate(_ menu: NSMenu) {
        menu.removeAllItems()
        let state = model.state

        let status: String
        switch state.connection {
        case .starting: status = "Starting the engine…"
        case .failed(let why): status = why
        case .ready: status = Wording.phase(state.phase)
        }
        let title = NSMenuItem(title: status, action: nil, keyEquivalent: "")
        title.isEnabled = false
        menu.addItem(title)
        menu.addItem(.separator())

        let ask = item(hotKey == nil ? "Ask Ripcord…" : "Ask Ripcord…  ⌃⌥Space", #selector(askRipcord))
        menu.addItem(ask)
        let talk = state.listening ? "Stop listening" : "Talk to Ripcord"
        menu.addItem(item(micHotKey == nil ? talk : "\(talk)  ⌃⌥M", #selector(toggleListening)))
        if state.isBusy {
            menu.addItem(item("Stop", #selector(stop)))
        }
        if state.phase == .frozen {
            menu.addItem(item("Carry on", #selector(resume)))
        }
        if case .failed = state.connection {
            menu.addItem(item("Start the engine again", #selector(restart)))
        }
        menu.addItem(.separator())

        for mode in EngineMode.allCases.reversed() {
            let entry = item(Wording.mode(mode), #selector(pickMode(_:)))
            entry.representedObject = mode.rawValue
            entry.state = state.mode == mode ? .on : .off
            entry.toolTip = Wording.modeHint(mode)
            menu.addItem(entry)
        }
        menu.addItem(.separator())
        menu.addItem(NSMenuItem(title: "Quit Ripcord", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q"))
    }

    private func item(_ title: String, _ action: Selector) -> NSMenuItem {
        let item = NSMenuItem(title: title, action: action, keyEquivalent: "")
        item.target = self
        return item
    }

    @objc private func askRipcord() {
        palette.ask()
    }

    @objc private func toggleListening() {
        model.toggleListening()
    }

    @objc private func stop() {
        model.stop()
    }

    @objc private func resume() {
        model.resume()
    }

    @objc private func restart() {
        model.start()
    }

    @objc private func pickMode(_ sender: NSMenuItem) {
        if let name = sender.representedObject as? String, let mode = EngineMode(rawValue: name) {
            model.setMode(mode)
        }
    }
}
#endif

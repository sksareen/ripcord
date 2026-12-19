// How the app says what the engine is doing, in plain words.

public enum Wording {
    public static func role(_ role: Role) -> String {
        switch role {
        case .button: return "button"
        case .textField: return "text field"
        case .secureTextField: return "password field"
        case .link: return "link"
        case .menuItem: return "menu item"
        case .checkbox: return "checkbox"
        case .tab: return "tab"
        case .row: return "row"
        case .window: return "window"
        case .other(let name):
            return (name.hasPrefix("AX") ? String(name.dropFirst(2)) : name).lowercased()
        }
    }

    /// The thing an action is aimed at: `“Send” button`, or the point when nothing was seen there.
    static func aim(_ target: Target?, _ seen: Seen?) -> String? {
        if let seen {
            let kind = role(seen.role)
            return seen.label.isEmpty ? "an unlabeled \(kind)" : "“\(seen.label)” \(kind)"
        }
        if case .point(let x, let y)? = target {
            return "the point \(Int(x.rounded())), \(Int(y.rounded()))"
        }
        return nil
    }

    /// One line for an action, as a sentence fragment starting with a capital: `Click “Send” button`.
    public static func action(_ action: Action, seen: Seen? = nil) -> String {
        switch action {
        case .click(let target, let button, let count):
            let verb: String
            switch (button, count) {
            case (.right, _): verb = "Right-click"
            case (_, 2): verb = "Double-click"
            case (_, 3...): verb = "Triple-click"
            default: verb = "Click"
            }
            return "\(verb) \(aim(target, seen) ?? "something")"
        case .typeText(let text):
            return "Type “\(text)”"
        case .key(let chord):
            return "Press \(keys(chord))"
        case .scroll(let target, let dx, let dy):
            let way = dy < 0 ? "down" : dy > 0 ? "up" : dx < 0 ? "right" : "left"
            if let aim = aim(target, seen) {
                return "Scroll \(way) in \(aim)"
            }
            return "Scroll \(way)"
        case .drag:
            if let aim = aim(nil, seen) {
                return "Drag \(aim)"
            }
            return "Drag"
        case .openApp(let app):
            return "Open \(app)"
        case .annotate(_, let note):
            return note
        case .wait(let ms):
            return "Wait \(ms) ms"
        case .done(let summary):
            return summary.isEmpty ? "Done" : summary
        case .unknown(let kind):
            return "Do “\(kind)” (this app is older than the engine and cannot say more)"
        }
    }

    /// A key chord the way a Mac menu writes it: `cmd+shift+t` becomes `⇧⌘T`.
    public static func keys(_ chord: String) -> String {
        let symbols: [String: String] = [
            "cmd": "⌘", "command": "⌘", "meta": "⌘", "shift": "⇧", "alt": "⌥", "option": "⌥", "opt": "⌥",
            "ctrl": "⌃", "control": "⌃", "enter": "↩", "return": "↩", "tab": "⇥", "esc": "⎋", "escape": "⎋",
            "space": "Space", "backspace": "⌫", "delete": "⌫", "up": "↑", "down": "↓", "left": "←", "right": "→",
        ]
        let order = ["⌃", "⌥", "⇧", "⌘"]
        var modifiers: [String] = []
        var rest: [String] = []
        for part in chord.split(separator: "+").map({ $0.lowercased() }) {
            let shown = symbols[part] ?? (part.count == 1 ? part.uppercased() : part.prefix(1).uppercased() + part.dropFirst())
            if order.contains(shown) {
                modifiers.append(shown)
            } else {
                rest.append(shown)
            }
        }
        modifiers.sort { order.firstIndex(of: $0)! < order.firstIndex(of: $1)! }
        return modifiers.joined() + rest.joined(separator: " ")
    }

    /// The question on a confirmation card.
    public static func question(_ riskClass: RiskClass) -> String {
        switch riskClass {
        case .send: return "Send this?"
        case .delete: return "Delete this?"
        case .purchase: return "Buy this?"
        case .credential: return "Type into a password field?"
        case .move: return "Move this?"
        case .safe, .unknown: return "Go ahead?"
        }
    }

    public static func mode(_ mode: Mode) -> String {
        switch mode {
        case .drive: return "Drive"
        case .background: return "Background"
        case .guide: return "Guide"
        case .dryRun: return "Dry run"
        }
    }

    public static func modeHint(_ mode: Mode) -> String {
        switch mode {
        case .drive: return "Moves your pointer and types for you"
        case .background: return "Works without taking your pointer"
        case .guide: return "Shows you where to click, touches nothing"
        case .dryRun: return "Plans the steps, performs none"
        }
    }

    public static func phase(_ phase: Phase) -> String {
        switch phase {
        case .idle: return "Ready"
        case .listening: return "Listening"
        case .planning: return "Thinking"
        case .acting: return "Working"
        case .awaitingConfirm: return "Waiting for you"
        case .frozen: return "Paused, you took over"
        }
    }
}

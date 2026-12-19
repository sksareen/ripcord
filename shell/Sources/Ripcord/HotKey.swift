#if canImport(AppKit)
import AppKit
import Carbon.HIToolbox

/// A system-wide keyboard shortcut. Uses the Carbon hot key API, which needs no permission and
/// sees only its own shortcut, never other typing.
final class HotKey {
    private static var actions: [UInt32: () -> Void] = [:]
    private static var handlerInstalled = false
    private static let signature: OSType = 0x5250_4344 // "RPCD"

    private var ref: EventHotKeyRef?
    private let id: UInt32

    /// Returns nil when the shortcut is taken by another app.
    init?(keyCode: Int, modifiers: Int, id: UInt32, action: @escaping () -> Void) {
        self.id = id
        HotKey.installHandler()
        let status = RegisterEventHotKey(
            UInt32(keyCode),
            UInt32(modifiers),
            EventHotKeyID(signature: HotKey.signature, id: id),
            GetApplicationEventTarget(),
            0,
            &ref
        )
        guard status == noErr else { return nil }
        HotKey.actions[id] = action
    }

    deinit {
        if let ref {
            UnregisterEventHotKey(ref)
        }
        HotKey.actions[id] = nil
    }

    private static func installHandler() {
        guard !handlerInstalled else { return }
        handlerInstalled = true
        var spec = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
        InstallEventHandler(
            GetApplicationEventTarget(),
            { _, event, _ in
                var pressed = EventHotKeyID()
                let status = GetEventParameter(
                    event,
                    EventParamName(kEventParamDirectObject),
                    EventParamType(typeEventHotKeyID),
                    nil,
                    MemoryLayout<EventHotKeyID>.size,
                    nil,
                    &pressed
                )
                if status == noErr, pressed.signature == HotKey.signature, let action = HotKey.actions[pressed.id] {
                    action()
                }
                return noErr
            },
            1,
            &spec,
            nil,
            nil
        )
    }
}
#endif

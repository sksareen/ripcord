#if canImport(AppKit)
import AppKit

signal(SIGPIPE, SIG_IGN)
let app = NSApplication.shared
let delegate = AppDelegate()
app.delegate = delegate
// A menu bar app: no Dock icon, no main window.
app.setActivationPolicy(.accessory)
app.run()
#else
print("The Ripcord app runs on macOS. On this system, use the `ripcord` command line tool.")
#endif

#if canImport(AppKit)
import AppKit

signal(SIGPIPE, SIG_IGN)
// The app starts its engine as `ripcord serve`. If the app itself is ever started that way, it
// was mistaken for the engine: stop here, so a mix-up can never start copies without end.
if CommandLine.arguments.dropFirst().first == "serve" {
    FileHandle.standardError.write(Data("ripcord: this is the Ripcord app, not the engine\n".utf8))
    exit(64)
}
let app = NSApplication.shared
let delegate = AppDelegate()
app.delegate = delegate
// A menu bar app: no Dock icon, no main window.
app.setActivationPolicy(.accessory)
app.run()
#else
print("The Ripcord app runs on macOS. On this system, use the `ripcord` command line tool.")
#endif

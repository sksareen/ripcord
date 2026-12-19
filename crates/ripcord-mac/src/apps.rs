//! Running apps: who is in front, and bringing an app back to the front.

use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSWorkspace};
use objc2_foundation::NSString;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    pub pid: i32,
    /// Bundle id, or the process name when the app has none.
    pub bundle_id: String,
    pub name: String,
}

fn describe(app: &NSRunningApplication) -> App {
    let name = app.localizedName().map(|s| s.to_string()).unwrap_or_default();
    App {
        pid: app.processIdentifier(),
        bundle_id: app
            .bundleIdentifier()
            .map(|s| s.to_string())
            .unwrap_or_else(|| name.clone()),
        name,
    }
}

pub fn by_pid(pid: i32) -> Option<App> {
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid).map(|a| describe(&a))
}

/// The frontmost app according to the window server. In a process without a run loop this can
/// lag behind, so eyes ask the accessibility API first and use this as the fallback.
pub fn frontmost() -> Option<App> {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map(|a| describe(&a))
}

/// Pids of the running instances of a bundle id.
pub fn running(bundle_id: &str) -> Vec<i32> {
    let found = NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(bundle_id));
    found.iter().map(|a| a.processIdentifier()).collect()
}

/// Bring an app to the front. Returns false when it is gone or refused.
pub fn activate(pid: i32) -> bool {
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
        .is_some_and(|a| a.activateWithOptions(NSApplicationActivationOptions::empty()))
}

/// Ask an app to quit, the way the Quit menu item does. The app may still ask the user about
/// unsaved work. Returns false when it is already gone.
pub fn quit(pid: i32) -> bool {
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid).is_some_and(|a| a.terminate())
}

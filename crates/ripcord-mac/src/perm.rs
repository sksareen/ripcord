//! Read-only permission checks. Nothing here prompts, and nothing tries to get around a "no".

use objc2_application_services::AXIsProcessTrusted;
use objc2_core_graphics::CGPreflightScreenCaptureAccess;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightListenEventAccess() -> bool;
    fn CGPreflightPostEventAccess() -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Permissions {
    /// Read other apps' windows and act on them (Privacy & Security > Accessibility).
    pub accessibility: bool,
    /// Capture the screen (Privacy & Security > Screen & System Audio Recording).
    pub screen_recording: bool,
    /// See the user's own mouse and keyboard events (Accessibility or Input Monitoring).
    pub listen_events: bool,
    /// Post mouse and keyboard events (Accessibility).
    pub post_events: bool,
}

pub fn check() -> Permissions {
    // SAFETY: these four calls take no arguments and only read the caller's TCC state.
    unsafe {
        Permissions {
            accessibility: AXIsProcessTrusted(),
            screen_recording: CGPreflightScreenCaptureAccess(),
            listen_events: CGPreflightListenEventAccess(),
            post_events: CGPreflightPostEventAccess(),
        }
    }
}

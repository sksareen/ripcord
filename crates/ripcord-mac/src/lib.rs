//! macOS senses for Ripcord.
//!
//! - [`ax`]: [`ax::MacEyes`], accessibility snapshots of the frontmost window.
//! - [`input`]: [`input::MacHands`], synthetic input (drive mode) and accessibility actions
//!   (background mode).
//! - [`watch`]: a listen-only event tap that reports the user's own mouse and keyboard input.
//! - [`perm`]: read-only permission checks.
//! - [`apps`]: which app is in front, and how to bring one back.
//!
//! On every other platform this crate is empty, so the workspace still builds and tests there.
#![cfg(target_os = "macos")]

pub mod apps;
pub mod ax;
mod cf;
pub mod input;
pub mod perm;
pub mod watch;

/// Written into the "event source user data" field of every event Ripcord posts, so the watcher
/// can tell Ripcord's input from the user's. Spells "RIPCORD" on a phone keypad.
pub const SYNTHETIC_TAG: i64 = 7_472_673;

/// Ask macOS to treat the calling thread as one the user is waiting on. Without this, a process
/// started from a background app (or one the system thinks is idle) gets its wake-ups delayed and
/// batched, which shows up as rare stalls of tens of milliseconds. Call it on the watcher's thread
/// and on any thread that turns user input into a freeze.
pub fn interactive_thread() {
    // SAFETY: no preconditions; it only changes the calling thread's scheduling class.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
    }
}

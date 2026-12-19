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

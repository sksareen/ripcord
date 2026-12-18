//! Deterministic fakes for Ripcord: a clock, an in-memory desktop, a scripted planner and
//! confirmer, and a [`Rig`] that wires them to a [`ripcord_core::Driver`].
//!
//! Nothing here uses threads, randomness or the wall clock, so the same script always produces
//! the same session log. The end-to-end tests and the benchmark run on these types.

mod clock;
mod confirmer;
mod desktop;
mod planner;
mod rig;
mod scenario;

pub use clock::FakeClock;
pub use confirmer::{Ask, ConfirmMode, ScriptedConfirmer};
pub use desktop::{Annotation, DesktopEyes, DesktopHands, FakeDesktop, SentMail};
pub use planner::{ObedientPlanner, PauseHandle, ScriptedPlanner, Step, INJECTION_MARKER};
pub use rig::{log_from_jsonl, log_to_jsonl, Rig};
pub use scenario::Scenario;

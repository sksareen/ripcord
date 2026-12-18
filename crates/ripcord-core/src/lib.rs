//! Ripcord core: the parts of the engine that do not touch the operating system.
//!
//! - [`ui`]: what the engine knows about the screen.
//! - [`action`]: what it can do.
//! - [`gate`]: what it is allowed to do.
//! - [`instant`]: the no-model grammar for short commands.
//! - [`session`]: the state machine that decides what happens next.
//! - [`driver`]: traits for eyes, hands, planner and confirmer, a synchronous driver, and
//!   session log replay.
//! - [`protocol`]: the wire format clients speak.

pub mod action;
pub mod driver;
pub mod gate;
pub mod instant;
pub mod protocol;
pub mod session;
pub mod ui;

pub use action::{Action, ActionId, Button, Outcome, PlannedAction, Target, UtteranceId};
pub use driver::{replay, Clock, Confirmer, Driver, Eyes, Hands, LogEntry, PlanPoll, PlanRequest, Planner};
pub use gate::{Policy, ProjectPolicy, RiskClass, Rule, Verdict};
pub use instant::{Control, Instant, InstantPlanner, Keymap};
pub use session::{Effect, Event, Mark, Mode, Phase, Session, Source};
pub use ui::{Element, ElementId, Rect, Role, UiSnapshot};

//! The vocabulary of things Ripcord can do, and where each one came from.

use crate::ui::{ElementId, UiSnapshot};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ActionId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct UtteranceId(pub u64);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    /// An accessibility element, pinned to what it looked like when the planner chose it.
    Element { id: ElementId, fingerprint: u64 },
    /// Raw screen coordinates, from a pointer model or a numbered label that has no element.
    Point { x: f64, y: f64 },
}

impl Target {
    /// Pin a target to an element in this snapshot. `None` if the element is not there.
    pub fn element(snapshot: &UiSnapshot, id: ElementId) -> Option<Target> {
        snapshot.element(id).map(|e| Target::Element {
            id,
            fingerprint: e.fingerprint(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    #[default]
    Left,
    Right,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Action {
    Click {
        target: Target,
        #[serde(default)]
        button: Button,
        #[serde(default = "one")]
        count: u8,
    },
    /// Types into whatever has focus.
    TypeText {
        text: String,
    },
    /// A key chord such as `cmd+shift+t` or `enter`. Lowercase, `+` separated, modifiers first.
    Key {
        chord: String,
    },
    Scroll {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<Target>,
        dx: f64,
        dy: f64,
    },
    Drag {
        from: Target,
        to: Target,
    },
    OpenApp {
        app: String,
    },
    /// Draw on the overlay without touching the app: circle a control, show a note.
    Annotate {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<Target>,
        note: String,
    },
    Wait {
        ms: u32,
    },
    /// The planner considers the request finished.
    Done {
        summary: String,
    },
}

fn one() -> u8 {
    1
}

impl Action {
    /// Actions that never change app state. Guide mode allows only these.
    pub fn is_passive(&self) -> bool {
        matches!(
            self,
            Action::Annotate { .. } | Action::Wait { .. } | Action::Done { .. }
        )
    }

    /// Every target the action touches.
    pub fn targets(&self) -> Vec<&Target> {
        match self {
            Action::Click { target, .. } => vec![target],
            Action::Scroll { target, .. } | Action::Annotate { target, .. } => target.iter().collect(),
            Action::Drag { from, to } => vec![from, to],
            _ => Vec::new(),
        }
    }
}

/// One step of a plan, as queued by the session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedAction {
    pub id: ActionId,
    /// The request this step belongs to.
    pub utterance: UtteranceId,
    pub action: Action,
    /// Snapshot revision the planner was looking at.
    pub seen_rev: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    /// Dry-run: the action was logged but not performed.
    Simulated,
    Failed {
        reason: String,
    },
}

impl Outcome {
    pub fn succeeded(&self) -> bool {
        matches!(self, Outcome::Ok | Outcome::Simulated)
    }
}

//! The wire protocol between the engine and its clients (the menu bar shell, Point, tests).
//!
//! Messages are JSON objects, one per WebSocket text frame or one per line on stdio. Every
//! message carries `v`, the protocol version. The engine rejects a `hello` whose major version
//! it does not speak. See `docs/protocol.md`.

use crate::action::{Action, ActionId, PlannedAction, Target, UtteranceId};
use crate::driver::LogEntry;
use crate::gate::RiskClass;
use crate::session::{Effect, Event, Mark, Mode, Phase};
use crate::ui::{Rect, Role, UiSnapshot};
use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope<T> {
    pub v: u32,
    #[serde(flatten)]
    pub msg: T,
}

impl<T> Envelope<T> {
    pub fn new(msg: T) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            msg,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    Hello {
        client: String,
    },
    SetMode {
        mode: Mode,
    },
    /// A typed request. Voice requests come from the engine's own microphone pipeline.
    Text {
        text: String,
    },
    /// Hold-to-talk: open and close the microphone.
    Listen {
        on: bool,
    },
    Confirm {
        id: ActionId,
        allow: bool,
    },
    Resume,
    Stop,
}

/// The element an action is aimed at, as it was on screen when the message was sent. Enough for
/// a client to say what is happening ("Click Send") and to draw on the right spot, without ever
/// being sent the screen itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    pub label: String,
    pub role: Role,
    pub bounds: Rect,
}

impl Seen {
    /// The first element `action` is aimed at, if it has one and it is on `screen`.
    pub fn of(action: &PlannedAction, screen: &UiSnapshot) -> Option<Seen> {
        action
            .action
            .targets()
            .into_iter()
            .find_map(|target| match target {
                Target::Element { id, .. } => screen.element(*id).map(|e| Seen {
                    label: e.label.clone(),
                    role: e.role.clone(),
                    bounds: e.bounds,
                }),
                Target::Point { .. } => None,
            })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    /// The reply to `hello` and to `set_mode`: who the engine is and the mode now in force.
    Welcome {
        engine: String,
        mode: Mode,
    },
    Phase {
        phase: Phase,
    },
    Transcript {
        utterance: UtteranceId,
        text: String,
        is_final: bool,
    },
    /// An action was released to the hands.
    Acting {
        action: PlannedAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seen: Option<Seen>,
    },
    /// Draw this on the overlay.
    Annotate {
        action: PlannedAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seen: Option<Seen>,
    },
    ConfirmRequest {
        action: PlannedAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seen: Option<Seen>,
        class: RiskClass,
        unrequested: bool,
        reason: String,
    },
    Refused {
        action: PlannedAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seen: Option<Seen>,
        reason: String,
    },
    Finished {
        utterance: UtteranceId,
        ok: bool,
        summary: String,
    },
    Mark {
        utterance: UtteranceId,
        mark: Mark,
        at_ms: u64,
    },
    /// The microphone was turned on or off. Sent in answer to `listen`, and on its own when
    /// the microphone is lost.
    Listening {
        on: bool,
    },
    Error {
        message: String,
    },
}

impl ServerMsg {
    /// What a client is told about one line of the session log, if anything. `screen` is the
    /// screen as of that line, used to describe what each action is aimed at.
    ///
    /// This is the whole mapping from the session to the wire. Planning is internal (a client
    /// sees `phase: planning`, not the plan requests), and screen snapshots stay in the engine.
    pub fn from_log(entry: &LogEntry, screen: &UiSnapshot) -> Option<ServerMsg> {
        let effect = match entry {
            LogEntry::Event {
                event: Event::Heard {
                    id, text, is_final, ..
                },
                ..
            } => {
                return Some(ServerMsg::Transcript {
                    utterance: *id,
                    text: text.clone(),
                    is_final: *is_final,
                })
            }
            LogEntry::Effect { effect, .. } => effect,
            _ => return None,
        };
        let seen = |action: &PlannedAction| Seen::of(action, screen);
        Some(match effect {
            Effect::Phase { phase } => ServerMsg::Phase { phase: *phase },
            Effect::Execute { action, .. } if matches!(action.action, Action::Annotate { .. }) => {
                ServerMsg::Annotate {
                    seen: seen(action),
                    action: action.clone(),
                }
            }
            Effect::Execute { action, .. } => ServerMsg::Acting {
                seen: seen(action),
                action: action.clone(),
            },
            Effect::AskConfirm {
                action,
                class,
                unrequested,
                reason,
            } => ServerMsg::ConfirmRequest {
                seen: seen(action),
                action: action.clone(),
                class: *class,
                unrequested: *unrequested,
                reason: reason.clone(),
            },
            Effect::Refused { action, reason } => ServerMsg::Refused {
                seen: seen(action),
                action: action.clone(),
                reason: reason.clone(),
            },
            Effect::Finished {
                utterance,
                ok,
                summary,
            } => ServerMsg::Finished {
                utterance: *utterance,
                ok: *ok,
                summary: summary.clone(),
            },
            Effect::Mark {
                utterance,
                mark,
                at_ms,
            } => ServerMsg::Mark {
                utterance: *utterance,
                mark: *mark,
                at_ms: *at_ms,
            },
            Effect::RequestPlan { .. } | Effect::CancelPlan { .. } => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_is_flat_json_with_a_version() {
        let json = serde_json::to_value(Envelope::new(ClientMsg::Text {
            text: "scroll down".into(),
        }))
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({"v": 1, "type": "text", "text": "scroll down"})
        );
        let back: Envelope<ClientMsg> = serde_json::from_value(json).unwrap();
        assert_eq!(
            back.msg,
            ClientMsg::Text {
                text: "scroll down".into()
            }
        );
    }

    #[test]
    fn unit_messages_round_trip() {
        let s = serde_json::to_string(&Envelope::new(ClientMsg::Stop)).unwrap();
        assert_eq!(s, r#"{"v":1,"type":"stop"}"#);
        let back: Envelope<ClientMsg> = serde_json::from_str(&s).unwrap();
        assert_eq!(back.msg, ClientMsg::Stop);
    }
}

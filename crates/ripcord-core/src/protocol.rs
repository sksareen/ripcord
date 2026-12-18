//! The wire protocol between the engine and its clients (the menu bar shell, Point, tests).
//!
//! Messages are JSON objects, one per WebSocket text frame or one per line on stdio. Every
//! message carries `v`, the protocol version. The engine rejects a `hello` whose major version
//! it does not speak. See `docs/protocol.md`.

use crate::action::{ActionId, PlannedAction, UtteranceId};
use crate::gate::RiskClass;
use crate::session::{Mark, Mode, Phase};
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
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
    },
    /// Draw this on the overlay.
    Annotate {
        action: PlannedAction,
    },
    ConfirmRequest {
        action: PlannedAction,
        class: RiskClass,
        unrequested: bool,
        reason: String,
    },
    Refused {
        action: PlannedAction,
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
    Error {
        message: String,
    },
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

//! A recorded conversation between a client and the demo engine, kept in the repository as the
//! contract for clients written in other languages. The Swift shell's tests decode every line of
//! it, so a change to the wire format that the shell cannot read fails there.
//!
//! When the format changes on purpose, regenerate the file:
//! `RIPCORD_UPDATE_GOLDEN=1 cargo test -p ripcord-engine --test golden`

#[path = "../demo_support.rs"]
mod demo_support;

use ripcord_core::protocol::{Envelope, ServerMsg};
use ripcord_core::Mode;
use serde_json::{json, Value};
use std::path::PathBuf;

const GOLDEN: &str = "../../shell/Tests/RipcordKitTests/Fixtures/session.jsonl";

/// What the client says, in order. `"confirm"` lines get the id of the pending request.
fn script() -> Vec<Value> {
    vec![
        json!({"v": 1, "type": "text", "text": "too early"}),
        json!({"v": 1, "type": "hello", "client": "golden"}),
        json!({"v": 1, "type": "text", "text": "scroll down"}),
        json!({"v": 1, "type": "text", "text": "archive the first message"}),
        json!({"v": 1, "type": "text", "text": "send bob an email about lunch"}),
        json!({"v": 1, "type": "confirm", "allow": true}),
        json!({"v": 1, "type": "text", "text": "delete the message from bob"}),
        json!({"v": 1, "type": "confirm", "allow": false}),
        json!({"v": 1, "type": "text", "text": "fill in my password"}),
        json!({"v": 1, "type": "text", "text": "book me a flight"}),
        json!({"v": 1, "type": "set_mode", "mode": "guide"}),
        json!({"v": 1, "type": "text", "text": "how do I archive a message?"}),
        json!({"v": 1, "type": "set_mode", "mode": "drive"}),
        json!({"v": 1, "type": "listen", "on": true}),
        json!({"v": 1, "type": "listen", "on": false}),
        json!({"v": 1, "type": "hologram"}),
        json!({"v": 1, "type": "resume"}),
        json!({"v": 1, "type": "stop"}),
    ]
}

/// JSON with object keys in alphabetical order, so the file does not depend on which serde_json
/// features the rest of the build happens to turn on.
fn canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, key) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                canonical(&map[key], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical(item, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// One line of the file: who spoke, then the message. `from` sorts before `msg`.
fn line(from: &str, msg: &Value) -> String {
    let mut out = String::new();
    canonical(&json!({"from": from, "msg": msg}), &mut out);
    out
}

fn record() -> String {
    let (mut engine, _desktop) = demo_support::engine(Mode::Drive);
    let mut lines = Vec::new();
    let mut pending = None;
    for mut said in script() {
        if said["type"] == "confirm" {
            said["id"] = json!(pending.take().expect("a confirmation is pending"));
        }
        lines.push(line("client", &said));
        let mut replies = engine.handle_line(&said.to_string());
        for _ in 0..10_000 {
            if !engine.wants_tick() {
                break;
            }
            replies.extend(engine.tick());
        }
        for reply in replies {
            if let ServerMsg::ConfirmRequest { action, .. } = &reply {
                pending = Some(action.id.0);
            }
            let msg = serde_json::to_value(Envelope::new(reply)).expect("messages serialize");
            lines.push(line("engine", &msg));
        }
    }
    lines.join("\n") + "\n"
}

#[test]
fn the_recorded_conversation_is_current_and_covers_every_message() {
    let recorded = record();
    for kind in [
        "welcome",
        "phase",
        "transcript",
        "acting",
        "annotate",
        "confirm_request",
        "refused",
        "finished",
        "mark",
        "listening",
        "error",
    ] {
        assert!(
            recorded.contains(&format!("\"type\":\"{kind}\"")),
            "the conversation never produces a {kind} message"
        );
    }
    assert!(recorded.contains("\"seen\":{"));

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(GOLDEN);
    if std::env::var_os("RIPCORD_UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, &recorded).expect("the fixture can be written");
    }
    let on_disk = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        on_disk == recorded,
        "{} is out of date. Run: RIPCORD_UPDATE_GOLDEN=1 cargo test -p ripcord-engine --test golden",
        path.display()
    );
}

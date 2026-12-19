//! The engine spoken to in the wire protocol, on the fake desktop with scripted models.

use ripcord_brain::model::fake::{whole, Chunk, ScriptedModel};
use ripcord_brain::{BrainConfig, ChatRequest, Ladder, StreamingPlanner};
use ripcord_core::protocol::{ClientMsg, ServerMsg};
use ripcord_core::*;
use ripcord_engine::{serve, Ears, Engine, NoTouch, Speech, Touch};
use ripcord_fakes::{DesktopEyes, DesktopHands, FakeClock, FakeDesktop, Scenario};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

type TestEngine = Engine<DesktopEyes, DesktopHands, Ladder, FakeClock>;
type Seen = Arc<Mutex<Vec<ChatRequest>>>;

fn engine(mode: Mode, model: ScriptedModel) -> (TestEngine, FakeDesktop, Seen) {
    let seen = model.requests();
    let clock = FakeClock::new();
    let desktop = FakeDesktop::new(Scenario::mail(), clock.clone());
    let config = BrainConfig {
        settle_ms: 0,
        ..BrainConfig::default()
    };
    let planner = Ladder::new()
        .rung("instant", InstantPlanner::new(Keymap::mac()))
        .rung("model", StreamingPlanner::new(model, config));
    let engine = Engine::new(
        mode,
        Policy::default(),
        desktop.eyes(),
        desktop.hands(),
        planner,
        clock,
    );
    (engine, desktop, seen)
}

fn no_model() -> ScriptedModel {
    ScriptedModel::replies(vec![])
}

/// A model whose reply never arrives.
fn stuck() -> ScriptedModel {
    ScriptedModel::respond(|_, _| vec![Chunk::Pause; 1_000_000])
}

fn hello(engine: &mut TestEngine) {
    let out = engine.handle(ClientMsg::Hello {
        client: "test".into(),
    });
    assert!(matches!(out[..], [ServerMsg::Welcome { .. }]));
}

fn say(engine: &mut TestEngine, text: &str) -> Vec<ServerMsg> {
    let mut out = engine.handle(ClientMsg::Text { text: text.into() });
    settle(engine, &mut out);
    out
}

/// Tick until the planner has nothing more to give without outside help.
fn settle(engine: &mut TestEngine, out: &mut Vec<ServerMsg>) {
    for _ in 0..200 {
        if !engine.wants_tick() {
            return;
        }
        out.extend(engine.tick());
    }
}

/// The messages worth asserting on, in short form. Latency marks are left out.
fn brief(messages: &[ServerMsg]) -> Vec<String> {
    messages
        .iter()
        .filter_map(|m| {
            Some(match m {
                ServerMsg::Welcome { mode, .. } => format!("welcome {mode:?}"),
                ServerMsg::Phase { phase } => format!("phase {phase:?}"),
                ServerMsg::Transcript { text, is_final, .. } => {
                    format!("transcript {text}{}", if *is_final { "" } else { "…" })
                }
                ServerMsg::Listening { on } => format!("listening {on}"),
                ServerMsg::Acting { action, .. } => format!("acting {}", verb(&action.action)),
                ServerMsg::Annotate { action, .. } => format!("annotate {}", verb(&action.action)),
                ServerMsg::ConfirmRequest {
                    class, unrequested, ..
                } => format!("confirm {class:?} unrequested={unrequested}"),
                ServerMsg::Refused { reason, .. } => format!("refused {reason}"),
                ServerMsg::Finished { ok, summary, .. } => format!("finished {ok} {summary}"),
                ServerMsg::Error { message } => format!("error {message}"),
                ServerMsg::Mark { .. } => return None,
            })
        })
        .collect()
}

fn verb(action: &Action) -> String {
    serde_json::to_value(action).unwrap()["do"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn a_client_must_say_hello_in_a_version_the_engine_speaks() {
    let (mut engine, _, _) = engine(Mode::Drive, no_model());
    let early = engine.handle_line(r#"{"v":1,"type":"text","text":"scroll down"}"#);
    assert_eq!(brief(&early), ["error say hello first"]);
    assert!(!engine.is_busy());

    let future = engine.handle_line(r#"{"v":2,"type":"hello","client":"shell"}"#);
    assert!(brief(&future)[0].starts_with("error this engine speaks protocol version 1"));
    let garbage = engine.handle_line("{not json");
    assert!(brief(&garbage)[0].starts_with("error could not read that message"));

    let welcome = engine.handle_line(r#"{"v":1,"type":"hello","client":"shell"}"#);
    let ServerMsg::Welcome { engine: name, mode } = &welcome[0] else {
        panic!("{welcome:?}")
    };
    assert!(name.starts_with("ripcord "));
    assert_eq!(*mode, Mode::Drive);

    assert_eq!(
        brief(&engine.handle_line(r#"{"v":1,"type":"text","text":"  "}"#)),
        ["error there is nothing to do: the text is empty"]
    );
}

#[test]
fn an_instant_command_is_told_from_transcript_to_idle() {
    let (mut engine, desktop, seen) = engine(Mode::Drive, no_model());
    hello(&mut engine);
    let out = say(&mut engine, "scroll down");
    assert_eq!(
        brief(&out),
        [
            "transcript scroll down",
            "phase Planning",
            "acting scroll",
            "phase Acting",
            "phase Planning",
            "finished true ",
            "phase Idle",
        ]
    );
    let marks: Vec<Mark> = out
        .iter()
        .filter_map(|m| match m {
            ServerMsg::Mark { mark, .. } => Some(*mark),
            _ => None,
        })
        .collect();
    assert_eq!(
        marks,
        [
            Mark::SpeechEnd,
            Mark::FirstActionIssued,
            Mark::FirstActionDone,
            Mark::Finished
        ]
    );
    assert_eq!(desktop.performed(), 1);
    assert!(seen.lock().unwrap().is_empty());
    assert!(!engine.is_busy());
}

#[test]
fn a_risky_action_waits_for_the_client_to_answer() {
    let send = || {
        ScriptedModel::replies(vec![whole(
            "type \"bob@example.com\" in \"To\"\nclick \"Send\"\ndone \"Sent\"\n",
        )])
    };

    let (mut engine, desktop, _) = engine(Mode::Drive, send());
    hello(&mut engine);
    let out = say(&mut engine, "send the email");
    let told = brief(&out);
    assert_eq!(
        told[told.len() - 2..],
        ["confirm Send unrequested=false", "phase AwaitingConfirm"]
    );
    let Some(ServerMsg::ConfirmRequest { action, .. }) =
        out.iter().find(|m| matches!(m, ServerMsg::ConfirmRequest { .. }))
    else {
        panic!("{out:?}")
    };
    // The client is told what the action is aimed at, so it can say and show it.
    let Some(ServerMsg::ConfirmRequest { seen: Some(seen), .. }) =
        out.iter().find(|m| matches!(m, ServerMsg::ConfirmRequest { .. }))
    else {
        panic!("{out:?}")
    };
    assert_eq!((seen.label.as_str(), &seen.role), ("Send", &Role::Button));
    assert_eq!(seen.bounds, Rect::new(0.0, 330.0, 80.0, 24.0));
    // Nothing happens, however long the user takes.
    assert!(engine.is_busy() && !engine.wants_tick());
    assert!(engine.tick().is_empty());
    assert!(desktop.sent().is_empty());

    let mut after = engine.handle(ClientMsg::Confirm {
        id: action.id,
        allow: true,
    });
    settle(&mut engine, &mut after);
    assert_eq!(
        brief(&after),
        [
            "acting click",
            "phase Acting",
            "phase Planning",
            "finished true Sent",
            "phase Idle"
        ]
    );
    assert_eq!(desktop.sent().len(), 1);

    let (mut engine, desktop, _) = self::engine(Mode::Drive, send());
    hello(&mut engine);
    let out = say(&mut engine, "send the email");
    let id = out
        .iter()
        .find_map(|m| match m {
            ServerMsg::ConfirmRequest { action, .. } => Some(action.id),
            _ => None,
        })
        .unwrap();
    // An answer for some other action changes nothing.
    assert!(engine
        .handle(ClientMsg::Confirm {
            id: ActionId(id.0 + 100),
            allow: true
        })
        .is_empty());
    let after = engine.handle(ClientMsg::Confirm { id, allow: false });
    assert_eq!(
        brief(&after),
        ["refused declined", "finished false declined", "phase Idle"]
    );
    assert!(desktop.sent().is_empty());
}

#[test]
fn typed_stop_and_the_stop_message_both_stop() {
    for stop_by_text in [true, false] {
        let (mut engine, desktop, _) = engine(Mode::Drive, stuck());
        hello(&mut engine);
        engine.handle(ClientMsg::Text {
            text: "archive the first message".into(),
        });
        assert!(engine.is_busy());
        let out = if stop_by_text {
            engine.handle(ClientMsg::Text { text: "stop".into() })
        } else {
            engine.handle(ClientMsg::Stop)
        };
        assert_eq!(brief(&out), ["finished false stopped", "phase Idle"]);
        assert!(!engine.is_busy());
        assert_eq!(desktop.performed(), 0);
    }
}

#[test]
fn touching_the_mouse_freezes_until_resume() {
    let model = ScriptedModel::replies(vec![vec![
        Chunk::Text("click \"Alice\"\n".into()),
        Chunk::Pause,
        Chunk::Text("click \"Archive\"\ndone \"Archived it\"\n".into()),
    ]]);
    let (mut engine, desktop, _) = engine(Mode::Drive, model);
    hello(&mut engine);
    engine.handle(ClientMsg::Text {
        text: "archive the first message".into(),
    });
    assert_eq!(desktop.performed(), 1);

    assert_eq!(brief(&engine.physical_input()), ["phase Frozen"]);
    assert!(engine.is_frozen() && !engine.wants_tick());
    assert!(engine.tick().is_empty());
    assert_eq!(desktop.performed(), 1);

    let mut out = engine.handle(ClientMsg::Resume);
    settle(&mut engine, &mut out);
    assert_eq!(brief(&out).last().map(String::as_str), Some("phase Idle"));
    assert!(brief(&out).contains(&"finished true Archived it".to_string()));
    assert_eq!(desktop.archived().len(), 1);
}

#[test]
fn set_mode_is_acknowledged_and_reaches_the_planner() {
    let model = ScriptedModel::respond(|req, _| {
        assert!(req.user.contains("Mode: guide."), "{}", req.user);
        whole("note \"Archive\" \"Click here\"\ndone \"Shown\"\n")
    });
    let (mut engine, desktop, seen) = engine(Mode::Drive, model);
    hello(&mut engine);
    let out = engine.handle_line(r#"{"v":1,"type":"set_mode","mode":"guide"}"#);
    assert_eq!(brief(&out), ["welcome Guide"]);
    let out = say(&mut engine, "how do I archive this?");
    assert!(
        brief(&out).contains(&"annotate annotate".to_string()),
        "{:?}",
        brief(&out)
    );
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert_eq!(desktop.annotations().len(), 1);
    assert_eq!(desktop.archived().len(), 0);
}

#[test]
fn the_log_handed_to_a_sink_replays() {
    let model = ScriptedModel::replies(vec![whole(
        "click \"Alice\"\nclick \"Archive\"\ndone \"Archived it\"\n",
    )]);
    let (engine, _, _) = engine(Mode::Drive, model);
    let log = Rc::new(RefCell::new(Vec::new()));
    let sink = log.clone();
    let mut engine = engine.log_to(move |entry| sink.borrow_mut().push(entry.clone()));
    hello(&mut engine);
    say(&mut engine, "scroll down");
    say(&mut engine, "archive the first message");
    let log = log.borrow();
    assert!(matches!(log[0], LogEntry::Start { .. }));
    assert!(replay(&log).expect("the pieces, in order, are the whole log") > 10);
}

fn read_until(lines: &mut impl Iterator<Item = Value>, got: &mut Vec<Value>, done: impl Fn(&Value) -> bool) {
    for msg in lines {
        let stop = done(&msg);
        got.push(msg);
        if stop {
            return;
        }
    }
    panic!("the engine hung up first: {got:?}");
}

#[test]
fn serve_speaks_json_lines_and_stops_when_the_client_leaves() {
    let (to_engine, mut client_out) = std::io::pipe().unwrap();
    let (from_engine, engine_out) = std::io::pipe().unwrap();
    let client = std::thread::spawn(move || {
        let mut lines = BufReader::new(from_engine)
            .lines()
            .map(|l| serde_json::from_str::<Value>(&l.unwrap()).unwrap());
        let mut got = Vec::new();
        writeln!(client_out, r#"{{"v":1,"type":"hello","client":"shell"}}"#).unwrap();
        read_until(&mut lines, &mut got, |m| m["type"] == "welcome");
        writeln!(
            client_out,
            "\n{}",
            json!({"v": 1, "type": "text", "text": "scroll down"})
        )
        .unwrap();
        read_until(&mut lines, &mut got, |m| m["phase"] == "idle");
        // A request the client walks away from.
        writeln!(
            client_out,
            "{}",
            json!({"v": 1, "type": "text", "text": "archive the first message"})
        )
        .unwrap();
        read_until(&mut lines, &mut got, |m| m["phase"] == "planning");
        drop(client_out);
        got.extend(lines);
        got
    });

    let (mut engine, desktop, _) = engine(Mode::Drive, stuck());
    serve(&mut engine, BufReader::new(to_engine), engine_out, NoTouch).unwrap();
    let got = client.join().unwrap();

    assert!(got.iter().all(|m| m["v"] == 1));
    assert_eq!(got[0]["type"], "welcome");
    let acting = got.iter().find(|m| m["type"] == "acting").unwrap();
    assert_eq!(acting["action"]["action"]["do"], "scroll");
    assert!(
        acting.get("seen").is_none(),
        "a scroll with no target is aimed at nothing"
    );
    assert!(got
        .iter()
        .any(|m| m["type"] == "finished" && m["utterance"] == 1 && m["ok"] == true));
    // The second request was stopped when the client left.
    assert!(got
        .iter()
        .any(|m| m["type"] == "finished" && m["utterance"] == 2 && m["summary"] == "stopped"));
    assert!(!engine.is_busy());
    assert_eq!(desktop.performed(), 1);
}

/// Reports a touch on its third poll, and remembers being told the freeze is over.
struct TouchOnce {
    polls: AtomicUsize,
    lifted: Arc<AtomicBool>,
}

impl Touch for TouchOnce {
    fn touched(&mut self, _: Mode) -> bool {
        self.polls.fetch_add(1, Ordering::SeqCst) == 2
    }

    fn lifted(&mut self) {
        self.lifted.store(true, Ordering::SeqCst);
    }
}

#[test]
fn serve_freezes_on_touch_and_lifts_on_resume() {
    let (to_engine, mut client_out) = std::io::pipe().unwrap();
    let (from_engine, engine_out) = std::io::pipe().unwrap();
    let client = std::thread::spawn(move || {
        let mut lines = BufReader::new(from_engine)
            .lines()
            .map(|l| serde_json::from_str::<Value>(&l.unwrap()).unwrap());
        let mut got = Vec::new();
        writeln!(
            client_out,
            "{}",
            json!({"v": 1, "type": "hello", "client": "shell"})
        )
        .unwrap();
        writeln!(
            client_out,
            "{}",
            json!({"v": 1, "type": "text", "text": "archive the first message"})
        )
        .unwrap();
        read_until(&mut lines, &mut got, |m| m["phase"] == "frozen");
        writeln!(client_out, "{}", json!({"v": 1, "type": "resume"})).unwrap();
        read_until(&mut lines, &mut got, |m| m["phase"] == "planning");
        writeln!(client_out, "{}", json!({"v": 1, "type": "stop"})).unwrap();
        read_until(&mut lines, &mut got, |m| m["phase"] == "idle");
        got
    });

    let lifted = Arc::new(AtomicBool::new(false));
    let touch = TouchOnce {
        polls: AtomicUsize::new(0),
        lifted: lifted.clone(),
    };
    let (mut engine, desktop, _) = engine(Mode::Drive, stuck());
    serve(&mut engine, BufReader::new(to_engine), engine_out, touch).unwrap();
    client.join().unwrap();
    assert!(lifted.load(Ordering::SeqCst));
    assert_eq!(desktop.performed(), 0);
}

/// The user's hands while a confirmation is on screen: moving whenever `moving` is set, until the
/// engine says the gesture that answered it is settling.
struct HandsOnTheMouse {
    moving: Arc<AtomicBool>,
    settled: Arc<AtomicUsize>,
}

impl Touch for HandsOnTheMouse {
    fn touched(&mut self, _: Mode) -> bool {
        self.moving.load(Ordering::SeqCst)
    }

    fn settle(&mut self, _: std::time::Duration) {
        self.moving.store(false, Ordering::SeqCst);
        self.settled.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn answering_a_confirmation_by_hand_does_not_freeze() {
    let (to_engine, mut client_out) = std::io::pipe().unwrap();
    let (from_engine, engine_out) = std::io::pipe().unwrap();
    let moving = Arc::new(AtomicBool::new(false));
    let settled = Arc::new(AtomicUsize::new(0));
    let hand = moving.clone();
    let client = std::thread::spawn(move || {
        let mut lines = BufReader::new(from_engine)
            .lines()
            .map(|l| serde_json::from_str::<Value>(&l.unwrap()).unwrap());
        let mut got = Vec::new();
        writeln!(
            client_out,
            "{}",
            json!({"v": 1, "type": "hello", "client": "shell"})
        )
        .unwrap();
        writeln!(
            client_out,
            "{}",
            json!({"v": 1, "type": "text", "text": "send the email"})
        )
        .unwrap();
        read_until(&mut lines, &mut got, |m| m["phase"] == "awaiting_confirm");
        let id = got.iter().find(|m| m["type"] == "confirm_request").unwrap()["action"]["id"].clone();
        // The pointer travels to the Allow button, and the click is passed on.
        hand.store(true, Ordering::SeqCst);
        writeln!(client_out, "{}", json!({"v": 1, "type": "listen", "on": false})).unwrap();
        read_until(&mut lines, &mut got, |m| m["type"] == "listening");
        writeln!(
            client_out,
            "{}",
            json!({"v": 1, "type": "confirm", "id": id, "allow": true})
        )
        .unwrap();
        // Read to the end of the request: hanging up earlier would break the engine's pipe
        // while it is still writing.
        read_until(&mut lines, &mut got, |m| m["phase"] == "idle");
        got
    });

    let model = ScriptedModel::replies(vec![whole(
        "type \"bob@example.com\" in \"To\"\nclick \"Send\"\ndone \"Sent\"\n",
    )]);
    let touch = HandsOnTheMouse {
        moving,
        settled: settled.clone(),
    };
    let (mut engine, desktop, _) = engine(Mode::Drive, model);
    serve(&mut engine, BufReader::new(to_engine), engine_out, touch).unwrap();
    let got = client.join().unwrap();

    assert!(got.iter().all(|m| m["phase"] != "frozen"), "{got:#?}");
    assert!(
        got.iter().any(|m| m["type"] == "finished" && m["ok"] == true),
        "{got:#?}"
    );
    assert!(desktop.sent().len() == 1);
    // Once for the typed request, once for the click on Allow.
    assert_eq!(settled.load(Ordering::SeqCst), 2);
}

/// A microphone that hears what the test tells it to, one piece per poll while it is on.
#[derive(Clone, Default)]
struct ScriptedEars {
    on: Rc<Cell<bool>>,
    heard: Rc<RefCell<VecDeque<Speech>>>,
}

impl ScriptedEars {
    fn hear(&self, utterance: u64, text: &str, is_final: bool) {
        self.heard.borrow_mut().push_back(Speech::Words {
            utterance,
            text: text.into(),
            is_final,
        });
    }
}

impl Ears for ScriptedEars {
    fn listen(&mut self, on: bool) -> Result<(), String> {
        self.on.set(on);
        Ok(())
    }

    fn is_on(&self) -> bool {
        self.on.get()
    }

    fn poll(&mut self) -> Vec<Speech> {
        self.heard.borrow_mut().pop_front().into_iter().collect()
    }
}

fn listen(engine: &mut TestEngine, on: bool) -> Vec<ServerMsg> {
    let mut out = engine.handle(ClientMsg::Listen { on });
    settle(engine, &mut out);
    out
}

#[test]
fn an_engine_without_a_microphone_says_so() {
    let (mut engine, _, _) = engine(Mode::Drive, no_model());
    hello(&mut engine);
    assert_eq!(
        brief(&listen(&mut engine, true)),
        ["listening false", "error this engine was built without voice"]
    );
    assert!(!engine.wants_tick());
}

#[test]
fn spoken_words_arrive_as_drafts_and_the_final_ones_are_acted_on() {
    let ears = ScriptedEars::default();
    let (engine, desktop, _) = engine(Mode::Drive, no_model());
    let mut engine = engine.with_ears(ears.clone());
    hello(&mut engine);
    // A typed request first, so the two ways of numbering utterances have to be kept apart.
    say(&mut engine, "scroll up");

    ears.hear(1, "scroll", false);
    ears.hear(1, "scroll down", false);
    ears.hear(1, "scroll down", true);
    let out = listen(&mut engine, true);
    assert_eq!(
        brief(&out),
        [
            "listening true",
            "transcript scroll…",
            "phase Listening",
            "transcript scroll down…",
            "transcript scroll down",
            "phase Planning",
            "acting scroll",
            "phase Acting",
            "phase Planning",
            "finished true ",
            "phase Idle",
        ]
    );
    let spoken: Vec<u64> = out
        .iter()
        .filter_map(|m| match m {
            ServerMsg::Transcript { utterance, .. } => Some(utterance.0),
            _ => None,
        })
        .collect();
    assert_eq!(spoken, [2, 2, 2], "one utterance, and not the typed one's number");
    assert_eq!(desktop.performed(), 2);

    assert!(engine.wants_tick(), "an open microphone is worth looking in on");
    assert_eq!(brief(&listen(&mut engine, false)), ["listening false"]);
    assert!(!engine.wants_tick());
}

#[test]
fn noise_is_forgotten_and_a_lost_microphone_is_reported() {
    let ears = ScriptedEars::default();
    let (engine, desktop, _) = engine(Mode::Drive, no_model());
    let mut engine = engine.with_ears(ears.clone());
    hello(&mut engine);

    ears.hear(7, "scroll", false);
    ears.heard
        .borrow_mut()
        .push_back(Speech::Nothing { utterance: 7 });
    ears.heard
        .borrow_mut()
        .push_back(Speech::Lost("the microphone was unplugged".into()));
    assert_eq!(
        brief(&listen(&mut engine, true)),
        [
            "listening true",
            "transcript scroll…",
            "phase Listening",
            "phase Idle",
            "listening false",
            "error the microphone was unplugged",
        ]
    );
    assert_eq!(desktop.performed(), 0);
}

#[test]
fn stop_is_obeyed_the_moment_it_is_heard() {
    let ears = ScriptedEars::default();
    let (engine, desktop, _) = engine(Mode::Drive, stuck());
    let mut engine = engine.with_ears(ears.clone());
    hello(&mut engine);
    listen(&mut engine, true);
    let mut out = engine.handle(ClientMsg::Text {
        text: "archive the first message".into(),
    });
    out.extend(engine.tick());
    assert!(engine.is_busy());

    // Still a draft: the pipeline has not decided the user finished speaking.
    ears.hear(1, "stop", false);
    let told = brief(&engine.tick());
    assert_eq!(told, ["finished false stopped", "phase Idle"]);
    assert!(!engine.is_busy());
    assert_eq!(desktop.performed(), 0);
}

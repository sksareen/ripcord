//! The instant path, run through the unchanged driver: text in, gated actions out.

use ripcord_core::*;
use std::cell::RefCell;
use std::rc::Rc;

fn el(id: u64, role: Role, label: &str, y: f64) -> Element {
    Element {
        id: ElementId(id),
        role,
        label: label.into(),
        value: None,
        bounds: Rect::new(0.0, y, 100.0, 24.0),
        enabled: true,
        focused: false,
        app: "com.example.mail".into(),
    }
}

fn screen() -> UiSnapshot {
    UiSnapshot {
        rev: 1,
        focused_app: Some("com.example.mail".into()),
        elements: vec![
            el(1, Role::Button, "Inbox", 0.0),
            el(2, Role::Button, "Send", 30.0),
            el(3, Role::Button, "Archive", 60.0),
            el(4, Role::TextField, "Subject", 90.0),
        ],
    }
}

struct FixedEyes(UiSnapshot);
impl Eyes for FixedEyes {
    fn snapshot(&mut self) -> UiSnapshot {
        self.0.clone()
    }
}

#[derive(Clone, Default)]
struct RecordingHands(Rc<RefCell<Vec<Action>>>);
impl Hands for RecordingHands {
    fn perform(&mut self, action: &PlannedAction, _mode: Mode) -> Outcome {
        self.0.borrow_mut().push(action.action.clone());
        Outcome::Ok
    }
}

struct Answer(bool);
impl Confirmer for Answer {
    fn ask(&mut self, _: &PlannedAction, _: RiskClass, _: bool, _: &str) -> bool {
        self.0
    }
}

struct Zero;
impl Clock for Zero {
    fn now_ms(&self) -> u64 {
        0
    }
}

type Rig = Driver<FixedEyes, RecordingHands, InstantPlanner, Answer, Zero>;

fn rig(mode: Mode, policy: Policy, ui: UiSnapshot, allow: bool) -> (Rig, Rc<RefCell<Vec<Action>>>) {
    let hands = RecordingHands::default();
    let done = hands.0.clone();
    let driver = Driver::new(
        Session::new(mode, policy),
        FixedEyes(ui),
        hands,
        InstantPlanner::new(Keymap::mac()),
        Answer(allow),
        Zero,
    );
    (driver, done)
}

fn say(d: &mut Rig, id: u64, text: &str, is_final: bool) {
    d.feed(instant::event_for(UtteranceId(id), text, is_final, Source::Voice));
}

fn finished(d: &Rig) -> Vec<(bool, String)> {
    d.effects()
        .filter_map(|e| match e {
            Effect::Finished { ok, summary, .. } => Some((*ok, summary.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn a_typed_command_runs_one_gated_action_and_finishes() {
    let (mut d, done) = rig(Mode::Drive, Policy::default(), screen(), false);
    say(&mut d, 1, "click archive", true);
    let ui = screen();
    assert_eq!(
        *done.borrow(),
        vec![Action::Click {
            target: Target::element(&ui, ElementId(3)).unwrap(),
            button: Button::Left,
            count: 1
        }]
    );
    assert_eq!(finished(&d), vec![(true, String::new())]);
    assert_eq!(d.session.phase(), Phase::Idle);
    let marks: Vec<Mark> = d
        .effects()
        .filter_map(|e| match e {
            Effect::Mark { mark, .. } => Some(*mark),
            _ => None,
        })
        .collect();
    assert_eq!(
        marks,
        vec![
            Mark::SpeechEnd,
            Mark::FirstActionIssued,
            Mark::FirstActionDone,
            Mark::Finished
        ]
    );
    assert!(
        replay(d.log()).is_ok(),
        "an instant session replays like any other"
    );
}

#[test]
fn a_request_outside_the_grammar_fails_without_acting() {
    let (mut d, done) = rig(Mode::Drive, Policy::default(), screen(), true);
    say(&mut d, 1, "archive everything from last week", true);
    assert!(done.borrow().is_empty());
    assert_eq!(finished(&d), vec![(false, "not an instant command".into())]);

    say(&mut d, 2, "click reply", true);
    assert!(done.borrow().is_empty(), "a missing label is never guessed");
    let last = finished(&d).pop().unwrap();
    assert!(
        !last.0 && last.1.starts_with("not an instant command:"),
        "{last:?}"
    );
}

#[test]
fn the_gate_still_decides() {
    // Send is confirmed even when asked for. Declined: nothing runs.
    let (mut d, done) = rig(Mode::Drive, Policy::default(), screen(), false);
    say(&mut d, 1, "click send", true);
    assert!(d.effects().any(|e| matches!(
        e,
        Effect::AskConfirm {
            class: RiskClass::Send,
            unrequested: false,
            ..
        }
    )));
    assert!(done.borrow().is_empty());

    // Approved: it runs.
    let (mut d, done) = rig(Mode::Drive, Policy::default(), screen(), true);
    say(&mut d, 1, "click send", true);
    assert_eq!(done.borrow().len(), 1);

    // Typing into a password field is refused.
    let mut ui = screen();
    ui.elements.push(Element {
        focused: true,
        ..el(9, Role::SecureTextField, "Password", 120.0)
    });
    let (mut d, done) = rig(Mode::Drive, Policy::default(), ui, true);
    say(&mut d, 1, "type hunter2", true);
    assert!(done.borrow().is_empty());
    assert!(d.effects().any(|e| matches!(e, Effect::Refused { .. })));

    // An excluded app in front refuses key chords.
    let mut policy = Policy::default();
    policy.excluded_apps.insert("com.example.mail".into());
    let (mut d, done) = rig(Mode::Drive, policy, screen(), true);
    say(&mut d, 1, "paste", true);
    assert!(done.borrow().is_empty());

    // Guide mode never acts.
    let (mut d, done) = rig(Mode::Guide, Policy::default(), screen(), true);
    say(&mut d, 1, "scroll down", true);
    assert!(done.borrow().is_empty());
}

#[test]
fn dry_run_simulates() {
    let (mut d, done) = rig(Mode::DryRun, Policy::default(), screen(), true);
    say(&mut d, 1, "scroll down", true);
    assert!(done.borrow().is_empty());
    assert!(d.log().iter().any(|l| matches!(
        l,
        LogEntry::Event {
            event: Event::Acted {
                outcome: Outcome::Simulated,
                ..
            },
            ..
        }
    )));
    assert_eq!(finished(&d), vec![(true, String::new())]);
}

#[test]
fn nothing_runs_until_the_words_are_final() {
    let (mut d, done) = rig(Mode::Drive, Policy::default(), screen(), true);
    say(&mut d, 1, "scroll", false);
    say(&mut d, 1, "scroll down", false);
    assert!(done.borrow().is_empty(), "partials never act on the instant path");
    say(&mut d, 1, "Scroll down.", true);
    assert_eq!(
        done.borrow().len(),
        1,
        "the unchanged final releases it exactly once"
    );
    assert_eq!(finished(&d), vec![(true, String::new())]);

    // A final that went somewhere else is judged on its own words.
    let (mut d, done) = rig(Mode::Drive, Policy::default(), screen(), true);
    say(&mut d, 1, "scroll down", false);
    say(&mut d, 1, "scroll down to the refund policy", true);
    assert!(done.borrow().is_empty());
    assert_eq!(finished(&d), vec![(false, "not an instant command".into())]);
}

#[test]
fn stop_and_resume_are_session_events() {
    let (mut d, done) = rig(Mode::Drive, Policy::default(), screen(), true);
    say(&mut d, 1, "click arch", false);
    assert_eq!(d.session.phase(), Phase::Listening);
    say(&mut d, 2, "stop", true);
    assert_eq!(d.session.phase(), Phase::Idle);
    assert!(done.borrow().is_empty());
    assert!(
        !d.effects().any(|e| matches!(e, Effect::Execute { .. })),
        "\"stop\" is never planned as an action"
    );

    // Frozen by physical input, lifted by saying "resume".
    let (mut d, done) = rig(Mode::Drive, Policy::default(), screen(), true);
    say(&mut d, 1, "click archive", false);
    d.feed(Event::PhysicalInput);
    assert!(d.session.is_frozen());
    say(&mut d, 1, "click archive", true);
    assert!(
        done.borrow().is_empty(),
        "frozen: the final transcript alone releases nothing"
    );
    say(&mut d, 2, "resume", true);
    assert!(!d.session.is_frozen());
    assert_eq!(done.borrow().len(), 1);
}

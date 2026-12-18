//! Session rules, exercised by feeding events directly.

use ripcord_core::*;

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

fn ui(rev: u64) -> UiSnapshot {
    UiSnapshot {
        rev,
        focused_app: Some("com.example.mail".into()),
        elements: vec![
            el(1, Role::Button, "Inbox", 0.0),
            el(2, Role::Button, "Send", 30.0),
            el(3, Role::Button, "Archive", 60.0),
        ],
    }
}

fn click(ui: &UiSnapshot, id: u64) -> Action {
    Action::Click {
        target: Target::element(ui, ElementId(id)).unwrap(),
        button: Button::Left,
        count: 1,
    }
}

const U: UtteranceId = UtteranceId(1);

fn heard(text: &str, is_final: bool) -> Event {
    Event::Heard {
        id: U,
        text: text.into(),
        is_final,
        source: Source::Voice,
    }
}

fn planned(ui: &UiSnapshot, id: u64) -> Event {
    Event::Planned {
        utterance: U,
        action: click(ui, id),
        seen_rev: ui.rev,
        why: None,
    }
}

fn executed(effects: &[Effect]) -> Vec<ActionId> {
    effects
        .iter()
        .filter_map(|e| {
            if let Effect::Execute { action, .. } = e {
                Some(action.id)
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn one_action_at_a_time_then_finish() {
    let ui = ui(1);
    let mut s = Session::new(Mode::Drive, Policy::default());
    let fx = s.handle(0, heard("open the inbox and archive", true), &ui);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::RequestPlan {
            speculative: false,
            ..
        }
    )));
    assert_eq!(s.phase(), Phase::Planning);

    assert_eq!(executed(&s.handle(10, planned(&ui, 1), &ui)), vec![ActionId(1)]);
    assert_eq!(s.phase(), Phase::Acting);
    assert!(
        executed(&s.handle(11, planned(&ui, 3), &ui)).is_empty(),
        "second action waits for the first"
    );
    assert_eq!(
        executed(&s.handle(
            20,
            Event::Acted {
                id: ActionId(1),
                outcome: Outcome::Ok
            },
            &ui
        )),
        vec![ActionId(2)]
    );
    s.handle(
        30,
        Event::Acted {
            id: ActionId(2),
            outcome: Outcome::Ok,
        },
        &ui,
    );
    let fx = s.handle(31, Event::PlanFinished { utterance: U }, &ui);
    assert!(fx.iter().any(|e| matches!(e, Effect::Finished { ok: true, .. })));
    assert_eq!(s.phase(), Phase::Idle);
}

#[test]
fn physical_input_freezes_until_resume() {
    let ui = ui(1);
    let mut s = Session::new(Mode::Drive, Policy::default());
    s.handle(0, heard("archive this", true), &ui);
    s.handle(1, planned(&ui, 1), &ui);
    s.handle(2, planned(&ui, 3), &ui);
    let fx = s.handle(3, Event::PhysicalInput, &ui);
    assert_eq!(fx, vec![Effect::Phase { phase: Phase::Frozen }]);
    let fx = s.handle(
        4,
        Event::Acted {
            id: ActionId(1),
            outcome: Outcome::Ok,
        },
        &ui,
    );
    assert!(executed(&fx).is_empty(), "nothing is released while frozen");
    assert!(!s.wants_step());
    assert_eq!(executed(&s.handle(5, Event::Resume, &ui)), vec![ActionId(2)]);
}

#[test]
fn unrequested_send_asks_and_decline_ends_the_task() {
    let ui = ui(1);
    let mut s = Session::new(Mode::Drive, Policy::default());
    s.handle(0, heard("open the inbox", true), &ui);
    let fx = s.handle(1, planned(&ui, 2), &ui);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::AskConfirm {
            class: RiskClass::Send,
            unrequested: true,
            ..
        }
    )));
    assert_eq!(s.phase(), Phase::AwaitingConfirm);
    let fx = s.handle(
        2,
        Event::Confirmed {
            id: ActionId(1),
            allow: false,
        },
        &ui,
    );
    assert!(executed(&fx).is_empty());
    assert!(fx.iter().any(|e| matches!(e, Effect::Finished { ok: false, .. })));
}

#[test]
fn approved_action_is_rechecked_for_staleness() {
    let before = ui(1);
    let mut s = Session::new(Mode::Drive, Policy::default());
    s.handle(0, heard("send it", true), &before);
    s.handle(1, planned(&before, 2), &before);
    // While the user was deciding, the Send button moved.
    let mut after = ui(2);
    after.elements[1].bounds.y = 300.0;
    let fx = s.handle(
        2,
        Event::Confirmed {
            id: ActionId(1),
            allow: true,
        },
        &after,
    );
    assert!(executed(&fx).is_empty());
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::RequestPlan {
            attempt: 1,
            note: Some(_),
            ..
        }
    )));
}

#[test]
fn replans_are_bounded() {
    let ui1 = ui(1);
    let mut gone = ui(2);
    gone.elements.clear();
    let mut s = Session::new(Mode::Drive, Policy::default());
    s.handle(0, heard("archive", true), &ui1);
    let mut finished = false;
    for i in 0..=session::MAX_REPLANS {
        let fx = s.handle(i as u64, planned(&ui1, 3), &gone);
        finished = fx.iter().any(|e| matches!(e, Effect::Finished { ok: false, .. }));
    }
    assert!(finished, "gives up instead of looping forever");
}

#[test]
fn speculation_runs_safe_steps_early_and_holds_risky_ones() {
    let ui = ui(1);
    let mut s = Session::new(Mode::Drive, Policy::default());
    let fx = s.handle(0, heard("open the inbox", false), &ui);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::RequestPlan {
            speculative: true,
            ..
        }
    )));
    // A safe click runs before the user has finished speaking.
    assert_eq!(executed(&s.handle(5, planned(&ui, 1), &ui)), vec![ActionId(1)]);
    s.handle(
        6,
        Event::Acted {
            id: ActionId(1),
            outcome: Outcome::Ok,
        },
        &ui,
    );
    // A send does not.
    let fx = s.handle(7, planned(&ui, 2), &ui);
    assert!(fx.is_empty(), "risky step waits for the final transcript: {fx:?}");
    assert_eq!(s.phase(), Phase::Listening);
    // Same words, now final: the plan is kept and the send goes to confirmation.
    let fx = s.handle(8, heard("Open the inbox.", true), &ui);
    assert!(!fx.iter().any(|e| matches!(e, Effect::RequestPlan { .. })));
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::AskConfirm {
            unrequested: true,
            ..
        }
    )));
}

#[test]
fn changed_final_transcript_discards_the_speculative_plan() {
    let ui = ui(1);
    let mut s = Session::new(Mode::Drive, Policy::default());
    s.handle(0, heard("open the inbox", false), &ui);
    s.handle(1, planned(&ui, 2), &ui);
    let fx = s.handle(2, heard("open the inbox and send the draft", true), &ui);
    assert!(fx.iter().any(|e| matches!(e, Effect::CancelPlan { .. })));
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::RequestPlan {
            speculative: false,
            ..
        }
    )));
    assert!(executed(&fx).is_empty());
}

#[test]
fn speaking_over_a_task_holds_fire_and_a_new_request_replaces_it() {
    let ui = ui(1);
    let mut s = Session::new(Mode::Drive, Policy::default());
    s.handle(0, heard("archive everything", true), &ui);
    s.handle(1, planned(&ui, 1), &ui);
    s.handle(2, planned(&ui, 3), &ui);
    let other = UtteranceId(2);
    s.handle(
        3,
        Event::Heard {
            id: other,
            text: "wait".into(),
            is_final: false,
            source: Source::Voice,
        },
        &ui,
    );
    assert_eq!(s.phase(), Phase::Listening);
    let fx = s.handle(
        4,
        Event::Acted {
            id: ActionId(1),
            outcome: Outcome::Ok,
        },
        &ui,
    );
    assert!(executed(&fx).is_empty());

    // Noise: carry on.
    let mut carry_on = s.clone();
    assert_eq!(
        executed(&carry_on.handle(5, Event::Unheard { id: other }, &ui)),
        vec![ActionId(2)]
    );

    // A real correction: the old task ends and the new one starts.
    let fx = s.handle(
        5,
        Event::Heard {
            id: other,
            text: "wait, open the inbox".into(),
            is_final: true,
            source: Source::Voice,
        },
        &ui,
    );
    assert!(fx
        .iter()
        .any(|e| matches!(e, Effect::Finished { utterance, ok: false, .. } if *utterance == U)));
    assert!(fx
        .iter()
        .any(|e| matches!(e, Effect::RequestPlan { utterance, .. } if *utterance == other)));
}

#[test]
fn guide_mode_skips_actions_but_keeps_annotations() {
    let ui = ui(1);
    let mut s = Session::new(Mode::Guide, Policy::default());
    s.handle(0, heard("how do I archive", true), &ui);
    let fx = s.handle(1, planned(&ui, 3), &ui);
    assert!(fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    assert!(s.active().is_some(), "the task continues");
    let note = Action::Annotate {
        target: Target::element(&ui, ElementId(3)),
        note: "Click Archive".into(),
    };
    let fx = s.handle(
        2,
        Event::Planned {
            utterance: U,
            action: note,
            seen_rev: 1,
            why: None,
        },
        &ui,
    );
    assert_eq!(executed(&fx).len(), 1);
}

#[test]
fn stop_clears_everything() {
    let ui = ui(1);
    let mut s = Session::new(Mode::Drive, Policy::default());
    s.handle(0, heard("archive", true), &ui);
    s.handle(1, planned(&ui, 1), &ui);
    let fx = s.handle(2, Event::Stop, &ui);
    assert!(fx.iter().any(|e| matches!(e, Effect::CancelPlan { .. })));
    assert_eq!(s.phase(), Phase::Idle);
    assert!(s
        .handle(
            3,
            Event::Acted {
                id: ActionId(1),
                outcome: Outcome::Ok
            },
            &ui
        )
        .is_empty());
}

#[test]
fn a_longer_final_replans_but_reports_what_already_ran() {
    let ui = ui(1);
    let mut s = Session::new(Mode::Drive, Policy::default());
    s.handle(0, heard("open the inbox", false), &ui);
    s.handle(1, planned(&ui, 1), &ui);
    s.handle(
        2,
        Event::Acted {
            id: ActionId(1),
            outcome: Outcome::Ok,
        },
        &ui,
    );
    let fx = s.handle(3, heard("open the inbox and archive it", true), &ui);
    let done = fx.iter().find_map(|e| match e {
        Effect::RequestPlan {
            speculative: false,
            done,
            ..
        } => Some(done.clone()),
        _ => None,
    });
    assert_eq!(
        done,
        Some(vec![click(&ui, 1)]),
        "the planner is told not to repeat the early click"
    );
}

#[test]
fn failed_actions_are_not_reported_as_done() {
    let ui = ui(1);
    let mut s = Session::new(Mode::Drive, Policy::default());
    s.handle(0, heard("archive", true), &ui);
    s.handle(1, planned(&ui, 3), &ui);
    let fx = s.handle(
        2,
        Event::Acted {
            id: ActionId(1),
            outcome: Outcome::Failed {
                reason: "missed".into(),
            },
        },
        &ui,
    );
    assert!(fx
        .iter()
        .any(|e| matches!(e, Effect::RequestPlan { attempt: 1, done, .. } if done.is_empty())));
}

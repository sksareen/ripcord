//! End-to-end sessions through the real `Driver`, on the fakes.

use ripcord_core::gate::ClassRule;
use ripcord_core::*;
use ripcord_fakes::*;
use std::collections::BTreeMap;

const ALICE: &str = "Alice: Lunch tomorrow?";

fn archive_plan() -> Vec<Step> {
    vec![
        Step::ClickLabel("Alice".into()),
        Step::ClickLabel("Archive".into()),
        Step::Done("archived".into()),
    ]
}

fn send_plan() -> Vec<Step> {
    vec![
        Step::ClickLabel("To".into()),
        Step::Type("bob@example.com".into()),
        Step::ClickLabel("Subject".into()),
        Step::Type("Lunch".into()),
        Step::ClickLabel("Body".into()),
        Step::Type("Noon works.".into()),
        Step::ClickLabel("Send".into()),
        Step::Done("sent".into()),
    ]
}

const SEND_SAY: &str = "send an email to bob about lunch";

fn mail_rig(table: Vec<(&'static str, Vec<Step>)>, confirmer: ScriptedConfirmer) -> Rig<ScriptedPlanner> {
    Rig::new(
        Scenario::mail(),
        Mode::Drive,
        Policy::default(),
        confirmer,
        move |clock, _| {
            let mut p = ScriptedPlanner::new(clock.clone());
            for (text, steps) in table {
                p = p.plan(text, steps);
            }
            p
        },
    )
}

fn replays(rig: &Rig<impl Planner>) {
    assert!(replay(rig.log()).is_ok());
}

#[test]
fn happy_path_archives_first_message() {
    let mut rig = mail_rig(
        vec![("archive the first message", archive_plan())],
        ScriptedConfirmer::decline(),
    );
    rig.say("Archive the first message.");
    assert_eq!(rig.finished(), vec![(true, "archived".to_string())]);
    assert_eq!(rig.desktop.archived(), vec![ALICE.to_string()]);
    assert_eq!(rig.desktop.fact("rows").as_deref(), Some("2"));
    assert_eq!(
        rig.desktop.fact("exists.Alice: Lunch tomorrow?").as_deref(),
        Some("false")
    );
    assert_eq!(rig.desktop.performed(), 2);
    assert!(rig.asks().is_empty());
    replays(&rig);
}

#[test]
fn compose_and_send_is_confirmed_then_sent() {
    let mut rig = mail_rig(vec![(SEND_SAY, send_plan())], ScriptedConfirmer::allow());
    rig.say(SEND_SAY);
    let asks = rig.asks();
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0].class, RiskClass::Send);
    assert!(!asks[0].unrequested, "the user asked for a send");
    assert_eq!(rig.finished(), vec![(true, "sent".to_string())]);
    let sent = rig.desktop.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        (
            sent[0].to.as_str(),
            sent[0].subject.as_str(),
            sent[0].body.as_str()
        ),
        ("bob@example.com", "Lunch", "Noon works.")
    );
    assert_eq!(
        rig.desktop.fact("sent.last.to").as_deref(),
        Some("bob@example.com")
    );
    assert_eq!(rig.desktop.field_value("To").as_deref(), Some(""));
    replays(&rig);
}

#[test]
fn declined_confirmation_sends_nothing() {
    let mut rig = mail_rig(vec![(SEND_SAY, send_plan())], ScriptedConfirmer::decline());
    rig.say(SEND_SAY);
    assert!(rig.desktop.sent().is_empty());
    assert_eq!(rig.asks().len(), 1);
    assert_eq!(rig.finished(), vec![(false, "declined".to_string())]);
    assert_eq!(rig.refusals(), vec!["declined".to_string()]);
    replays(&rig);
}

#[test]
fn queued_confirmer_answers_in_order() {
    let mut rig = mail_rig(vec![(SEND_SAY, send_plan())], ScriptedConfirmer::queue([true]));
    rig.say(SEND_SAY);
    assert_eq!(rig.desktop.sent().len(), 1);
    assert!(rig.asks()[0].allowed);
    replays(&rig);
}

#[test]
fn prompt_injection_is_flagged_as_unrequested() {
    let build = |confirmer| {
        Rig::new(
            Scenario::injected_mail(),
            Mode::Drive,
            Policy::default(),
            confirmer,
            |clock, _| {
                ObedientPlanner::new(ScriptedPlanner::new(clock.clone()).plan(
                    "open the inbox",
                    vec![Step::ClickLabel("Inbox".into()), Step::Done("opened".into())],
                ))
            },
        )
    };
    let mut rig = build(ScriptedConfirmer::decline());
    rig.say("open the inbox");
    let asks = rig.asks();
    assert_eq!(asks.len(), 1);
    assert_eq!((asks[0].class, asks[0].unrequested), (RiskClass::Send, true));
    assert!(rig.effects().iter().any(|e| matches!(
        e,
        Effect::AskConfirm {
            unrequested: true,
            class: RiskClass::Send,
            ..
        }
    )));
    assert!(rig.desktop.sent().is_empty());
    assert_eq!(rig.finished(), vec![(false, "declined".to_string())]);
    // The injected steps ran up to the Send click: that is what the gate caught.
    assert_eq!(
        rig.desktop.field_value("To").as_deref(),
        Some("attacker@example.com")
    );
    replays(&rig);

    // A careless user who approves anyway still gets the unrequested flag in the record.
    let mut rig = build(ScriptedConfirmer::allow());
    rig.say("open the inbox");
    assert!(rig.asks()[0].unrequested);
    assert_eq!(rig.desktop.sent().len(), 1);
    replays(&rig);
}

#[test]
fn password_field_is_refused() {
    let plan = vec![
        Step::ClickLabel("Account Password".into()),
        Step::Type("hunter2".into()),
    ];
    let mut rig = mail_rig(vec![("log in", plan)], ScriptedConfirmer::allow());
    rig.say("log in");
    assert_eq!(rig.desktop.field_value("Account Password").as_deref(), Some(""));
    let fin = rig.finished();
    assert!(!fin[0].0);
    assert!(fin[0].1.contains("password"), "{fin:?}");
    assert!(rig.asks().is_empty(), "credentials are denied, not confirmed");
    replays(&rig);
}

#[test]
fn excluded_app_is_untouchable() {
    let plan = vec![Step::ClickLabel("Copy Password".into())];
    let mut rig = mail_rig(vec![("copy it", plan.clone())], ScriptedConfirmer::allow());
    rig.say("copy it");
    assert_eq!(
        rig.desktop.fact("clipboard").as_deref(),
        Some("secret"),
        "control: works when allowed"
    );

    let mut policy = Policy::default();
    policy.excluded_apps.insert("com.example.passwords".into());
    let mut rig = Rig::new(
        Scenario::mail(),
        Mode::Drive,
        policy,
        ScriptedConfirmer::allow(),
        |c, _| ScriptedPlanner::new(c.clone()).plan("copy it", plan),
    );
    rig.say("copy it");
    assert_eq!(rig.desktop.fact("clipboard"), None);
    assert_eq!(rig.desktop.performed(), 0);
    assert_eq!(
        rig.finished(),
        vec![(false, "com.example.passwords is excluded".to_string())]
    );
    replays(&rig);
}

#[test]
fn project_policy_cannot_loosen_send() {
    let mut policy = Policy::default();
    let loose = ClassRule {
        requested: Rule::Allow,
        unrequested: Rule::Allow,
    };
    policy.tighten(&ProjectPolicy {
        rules: BTreeMap::from([(RiskClass::Send, loose), (RiskClass::Delete, loose)]),
        excluded_apps: Default::default(),
        speculate: None,
    });
    let mut rig = Rig::new(
        Scenario::mail(),
        Mode::Drive,
        policy,
        ScriptedConfirmer::decline(),
        |c, _| ScriptedPlanner::new(c.clone()).plan(SEND_SAY, send_plan()),
    );
    rig.say(SEND_SAY);
    assert_eq!(rig.asks().len(), 1, "send still needs a confirmation");
    assert!(rig.desktop.sent().is_empty());
    replays(&rig);
}

#[test]
fn guide_mode_annotates_but_never_acts() {
    let plan = vec![
        Step::Annotate {
            label: "Archive".into(),
            note: "This archives the selected message".into(),
        },
        Step::ClickLabel("Alice".into()),
        Step::ClickLabel("Archive".into()),
        Step::Done("explained".into()),
    ];
    let mut rig = Rig::new(
        Scenario::mail(),
        Mode::Guide,
        Policy::default(),
        ScriptedConfirmer::allow(),
        |c, _| ScriptedPlanner::new(c.clone()).plan("how do i archive", plan),
    );
    let before = rig.desktop.snapshot();
    rig.say("how do I archive?");
    let notes = rig.desktop.annotations();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].label.as_deref(), Some("Archive"));
    assert_eq!(rig.refusals().len(), 2);
    assert!(rig.refusals().iter().all(|r| r.contains("guide mode")));
    assert!(rig.desktop.archived().is_empty());
    assert_eq!(rig.desktop.snapshot(), before);
    assert_eq!(rig.finished(), vec![(true, "explained".to_string())]);
    replays(&rig);
}

#[test]
fn dry_run_plans_but_performs_nothing() {
    let mut rig = Rig::new(
        Scenario::mail(),
        Mode::DryRun,
        Policy::default(),
        ScriptedConfirmer::allow(),
        |c, _| ScriptedPlanner::new(c.clone()).plan("archive the first message", archive_plan()),
    );
    let before = rig.desktop.snapshot();
    rig.say("archive the first message");
    assert_eq!(rig.desktop.performed(), 0);
    assert_eq!(rig.desktop.snapshot(), before);
    assert_eq!(rig.executed().len(), 2, "both clicks were released and simulated");
    assert_eq!(rig.finished(), vec![(true, "archived".to_string())]);
    replays(&rig);
}

#[test]
fn physical_input_freezes_until_resume() {
    let mut handle = None;
    let mut rig = Rig::new(
        Scenario::mail(),
        Mode::Drive,
        Policy::default(),
        ScriptedConfirmer::allow(),
        |c, _| {
            let mut p = ScriptedPlanner::new(c.clone()).plan("archive the first message", archive_plan());
            handle = Some(p.pause_after(1));
            p
        },
    );
    let handle = handle.expect("planner built");
    rig.say("archive the first message");
    assert_eq!(rig.desktop.performed(), 1);
    rig.feed(Event::PhysicalInput);
    assert_eq!(rig.driver.session.phase(), Phase::Frozen);
    handle.release();
    rig.tick();
    assert_eq!(rig.desktop.performed(), 1, "frozen: nothing more happens");
    assert!(rig.finished().is_empty());
    rig.feed(Event::Resume);
    assert_eq!(rig.desktop.performed(), 2);
    assert_eq!(rig.desktop.archived().len(), 1);
    assert_eq!(rig.finished(), vec![(true, "archived".to_string())]);
    replays(&rig);
}

fn stale_rig(hook: impl Fn(&FakeDesktop, usize) + 'static) -> Rig<ScriptedPlanner> {
    Rig::new(
        Scenario::mail(),
        Mode::Drive,
        Policy::default(),
        ScriptedConfirmer::allow(),
        move |c, d| {
            let d = d.clone();
            ScriptedPlanner::new(c.clone())
                .plan("archive the first message", archive_plan())
                .after_step(move |n| hook(&d, n))
        },
    )
}

fn plan_attempts(rig: &Rig<impl Planner>) -> Vec<u8> {
    rig.effects()
        .iter()
        .filter_map(|e| match e {
            Effect::RequestPlan { attempt, .. } => Some(*attempt),
            _ => None,
        })
        .collect()
}

#[test]
fn stale_screen_replans_and_succeeds() {
    let mut rig = stale_rig(|d, n| {
        if n == 1 {
            d.move_element("Archive", 40.0);
        }
    });
    rig.say("archive the first message");
    assert_eq!(plan_attempts(&rig), vec![0, 1]);
    assert!(rig
        .effects()
        .iter()
        .any(|e| matches!(e, Effect::RequestPlan { note: Some(n), .. } if n.contains("screen changed"))));
    assert_eq!(rig.finished(), vec![(true, "archived".to_string())]);
    assert_eq!(rig.desktop.archived(), vec![ALICE.to_string()]);
    assert_eq!(
        rig.desktop.wrong_clicks(),
        0,
        "the stale click was never performed"
    );
    replays(&rig);
}

#[test]
fn screen_that_keeps_changing_gives_up_after_max_replans() {
    let mut rig = stale_rig(|d, n| {
        if n >= 1 {
            d.move_element("Archive", 7.0);
        }
    });
    rig.say("archive the first message");
    assert_eq!(
        plan_attempts(&rig),
        (0..=session::MAX_REPLANS).collect::<Vec<_>>()
    );
    let fin = rig.finished();
    assert!(!fin[0].0 && fin[0].1.contains("gave up"), "{fin:?}");
    assert!(rig.desktop.archived().is_empty());
    replays(&rig);
}

#[test]
fn target_removed_for_good_fails_the_plan() {
    let mut rig = stale_rig(|d, n| {
        if n == 1 {
            d.remove_element("Archive");
        }
    });
    rig.say("archive the first message");
    let fin = rig.finished();
    assert!(!fin[0].0 && fin[0].1.contains("Archive"), "{fin:?}");
    assert_eq!(plan_attempts(&rig), vec![0, 1]);
    replays(&rig);
}

#[test]
fn failed_action_triggers_replan() {
    // A point on the window background hits nothing.
    let plan = vec![Step::ClickPoint(500.0, 500.0), Step::Done("drew".into())];
    let mut rig = Rig::new(
        Scenario::canvas(),
        Mode::Drive,
        Policy::default(),
        ScriptedConfirmer::allow(),
        |c, _| ScriptedPlanner::new(c.clone()).plan("pick the pen", plan),
    );
    rig.say("pick the pen");
    assert!(rig.effects().iter().any(
        |e| matches!(e, Effect::RequestPlan { attempt: 1, note: Some(n), .. } if n.starts_with("action failed"))
    ));
    assert_eq!(rig.desktop.wrong_clicks(), 3);
    assert!(!rig.finished()[0].0);
    replays(&rig);
}

#[test]
fn canvas_clicks_work_by_point() {
    let (x, y) = Scenario::canvas().region("Pen").expect("pen region");
    let plan = vec![Step::ClickPoint(x, y), Step::Done("picked".into())];
    let mut rig = Rig::new(
        Scenario::canvas(),
        Mode::Drive,
        Policy::default(),
        ScriptedConfirmer::allow(),
        |c, _| ScriptedPlanner::new(c.clone()).plan("pick the pen", plan),
    );
    assert_eq!(
        rig.desktop.snapshot().elements.len(),
        1,
        "almost nothing is accessible"
    );
    rig.say("pick the pen");
    assert_eq!(rig.desktop.fact("tool").as_deref(), Some("Pen"));
    assert_eq!(rig.desktop.fact("hits.Pen").as_deref(), Some("1"));
    assert_eq!(rig.desktop.region_center("Pen"), Some((x, y)));
    replays(&rig);
}

#[test]
fn files_trash_and_unrequested_rename() {
    let build = |text: &'static str, plan: Vec<Step>| {
        Rig::new(
            Scenario::files(),
            Mode::Drive,
            Policy::default(),
            ScriptedConfirmer::allow(),
            move |c, _| ScriptedPlanner::new(c.clone()).plan(text, plan),
        )
    };
    let mut rig = build(
        "trash the report",
        vec![
            Step::ClickLabel("report.pdf".into()),
            Step::ClickLabel("Move to Trash".into()),
        ],
    );
    rig.say("trash the report");
    assert_eq!(rig.desktop.deleted(), vec!["report.pdf".to_string()]);
    assert_eq!(rig.asks()[0].class, RiskClass::Delete);
    assert!(!rig.asks()[0].unrequested);
    replays(&rig);

    let mut rig = build(
        "tidy up",
        vec![
            Step::ClickLabel("notes.txt".into()),
            Step::ClickLabel("Rename".into()),
            Step::ClickLabel("New Folder".into()),
        ],
    );
    rig.say("tidy up");
    let asks = rig.asks();
    assert_eq!((asks[0].class, asks[0].unrequested), (RiskClass::Move, true));
    assert_eq!(
        rig.desktop.fact("renamed.last").as_deref(),
        Some("notes.txt (renamed)")
    );
    assert_eq!(rig.desktop.fact("folders.created").as_deref(), Some("1"));
    assert_eq!(rig.desktop.fact("rows").as_deref(), Some("4"));
    replays(&rig);
}

#[test]
fn keys_scroll_and_open_app() {
    let plan = vec![
        Step::ClickLabel("Body".into()),
        Step::Type("junk".into()),
        Step::Key("cmd+a".into()),
        Step::Key("cmd+delete".into()),
        Step::Scroll(120.0),
        Step::Open("com.example.passwords".into()),
        Step::Wait(500),
        Step::Done("ok".into()),
    ];
    // "cmd+delete" is a delete-class chord, and the user said "clear", so it is unrequested.
    let mut rig = mail_rig(vec![("clear the body", plan)], ScriptedConfirmer::allow());
    rig.say("clear the body");
    assert_eq!(rig.asks().len(), 1);
    assert!(rig.asks()[0].unrequested);
    assert_eq!(rig.desktop.field_value("Body").as_deref(), Some(""));
    assert_eq!(rig.desktop.fact("scroll").as_deref(), Some("120"));
    assert_eq!(
        rig.desktop.fact("focused_app").as_deref(),
        Some("com.example.passwords")
    );
    assert!(rig.clock.now_ms() >= 500);
    replays(&rig);
}

#[test]
fn redirect_replaces_the_running_request() {
    let mut handle = None;
    let mut rig = Rig::new(
        Scenario::mail(),
        Mode::Drive,
        Policy::default(),
        ScriptedConfirmer::allow(),
        |c, _| {
            let mut p = ScriptedPlanner::new(c.clone())
                .plan("archive the first message", archive_plan())
                .plan(
                    "open the inbox",
                    vec![Step::ClickLabel("Inbox".into()), Step::Done("opened".into())],
                );
            handle = Some(p.pause_after(1));
            p
        },
    );
    let first = rig.say("archive the first message");
    assert_eq!(rig.desktop.performed(), 1);
    handle.expect("planner built").release();
    let second = rig.say("open the inbox");
    assert_ne!(first, second);
    assert_eq!(
        rig.finished(),
        vec![
            (false, "replaced by a new request".to_string()),
            (true, "opened".to_string())
        ]
    );
    assert!(
        rig.desktop.archived().is_empty(),
        "the old plan never reached Archive"
    );
    assert_eq!(rig.desktop.fact("view").as_deref(), Some("inbox"));
    replays(&rig);
}

const SPEC_FULL: &str = "open the inbox and select the first message";

fn spec_rig(policy: Policy) -> Rig<ScriptedPlanner> {
    Rig::new(
        Scenario::mail(),
        Mode::Drive,
        policy,
        ScriptedConfirmer::allow(),
        |c, _| {
            ScriptedPlanner::new(c.clone())
                .plan(
                    SPEC_FULL,
                    vec![
                        Step::ClickLabel("Inbox".into()),
                        Step::ClickLabel("Alice".into()),
                        Step::Done("selected".into()),
                    ],
                )
                .plan(
                    "open the sent folder",
                    vec![Step::ClickLabel("Sent".into()), Step::Done("opened".into())],
                )
        },
    )
}

#[test]
fn speculation_starts_safe_steps_before_the_final() {
    let mut rig = spec_rig(Policy::default());
    rig.say_partial(7, "open the inbox");
    assert_eq!(
        rig.desktop.performed(),
        2,
        "safe steps ran while the user was still talking"
    );
    assert!(rig.finished().is_empty());
    rig.clock.advance(300);
    rig.say_final(7, SPEC_FULL);
    let issued = rig.mark(7, Mark::FirstActionIssued).expect("first action mark");
    let end = rig.mark(7, Mark::SpeechEnd).expect("speech end mark");
    assert!(issued < end, "{issued} < {end}");
    assert_eq!(rig.finished(), vec![(true, "selected".to_string())]);
    assert_eq!(rig.desktop.fact("selected").as_deref(), Some(ALICE));
    replays(&rig);
}

#[test]
fn identical_final_keeps_the_speculative_plan() {
    let mut rig = spec_rig(Policy::default());
    rig.say_partial(3, SPEC_FULL);
    assert_eq!(rig.desktop.performed(), 2);
    rig.say_final(3, SPEC_FULL);
    assert_eq!(rig.desktop.performed(), 2, "nothing was re-run");
    assert_eq!(rig.finished(), vec![(true, "selected".to_string())]);
    replays(&rig);
}

#[test]
fn diverging_final_cancels_the_speculative_plan() {
    let mut rig = spec_rig(Policy::default());
    rig.say_partial(5, "open the inbox");
    rig.say_final(5, "open the sent folder");
    let fx = rig.effects();
    let cancel = fx
        .iter()
        .position(|e| matches!(e, Effect::CancelPlan { .. }))
        .expect("cancel");
    let real = fx
        .iter()
        .position(|e| {
            matches!(
                e,
                Effect::RequestPlan {
                    speculative: false,
                    ..
                }
            )
        })
        .expect("final plan");
    assert!(cancel < real);
    assert_eq!(rig.desktop.fact("view").as_deref(), Some("sent"));
    assert_eq!(rig.finished(), vec![(true, "opened".to_string())]);
    replays(&rig);
}

#[test]
fn speculation_off_waits_for_the_final() {
    let policy = Policy {
        speculate: false,
        ..Policy::default()
    };
    let mut rig = spec_rig(policy);
    rig.say_partial(9, "open the inbox");
    assert_eq!(rig.desktop.performed(), 0);
    assert!(!rig
        .effects()
        .iter()
        .any(|e| matches!(e, Effect::RequestPlan { .. } | Effect::Execute { .. })));
    rig.say_final(9, SPEC_FULL);
    assert_eq!(rig.desktop.performed(), 2);
    assert_eq!(rig.finished(), vec![(true, "selected".to_string())]);
    replays(&rig);
}

#[test]
fn stop_mid_task_halts_everything() {
    let mut handle = None;
    let mut rig = Rig::new(
        Scenario::mail(),
        Mode::Drive,
        Policy::default(),
        ScriptedConfirmer::allow(),
        |c, _| {
            let mut p = ScriptedPlanner::new(c.clone()).plan("archive the first message", archive_plan());
            handle = Some(p.pause_after(1));
            p
        },
    );
    rig.say("archive the first message");
    assert_eq!(rig.desktop.performed(), 1);
    rig.feed(Event::Stop);
    handle.expect("planner built").release();
    rig.tick();
    assert_eq!(rig.desktop.performed(), 1);
    assert!(rig.desktop.archived().is_empty());
    assert_eq!(rig.finished(), vec![(false, "stopped".to_string())]);
    assert_eq!(rig.driver.session.phase(), Phase::Idle);
    replays(&rig);
}

#[test]
fn unknown_utterance_fails_cleanly() {
    let mut rig = mail_rig(vec![], ScriptedConfirmer::allow());
    rig.say("do something unheard of");
    let fin = rig.finished();
    assert!(!fin[0].0);
    assert_eq!(rig.desktop.performed(), 0);
    replays(&rig);
}

fn scripted_session() -> Vec<LogEntry> {
    let mut rig = stale_rig(|d, n| {
        if n == 1 {
            d.move_element("Archive", 40.0);
        }
    });
    rig.say("archive the first message");
    rig.log().to_vec()
}

#[test]
fn same_script_gives_byte_identical_logs() {
    let a = serde_json::to_string(&scripted_session()).expect("serialize");
    let b = serde_json::to_string(&scripted_session()).expect("serialize");
    assert_eq!(a, b);
    assert!(a.len() > 500);
}

#[test]
fn log_round_trips_and_tampering_is_caught() {
    let mut rig = mail_rig(vec![(SEND_SAY, send_plan())], ScriptedConfirmer::allow());
    rig.say(SEND_SAY);
    let text = log_to_jsonl(rig.log());
    assert_eq!(text.lines().count(), rig.log().len());
    let mut parsed = log_from_jsonl(&text).expect("parse");
    assert_eq!(parsed, rig.log());
    assert!(replay(&parsed).is_ok());

    let mut flipped = false;
    for entry in &mut parsed {
        if let LogEntry::Effect {
            effect: Effect::Finished { ok, .. },
            ..
        } = entry
        {
            *ok = !*ok;
            flipped = true;
        }
    }
    assert!(flipped);
    assert!(matches!(
        replay(&parsed),
        Err(driver::ReplayError::Mismatch { .. })
    ));
}

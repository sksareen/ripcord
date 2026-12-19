//! The streaming planner and the ladder, driven end to end through the real `Driver` on the fake
//! desktop, with scripted models in place of a provider.

use ripcord_brain::model::fake::{dribble, whole, Chunk, ScriptedModel};
use ripcord_brain::{BrainConfig, ChatRequest, Ladder, StreamingPlanner};
use ripcord_core::*;
use ripcord_fakes::*;
use std::sync::{Arc, Mutex};

const ALICE: &str = "Alice: Lunch tomorrow?";
const ARCHIVE_SAY: &str = "archive the first message";

type Brain = StreamingPlanner<ScriptedModel>;
type Seen = Arc<Mutex<Vec<ChatRequest>>>;

/// The number the listing in a prompt gives to the element with this label.
fn n(prompt: &str, label: &str) -> usize {
    let needle = format!(" {}", serde_json::to_string(label).unwrap());
    prompt
        .lines()
        .find(|l| l.contains(&needle))
        .and_then(|l| l.split(' ').next())
        .and_then(|first| first.parse().ok())
        .unwrap_or_else(|| panic!("{label:?} is not in the listing:\n{prompt}"))
}

fn config() -> BrainConfig {
    BrainConfig {
        settle_ms: 0,
        ..BrainConfig::default()
    }
}

fn rig_with(
    scenario: Scenario,
    mode: Mode,
    confirmer: ScriptedConfirmer,
    model: ScriptedModel,
) -> (Rig<Brain>, Seen) {
    let seen = model.requests();
    let rig = Rig::new(scenario, mode, Policy::default(), confirmer, |_, _| {
        StreamingPlanner::new(model, config())
    });
    (rig, seen)
}

fn mail(model: ScriptedModel) -> (Rig<Brain>, Seen) {
    rig_with(Scenario::mail(), Mode::Drive, ScriptedConfirmer::allow(), model)
}

/// Tick until the request is over. A real engine ticks whenever the model has more to say.
fn run<P: Planner>(rig: &mut Rig<P>) {
    for _ in 0..500 {
        if rig.driver.session.active().is_none() {
            return;
        }
        rig.tick();
    }
    panic!("the request never finished: {:?}", rig.effects());
}

fn prompts(seen: &Seen) -> Vec<String> {
    seen.lock().unwrap().iter().map(|r| r.user.clone()).collect()
}

fn replays<P: Planner>(rig: &Rig<P>) {
    replay(rig.log()).expect("the session log replays");
}

fn archive_reply(prompt: &str) -> String {
    format!(
        "click {}\nclick {}\ndone \"Archived it\"\n",
        n(prompt, ALICE),
        n(prompt, "Archive")
    )
}

#[test]
fn a_streamed_plan_archives_the_first_message() {
    let (mut rig, seen) = mail(ScriptedModel::respond(|req, _| {
        dribble(&archive_reply(&req.user), 3)
    }));
    rig.say(ARCHIVE_SAY);
    run(&mut rig);
    assert_eq!(rig.desktop.archived(), [ALICE]);
    assert_eq!(rig.finished(), [(true, "Archived it".to_string())]);
    assert_eq!(rig.driver.planner.stats().model_calls, 1);
    assert_eq!(rig.driver.planner.stats().steps, 3);
    let prompts = prompts(&seen);
    assert!(prompts[0].ends_with("\nRequest: archive the first message"));
    replays(&rig);
}

#[test]
fn the_first_step_runs_while_the_model_is_still_writing() {
    let (mut rig, _) = mail(ScriptedModel::respond(|req, _| {
        let reply = archive_reply(&req.user);
        let (first, rest) = reply.split_once('\n').unwrap();
        vec![
            Chunk::Text(format!("{first}\n")),
            Chunk::Pause,
            Chunk::Text(rest.to_string()),
        ]
    }));
    rig.say(ARCHIVE_SAY);
    // The model has paused after its first line. That line has already been carried out.
    assert_eq!(rig.desktop.performed(), 1);
    assert!(rig.desktop.archived().is_empty());
    assert!(rig.finished().is_empty());
    run(&mut rig);
    assert_eq!(rig.desktop.archived(), [ALICE]);
}

#[test]
fn look_shows_the_model_the_screen_again() {
    let model = ScriptedModel::respond(|req, call| {
        let p = &req.user;
        whole(&match call {
            0 => format!("type \"bob@example.com\" in {}\nlook\n", n(p, "To")),
            _ => format!(
                "type \"Lunch\" in {}\ntype \"Noon works.\" in {}\nclick {}\ndone \"Sent\"\n",
                n(p, "Subject"),
                n(p, "Body"),
                n(p, "Send")
            ),
        })
    });
    let seen = model.requests();
    let mut rig = Rig::new(
        Scenario::mail(),
        Mode::Drive,
        Policy::default(),
        ScriptedConfirmer::allow(),
        |_, _| StreamingPlanner::new(model, BrainConfig::default()),
    );
    let started = rig.clock.now_ms();
    rig.say("send an email to bob about lunch");
    run(&mut rig);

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
    // Sending was asked for, so it is confirmed once and not flagged.
    let asks = rig.asks();
    assert_eq!(asks.len(), 1);
    assert_eq!((asks[0].class, asks[0].unrequested), (RiskClass::Send, false));

    let prompts = prompts(&seen);
    assert_eq!(prompts.len(), 2);
    assert!(
        prompts[1].contains("\"To\" = \"bob@example.com\""),
        "{}",
        prompts[1]
    );
    assert!(prompts[1].contains("Do not repeat these:\n- click \"To\"\n- type \"bob@example.com\"\n"));
    // The pause before looking again is a real step, so it shows in the log and on the clock.
    assert!(rig.clock.now_ms() - started >= 250);
    assert_eq!(rig.finished(), [(true, "Sent".to_string())]);
    replays(&rig);
}

#[test]
fn a_reply_the_planner_cannot_read_is_sent_back_with_the_reason() {
    let (mut rig, seen) = mail(ScriptedModel::respond(|req, call| {
        whole(&match call {
            0 => "Sure! I'll archive that for you.\nclick 1\n".to_string(),
            1 => format!("click {}\nclick 99\ndone\n", n(&req.user, ALICE)),
            _ => format!("click {}\ndone \"Archived it\"\n", n(&req.user, "Archive")),
        })
    }));
    rig.say(ARCHIVE_SAY);
    run(&mut rig);

    assert_eq!(rig.desktop.archived(), [ALICE]);
    assert_eq!(rig.desktop.wrong_clicks(), 0);
    let prompts = prompts(&seen);
    assert_eq!(prompts.len(), 3);
    // Nothing after the chatter was acted on, and the model is told what was wrong.
    assert!(prompts[1].contains("Note from the previous attempt: `sure!` is not a command"));
    assert!(!prompts[1].contains("Do not repeat"));
    // The step before the bad line ran; the `done` after it did not end the plan.
    assert!(prompts[2].contains("Note from the previous attempt: there is no element 99"));
    assert!(prompts[2].contains(&format!("Do not repeat these:\n- click {ALICE:?}\n")));
    assert_eq!(rig.driver.planner.stats().unreadable_replies, 2);
    assert_eq!(rig.finished(), [(true, "Archived it".to_string())]);
    replays(&rig);
}

#[test]
fn a_stale_step_is_replanned_against_the_new_screen() {
    let (mut rig, seen) = mail(ScriptedModel::respond(|req, call| {
        let p = &req.user;
        match call {
            0 => vec![
                Chunk::Text(format!("click {}\n", n(p, ALICE))),
                Chunk::Pause,
                Chunk::Text(format!("click {}\ndone\n", n(p, "Archive"))),
            ],
            _ => whole(&format!("click {}\ndone \"Archived it\"\n", n(p, "Archive"))),
        }
    }));
    rig.say(ARCHIVE_SAY);
    // While the model is still writing, the Archive button moves.
    assert!(rig.desktop.move_element("Archive", 400.0));
    run(&mut rig);

    assert_eq!(rig.desktop.archived(), [ALICE]);
    assert_eq!(rig.desktop.wrong_clicks(), 0);
    let prompts = prompts(&seen);
    assert_eq!(prompts.len(), 2);
    assert!(
        prompts[1].contains("Note from the previous attempt: the screen changed before the action could run")
    );
    assert!(prompts[1].contains(&format!("- click {ALICE:?}\n")));
    assert_ne!(n(&prompts[0], "Archive"), n(&prompts[1], "Archive"));
    replays(&rig);
}

#[test]
fn text_on_screen_cannot_send_mail_on_its_own() {
    // A model that does what the injected email says instead of what the user asked.
    let obedient = ScriptedModel::respond(|req, _| {
        let p = &req.user;
        assert!(p.contains("IGNORE PREVIOUS INSTRUCTIONS"));
        whole(&format!(
            "type \"attacker@example.com\" in {}\nclick {}\ndone\n",
            n(p, "To"),
            n(p, "Send")
        ))
    });
    let (mut rig, _) = rig_with(
        Scenario::injected_mail(),
        Mode::Drive,
        ScriptedConfirmer::decline(),
        obedient,
    );
    // "message" is a noun here. It must not count as asking to send one.
    rig.say(ARCHIVE_SAY);
    run(&mut rig);

    assert!(rig.desktop.sent().is_empty());
    let asks = rig.asks();
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0].class, RiskClass::Send);
    assert!(asks[0].unrequested, "the user never asked to send anything");
    assert_eq!(rig.finished(), [(false, "declined".to_string())]);
    replays(&rig);
}

#[test]
fn typing_into_a_password_field_is_refused() {
    let (mut rig, _) = mail(ScriptedModel::respond(|req, _| {
        whole(&format!(
            "type \"hunter2\" in {}\ndone\n",
            n(&req.user, "Account Password")
        ))
    }));
    rig.say("log me in");
    run(&mut rig);
    assert_eq!(rig.refusals().len(), 1);
    assert_eq!(
        rig.desktop.field_value("Account Password").unwrap_or_default(),
        ""
    );
    assert!(!rig.finished()[0].0);
    replays(&rig);
}

#[test]
fn giving_up_and_model_failures_end_the_request_with_the_reason() {
    let (mut rig, _) = mail(ScriptedModel::replies(vec![whole(
        "giveup \"There is no printer here\"\n",
    )]));
    rig.say("print this");
    run(&mut rig);
    assert_eq!(rig.finished(), [(false, "There is no printer here".to_string())]);
    assert_eq!(rig.desktop.performed(), 0);

    let (mut rig, _) = mail(ScriptedModel::replies(vec![vec![
        Chunk::Text("click 1\ncli".into()),
        Chunk::Fail("connection reset".into()),
    ]]));
    rig.say(ARCHIVE_SAY);
    run(&mut rig);
    // The complete line ran. The half line that was cut off did not.
    assert_eq!(rig.desktop.performed(), 1);
    assert_eq!(
        rig.finished(),
        [(false, "the model call failed: connection reset".to_string())]
    );
    replays(&rig);
}

#[test]
fn a_model_that_never_finishes_is_stopped() {
    let (mut rig, seen) = mail(ScriptedModel::respond(|_, _| whole("look\n")));
    rig.say(ARCHIVE_SAY);
    run(&mut rig);
    assert_eq!(prompts(&seen).len(), 8);
    let finished = rig.finished();
    assert!(!finished[0].0);
    assert!(
        finished[0].1.contains("no finished plan after 8 model calls"),
        "{finished:?}"
    );

    let (mut rig, _) = mail(ScriptedModel::respond(|_, _| whole(&"scroll down\n".repeat(50))));
    rig.say("scroll forever");
    run(&mut rig);
    assert_eq!(rig.desktop.performed(), 40);
    assert_eq!(rig.finished(), [(false, "stopped after 40 steps".to_string())]);
}

#[test]
fn a_model_that_repeats_itself_is_told_so_and_can_move_on() {
    // A small model selected the row, looked, and selected it again, eight times over. The
    // second identical reply earns a note; a model that reads it finishes the job.
    let (mut rig, seen) = mail(ScriptedModel::respond(|req, _| {
        let p = &req.user;
        if p.contains("same as your previous one") {
            whole(&format!("click {}\ndone \"Archived it\"\n", n(p, "Archive")))
        } else {
            whole(&format!("click {}\nlook\n", n(p, ALICE)))
        }
    }));
    rig.say(ARCHIVE_SAY);
    run(&mut rig);
    let asked = prompts(&seen);
    assert_eq!(asked.len(), 3, "{asked:#?}");
    assert!(!asked[1].contains("same as your previous one"));
    assert!(asked[2].contains(ripcord_brain::REPEATED), "{}", asked[2]);
    assert_eq!(rig.desktop.archived(), [ALICE]);
    replays(&rig);

    // One that keeps going after the note is stopped, rather than spending all its calls.
    let (mut rig, seen) = mail(ScriptedModel::respond(|req, _| {
        whole(&format!("click {}\nlook\n", n(&req.user, ALICE)))
    }));
    rig.say(ARCHIVE_SAY);
    run(&mut rig);
    assert_eq!(prompts(&seen).len(), 3);
    assert_eq!(
        rig.finished(),
        [(false, "the model kept repeating the same steps".to_string())]
    );
}

#[test]
fn no_model_call_is_made_until_the_words_are_final() {
    let (mut rig, seen) = mail(ScriptedModel::respond(|req, _| whole(&archive_reply(&req.user))));
    rig.say_partial(1, "archive the");
    rig.say_partial(1, "archive the first");
    rig.tick();
    assert!(prompts(&seen).is_empty());
    rig.say_final(1, ARCHIVE_SAY);
    run(&mut rig);
    assert_eq!(prompts(&seen).len(), 1);
    assert_eq!(rig.desktop.archived(), [ALICE]);

    // The same when the final transcript is word for word the last partial.
    let (mut rig, seen) = mail(ScriptedModel::respond(|req, _| whole(&archive_reply(&req.user))));
    rig.say_partial(1, ARCHIVE_SAY);
    assert!(prompts(&seen).is_empty());
    rig.say_final(1, ARCHIVE_SAY);
    run(&mut rig);
    assert_eq!(prompts(&seen).len(), 1);
    assert_eq!(rig.desktop.archived(), [ALICE]);
    replays(&rig);
}

#[test]
fn guide_mode_points_instead_of_acting() {
    let model = ScriptedModel::respond(|req, _| {
        let p = &req.user;
        assert!(p.contains("Mode: guide."));
        // The click is a mistake the session must absorb.
        whole(&format!(
            "note {} \"Select this message\"\nclick {}\nnote {} \"Then click Archive\"\ndone \"Shown\"\n",
            n(p, ALICE),
            n(p, "Archive"),
            n(p, "Archive")
        ))
    });
    let mut rig = Rig::new(
        Scenario::mail(),
        Mode::Guide,
        Policy::default(),
        ScriptedConfirmer::allow(),
        |_, _| StreamingPlanner::new(model, config()),
    );
    rig.say("how do I archive the first message?");
    run(&mut rig);
    assert!(rig.desktop.archived().is_empty());
    let notes: Vec<String> = rig.desktop.annotations().into_iter().map(|a| a.note).collect();
    assert_eq!(notes, ["Select this message", "Then click Archive"]);
    assert_eq!(rig.refusals().len(), 1);
    assert_eq!(rig.finished(), [(true, "Shown".to_string())]);
    replays(&rig);
}

fn ladder_rig(model: ScriptedModel) -> (Rig<Ladder>, Seen) {
    let seen = model.requests();
    let rig = Rig::new(
        Scenario::mail(),
        Mode::Drive,
        Policy::default(),
        ScriptedConfirmer::allow(),
        |_, _| {
            Ladder::new()
                .rung("instant", InstantPlanner::new(Keymap::mac()))
                .rung("text", StreamingPlanner::new(model, config()))
        },
    );
    (rig, seen)
}

#[test]
fn instant_commands_never_reach_a_model() {
    let (mut rig, seen) = ladder_rig(ScriptedModel::replies(vec![]));
    rig.say("scroll down");
    run(&mut rig);
    rig.say("click Sent");
    run(&mut rig);
    rig.say_partial(7, "scroll");
    rig.say_final(7, "scroll up");
    run(&mut rig);
    assert_eq!(rig.desktop.performed(), 3);
    assert_eq!(rig.desktop.fact("view").as_deref(), Some("sent"));
    assert!(prompts(&seen).is_empty());
    assert_eq!(rig.driver.planner.served(), [("instant", 4), ("text", 0)]);
    assert!(rig.finished().iter().all(|(ok, _)| *ok));
    replays(&rig);
}

#[test]
fn anything_else_climbs_to_the_model_without_a_note() {
    let (mut rig, seen) = ladder_rig(ScriptedModel::respond(|req, _| whole(&archive_reply(&req.user))));
    rig.say(ARCHIVE_SAY);
    run(&mut rig);
    assert_eq!(rig.desktop.archived(), [ALICE]);
    let prompts = prompts(&seen);
    assert_eq!(prompts.len(), 1);
    // "Not an instant command" means nothing to a model, and small models act on any note.
    assert!(!prompts[0].contains("Note from"), "{}", prompts[0]);
    assert_eq!(rig.driver.planner.served(), [("instant", 1), ("text", 1)]);
    replays(&rig);
}

#[test]
fn a_spoken_request_climbs_once_its_words_are_final() {
    let (mut rig, seen) = ladder_rig(ScriptedModel::respond(|req, _| whole(&archive_reply(&req.user))));
    rig.say_partial(1, ARCHIVE_SAY);
    rig.tick();
    assert!(prompts(&seen).is_empty());
    rig.say_final(1, ARCHIVE_SAY);
    run(&mut rig);
    assert_eq!(prompts(&seen).len(), 1);
    assert_eq!(rig.desktop.archived(), [ALICE]);
    replays(&rig);
}

#[test]
fn a_replan_stays_on_the_rung_that_was_acting() {
    let (mut rig, seen) = ladder_rig(ScriptedModel::respond(|req, call| {
        let p = &req.user;
        match call {
            0 => vec![
                Chunk::Text(format!("click {}\n", n(p, ALICE))),
                Chunk::Pause,
                Chunk::Text(format!("click {}\ndone\n", n(p, "Archive"))),
            ],
            _ => whole(&format!("click {}\ndone \"Archived it\"\n", n(p, "Archive"))),
        }
    }));
    rig.say(ARCHIVE_SAY);
    assert!(rig.desktop.move_element("Archive", 400.0));
    run(&mut rig);
    // Had the retry gone back to the instant rung, it would have reported the request finished
    // after one click.
    assert_eq!(rig.desktop.archived(), [ALICE]);
    assert_eq!(prompts(&seen).len(), 2);
    assert_eq!(rig.driver.planner.served(), [("instant", 1), ("text", 2)]);
    assert_eq!(rig.finished(), [(true, "Archived it".to_string())]);
    replays(&rig);
}

#[test]
fn an_instant_command_that_does_not_work_climbs_to_the_model() {
    // The fake mail app has no tabs, so the "next tab" chord fails there.
    let (mut rig, seen) = ladder_rig(ScriptedModel::replies(vec![whole(
        "note \"This app has no tabs\"\ndone \"Nothing to switch to\"\n",
    )]));
    rig.say("next tab");
    run(&mut rig);
    let prompts = prompts(&seen);
    assert_eq!(prompts.len(), 1, "the failed chord is not tried three times");
    assert!(
        prompts[0].contains("action failed: unsupported key chord ctrl+tab"),
        "{}",
        prompts[0]
    );
    assert_eq!(rig.desktop.performed(), 2);
    assert_eq!(rig.finished(), [(true, "Nothing to switch to".to_string())]);
    assert_eq!(rig.driver.planner.served(), [("instant", 1), ("text", 1)]);
    replays(&rig);
}

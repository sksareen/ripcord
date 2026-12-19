//! Running one request to its end, and telling the story of what happened.

use crate::words::action_words;
use ripcord_core::{
    Action, Clock, Confirmer, Driver, Effect, Event, Eyes, Hands, LogEntry, Mode, Planner, UiSnapshot,
};
use std::time::{Duration, Instant};

/// The longest one request may run from the command line.
pub const TIME_LIMIT: Duration = Duration::from_secs(120);

/// How long to sleep when the planner has nothing new. Short enough not to show up in latency.
const TICK: Duration = Duration::from_millis(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Finished,
    /// The user touched the mouse or keyboard.
    Interrupted,
    TimedOut,
}

/// Keep giving the planner turns until the request is over. A request that is interrupted or
/// runs out of time is stopped, so the session always ends idle.
pub fn run_to_end<E: Eyes, H: Hands, P: Planner, C: Confirmer, K: Clock>(
    driver: &mut Driver<E, H, P, C, K>,
    limit: Duration,
    interrupted: impl Fn() -> bool,
) -> End {
    let started = Instant::now();
    loop {
        if driver.session.active().is_none() {
            return End::Finished;
        }
        let end = if interrupted() {
            Some(End::Interrupted)
        } else if started.elapsed() >= limit {
            Some(End::TimedOut)
        } else {
            None
        };
        if let Some(end) = end {
            driver.feed(Event::Stop);
            return end;
        }
        driver.tick();
        if driver.session.active().is_some() {
            std::thread::sleep(TICK);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Story {
    /// One line per thing that happened, in order.
    pub lines: Vec<String>,
    /// How the last request ended: whether it worked, and the summary or the reason.
    pub result: Option<(bool, String)>,
}

/// Read a session log back as plain lines. Every action is worded against the screen as it was
/// when the action was released, so elements that have since gone still have their names.
pub fn story(log: &[LogEntry]) -> Story {
    let mut story = Story::default();
    let mut screen = UiSnapshot::default();
    for entry in log {
        let effect = match entry {
            LogEntry::Snapshot { snapshot } => {
                screen = snapshot.clone();
                continue;
            }
            LogEntry::Effect { effect, .. } => effect,
            _ => continue,
        };
        match effect {
            // Pauses while the screen settles are not news.
            Effect::Execute { action, .. } if matches!(action.action, Action::Wait { .. }) => {}
            Effect::Execute { action, mode } => {
                let verb = if *mode == Mode::DryRun { "would" } else { "→" };
                story
                    .lines
                    .push(format!("{verb} {}", action_words(&action.action, &screen)));
            }
            Effect::AskConfirm { action, .. } => story
                .lines
                .push(format!("asked before: {}", action_words(&action.action, &screen))),
            Effect::Refused { action, reason } => story.lines.push(format!(
                "refused: {} ({reason})",
                action_words(&action.action, &screen)
            )),
            Effect::RequestPlan {
                attempt,
                note: Some(note),
                ..
            } if *attempt > 0 => story.lines.push(format!("trying again: {note}")),
            Effect::Finished { ok, summary, .. } => story.result = Some((*ok, summary.clone())),
            _ => {}
        }
    }
    story
}

#[cfg(test)]
mod tests {
    use super::*;
    use ripcord_brain::model::fake::{whole, Chunk, ScriptedModel};
    use ripcord_brain::{BrainConfig, Ladder, StreamingPlanner};
    use ripcord_core::{InstantPlanner, Keymap, Policy};
    use ripcord_fakes::{Rig, Scenario, ScriptedConfirmer};
    use std::cell::Cell;

    fn rig(mode: Mode, confirmer: ScriptedConfirmer, model: ScriptedModel) -> Rig<Ladder> {
        Rig::new(Scenario::mail(), mode, Policy::default(), confirmer, |_, _| {
            let config = BrainConfig {
                settle_ms: 0,
                ..BrainConfig::default()
            };
            Ladder::new()
                .rung("instant", InstantPlanner::new(Keymap::mac()))
                .rung("model", StreamingPlanner::new(model, config))
        })
    }

    #[test]
    fn a_request_runs_to_its_end_and_reads_back_in_plain_words() {
        let model = ScriptedModel::replies(vec![vec![
            Chunk::Pause,
            Chunk::Text("click \"Alice\"\n".into()),
            Chunk::Pause,
            Chunk::Text("click \"Archive\"\ndone \"Archived it\"\n".into()),
        ]]);
        let mut rig = rig(Mode::Drive, ScriptedConfirmer::allow(), model);
        rig.say("archive the first one");
        assert!(
            rig.driver.session.active().is_some(),
            "the model is still writing"
        );
        let end = run_to_end(&mut rig.driver, TIME_LIMIT, || false);
        assert_eq!(end, End::Finished);
        assert_eq!(
            story(rig.log()),
            Story {
                lines: vec![
                    "→ click \"Alice: Lunch tomorrow?\" (row)".into(),
                    "→ click \"Archive\" (button)".into(),
                ],
                result: Some((true, "Archived it".into())),
            }
        );
    }

    #[test]
    fn dry_runs_refusals_and_confirmations_are_told_apart() {
        let reply = "type \"x\" in \"Account Password\"\ndone\n";
        let mut refused = rig(
            Mode::Drive,
            ScriptedConfirmer::allow(),
            ScriptedModel::replies(vec![whole(reply)]),
        );
        refused.say("log me in");
        run_to_end(&mut refused.driver, TIME_LIMIT, || false);
        let told = story(refused.log());
        assert_eq!(told.lines[0], "→ click \"Account Password\" (password field)");
        assert!(told.lines[1].starts_with("refused: type \"x\" ("), "{told:?}");
        assert_eq!(told.result.map(|r| r.0), Some(false));

        let reply = "click \"Send\"\ndone \"Sent\"\n";
        let mut dry = rig(
            Mode::DryRun,
            ScriptedConfirmer::allow(),
            ScriptedModel::replies(vec![whole(reply)]),
        );
        dry.say("send the email");
        run_to_end(&mut dry.driver, TIME_LIMIT, || false);
        assert_eq!(
            story(dry.log()).lines,
            [
                "asked before: click \"Send\" (button)",
                "would click \"Send\" (button)"
            ]
        );
        assert!(dry.desktop.sent().is_empty());
    }

    #[test]
    fn a_request_that_hangs_is_stopped_at_the_limit() {
        let stuck = ScriptedModel::respond(|_, _| vec![Chunk::Pause; 100_000]);
        let mut rig = rig(Mode::Drive, ScriptedConfirmer::allow(), stuck);
        rig.say("archive the first one");
        let end = run_to_end(&mut rig.driver, Duration::from_millis(30), || false);
        assert_eq!(end, End::TimedOut);
        assert!(rig.driver.session.active().is_none());
        assert_eq!(story(rig.log()).result, Some((false, "stopped".into())));
    }

    #[test]
    fn touching_the_mouse_stops_the_request() {
        let stuck = ScriptedModel::respond(|_, _| vec![Chunk::Pause; 100_000]);
        let mut rig = rig(Mode::Drive, ScriptedConfirmer::allow(), stuck);
        rig.say("archive the first one");
        let polls = Cell::new(0);
        let end = run_to_end(&mut rig.driver, TIME_LIMIT, || {
            polls.set(polls.get() + 1);
            polls.get() > 3
        });
        assert_eq!(end, End::Interrupted);
        assert!(rig.driver.session.active().is_none());
        assert_eq!(rig.desktop.performed(), 0);
    }
}

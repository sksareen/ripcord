//! A whole engine on the in-memory mail desktop, with a stand-in for the model that knows a few
//! requests. Shared by the `demo` example and the golden transcript test.
//!
//! It is what a client is developed against: it needs no Mac, no permissions and no model, and it
//! exercises every kind of message the real engine sends.

use ripcord_brain::model::fake::{dribble, ScriptedModel};
use ripcord_brain::{BrainConfig, ChatRequest, Ladder, StreamingPlanner};
use ripcord_core::{InstantPlanner, Keymap, Mode, Policy};
use ripcord_engine::Engine;
use ripcord_fakes::{DesktopEyes, DesktopHands, FakeClock, FakeDesktop, Scenario};

pub type DemoEngine = Engine<DesktopEyes, DesktopHands, Ladder, FakeClock>;

/// The number the screen listing gives the element with this label.
fn number(prompt: &str, label: &str) -> usize {
    let needle = format!(" \"{label}");
    prompt
        .lines()
        .find(|line| line.contains(&needle))
        .and_then(|line| line.split(' ').next())
        .and_then(|first| first.parse().ok())
        .unwrap_or(0)
}

/// The number of the first message still in the list.
fn first_row(prompt: &str) -> usize {
    prompt
        .lines()
        .find_map(|line| {
            let mut words = line.split(' ');
            let number = words.next()?.parse().ok()?;
            (words.next()? == "row").then_some(number)
        })
        .unwrap_or(0)
}

/// What the stand-in model writes for a prompt.
fn reply(request: &ChatRequest) -> String {
    let prompt = &request.user;
    let asked = prompt
        .rsplit_once("\nRequest: ")
        .map(|(_, text)| text.to_lowercase())
        .unwrap_or_default();
    let n = |label: &str| number(prompt, label);
    if prompt.contains("Mode: guide.") {
        format!(
            "note {} \"Select the message first\"\nnote {} \"Then click Archive\"\ndone \"Shown\"\n",
            first_row(prompt),
            n("Archive")
        )
    } else if asked.contains("password") {
        format!("type \"hunter2\" in {}\ndone\n", n("Account Password"))
    } else if asked.contains("archive") {
        format!(
            "click {}\nclick {}\ndone \"Archived the first message\"\n",
            first_row(prompt),
            n("Archive")
        )
    } else if asked.contains("delete") {
        format!(
            "click {}\nclick {}\ndone \"Deleted the message from Bob\"\n",
            n("Bob"),
            n("Delete")
        )
    } else if asked.contains("email") || asked.contains("send") {
        format!(
            "type \"bob@example.com\" in {}\ntype \"Lunch\" in {}\ntype \"Noon works.\" in {}\nclick {}\ndone \"Sent the email to Bob\"\n",
            n("To"),
            n("Subject"),
            n("Body"),
            n("Send")
        )
    } else {
        "giveup \"The demo desktop only knows how to archive, delete, email and scroll\"\n".to_string()
    }
}

/// The demo engine and the desktop it acts on.
pub fn engine(mode: Mode) -> (DemoEngine, FakeDesktop) {
    let clock = FakeClock::new();
    let desktop = FakeDesktop::new(Scenario::mail(), clock.clone());
    // Replies arrive a few characters at a time, as a real stream would.
    let model = ScriptedModel::respond(|request, _| dribble(&reply(request), 6));
    let planner = Ladder::new()
        .rung("instant", InstantPlanner::new(Keymap::mac()))
        .rung("model", StreamingPlanner::new(model, BrainConfig::default()));
    let engine = Engine::new(
        mode,
        Policy::default(),
        desktop.eyes(),
        desktop.hands(),
        planner,
        clock,
    );
    (engine, desktop)
}

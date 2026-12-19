//! A whole engine on the in-memory mail desktop, with a stand-in for the model that knows a few
//! requests. Shared by the `demo` example and the golden transcript test.
//!
//! It is what a client is developed against: it needs no Mac, no permissions and no model, and it
//! exercises every kind of message the real engine sends.

use ripcord_brain::model::fake::{dribble, ScriptedModel};
use ripcord_brain::{BrainConfig, ChatRequest, Ladder, StreamingPlanner};
use ripcord_core::{InstantPlanner, Keymap, Mode, Policy};
use ripcord_engine::{Ears, Engine, Speech};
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

/// A stand-in for the microphone. Each time it is turned on it "hears" one request, word by
/// word, the way the speech pipeline delivers drafts.
#[derive(Default)]
struct DemoEars {
    on: bool,
    /// Which time this is, as the utterance number.
    times: u64,
    /// Words of the request not yet heard.
    left: usize,
}

const SPOKEN: [&str; 4] = ["archive", "the", "first", "message"];

impl Ears for DemoEars {
    fn listen(&mut self, on: bool) -> Result<(), String> {
        if on && !self.on {
            self.times += 1;
            self.left = SPOKEN.len();
        }
        self.on = on;
        Ok(())
    }

    fn is_on(&self) -> bool {
        self.on
    }

    fn poll(&mut self) -> Vec<Speech> {
        if !self.on || self.left == 0 {
            return Vec::new();
        }
        self.left -= 1;
        let text = SPOKEN[..SPOKEN.len() - self.left].join(" ");
        let words = |is_final| Speech::Words {
            utterance: self.times,
            text: text.clone(),
            is_final,
        };
        if self.left == 0 {
            // The pipeline's last draft has every word; the final follows when the pause is
            // long enough.
            vec![words(false), words(true)]
        } else {
            vec![words(false)]
        }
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
    )
    .with_ears(DemoEars::default());
    (engine, desktop)
}

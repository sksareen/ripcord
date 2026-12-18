use crate::clock::FakeClock;
use crate::confirmer::{Ask, ScriptedConfirmer};
use crate::desktop::{DesktopEyes, DesktopHands, FakeDesktop};
use crate::scenario::Scenario;
use ripcord_core::{
    Driver, Effect, Event, LogEntry, Mark, Mode, PlannedAction, Planner, Policy, Session, Source, UtteranceId,
};

/// A full driver wired to a [`FakeDesktop`], a planner and a [`ScriptedConfirmer`].
pub struct Rig<P: Planner> {
    /// The driver under test.
    pub driver: Driver<DesktopEyes, DesktopHands, P, ScriptedConfirmer, FakeClock>,
    /// The desktop, for assertions and for changing the screen behind the session's back.
    pub desktop: FakeDesktop,
    /// The confirmer, for reading what was asked.
    pub confirmer: ScriptedConfirmer,
    /// The shared clock.
    pub clock: FakeClock,
    next_id: u64,
}

impl<P: Planner> Rig<P> {
    /// Build a rig. `make_planner` gets the shared clock and the desktop so the planner can
    /// advance time and hooks can change the screen.
    pub fn new(
        scenario: Scenario,
        mode: Mode,
        policy: Policy,
        confirmer: ScriptedConfirmer,
        make_planner: impl FnOnce(&FakeClock, &FakeDesktop) -> P,
    ) -> Self {
        let clock = FakeClock::new();
        let desktop = FakeDesktop::new(scenario, clock.clone());
        let planner = make_planner(&clock, &desktop);
        let driver = Driver::new(
            Session::new(mode, policy),
            desktop.eyes(),
            desktop.hands(),
            planner,
            confirmer.clone(),
            clock.clone(),
        );
        Self {
            driver,
            desktop,
            confirmer,
            clock,
            next_id: 1,
        }
    }

    /// Type a request: a final utterance from text, with the next auto-incrementing id.
    pub fn say(&mut self, text: &str) -> UtteranceId {
        let id = UtteranceId(self.next_id);
        self.next_id += 1;
        self.feed(Event::Heard {
            id,
            text: text.into(),
            is_final: true,
            source: Source::Text,
        });
        id
    }

    /// A partial voice transcript for utterance `id`.
    pub fn say_partial(&mut self, id: u64, text: &str) {
        self.heard(id, text, false);
    }

    /// The final voice transcript for utterance `id`.
    pub fn say_final(&mut self, id: u64, text: &str) {
        self.heard(id, text, true);
    }

    fn heard(&mut self, id: u64, text: &str, is_final: bool) {
        self.feed(Event::Heard {
            id: UtteranceId(id),
            text: text.into(),
            is_final,
            source: Source::Voice,
        });
    }

    /// Feed any event.
    pub fn feed(&mut self, event: Event) {
        self.driver.feed(event);
    }

    /// Give a planner that answered `Pending` another chance.
    pub fn tick(&mut self) {
        self.driver.tick();
    }

    /// The session log.
    pub fn log(&self) -> &[LogEntry] {
        self.driver.log()
    }

    /// Every effect so far.
    pub fn effects(&self) -> Vec<Effect> {
        self.driver.effects().cloned().collect()
    }

    /// Results of finished requests, as `(ok, summary)` in order.
    pub fn finished(&self) -> Vec<(bool, String)> {
        self.driver
            .effects()
            .filter_map(|e| match e {
                Effect::Finished { ok, summary, .. } => Some((*ok, summary.clone())),
                _ => None,
            })
            .collect()
    }

    /// Actions released to the hands (or simulated in dry-run).
    pub fn executed(&self) -> Vec<PlannedAction> {
        self.driver
            .effects()
            .filter_map(|e| match e {
                Effect::Execute { action, .. } => Some(action.clone()),
                _ => None,
            })
            .collect()
    }

    /// Reasons for every refusal.
    pub fn refusals(&self) -> Vec<String> {
        self.driver
            .effects()
            .filter_map(|e| match e {
                Effect::Refused { reason, .. } => Some(reason.clone()),
                _ => None,
            })
            .collect()
    }

    /// Every confirmation asked.
    pub fn asks(&self) -> Vec<Ask> {
        self.confirmer.asks()
    }

    /// Timestamp of a latency mark for one request.
    pub fn mark(&self, utterance: u64, mark: Mark) -> Option<u64> {
        self.driver.effects().find_map(|e| match e {
            Effect::Mark {
                utterance: u,
                mark: m,
                at_ms,
            } if u.0 == utterance && *m == mark => Some(*at_ms),
            _ => None,
        })
    }
}

/// Serialize a log as JSON lines, one entry per line.
pub fn log_to_jsonl(log: &[LogEntry]) -> String {
    log.iter()
        .filter_map(|e| serde_json::to_string(e).ok())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Parse a log written by [`log_to_jsonl`].
pub fn log_from_jsonl(text: &str) -> Result<Vec<LogEntry>, serde_json::Error> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(serde_json::from_str)
        .collect()
}

//! Traits for the parts that touch the world, and a synchronous driver that wires them to a
//! [`Session`].
//!
//! The driver is deliberately simple: single-threaded and pull-based. It is what the fakes, the
//! tests and the benchmark run on. The real-time engine will drive the same `Session` from an
//! async loop, but the contract in these traits and in the [`LogEntry`] format stays the same.

use crate::action::{PlannedAction, UtteranceId};
use crate::gate::RiskClass;
use crate::session::{Effect, Event, Mark, Mode, Session};
use crate::ui::UiSnapshot;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Sees the screen.
pub trait Eyes {
    fn snapshot(&mut self) -> UiSnapshot;
}

/// Performs actions. Never called in dry-run mode.
pub trait Hands {
    fn perform(&mut self, action: &PlannedAction, mode: Mode) -> crate::action::Outcome;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanRequest {
    pub utterance: UtteranceId,
    pub text: String,
    pub speculative: bool,
    pub attempt: u8,
    pub note: Option<String>,
    /// Actions already performed for this request. Do not repeat them.
    pub done: Vec<crate::action::Action>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PlanPoll {
    /// The next step, chosen while looking at snapshot revision `seen_rev`.
    Step {
        action: crate::action::Action,
        seen_rev: u64,
        why: Option<String>,
    },
    /// Nothing yet; ask again later.
    Pending,
    Finished,
    Failed(String),
}

/// Turns a request into steps, one at a time, each chosen against the current screen.
pub trait Planner {
    fn start(&mut self, request: &PlanRequest, ui: &UiSnapshot);
    fn poll(&mut self, utterance: UtteranceId, ui: &UiSnapshot) -> PlanPoll;
    fn cancel(&mut self, utterance: UtteranceId);
    /// The words of this request are now final. A planner that holds back while the user is
    /// still speaking can go ahead. The default does nothing.
    fn finalized(&mut self, _utterance: UtteranceId) {}
    /// The session's mode is `mode` from now on. Called once at the start and on every change, so
    /// a planner can plan differently when it is only meant to guide. The default does nothing.
    fn mode_changed(&mut self, _mode: Mode) {}
}

/// Asks the user to approve a risky action.
pub trait Confirmer {
    fn ask(&mut self, action: &PlannedAction, class: RiskClass, unrequested: bool, reason: &str) -> bool;

    /// The same question for a confirmer that cannot wait for the answer. Return `None` and feed
    /// the driver [`Event::Confirmed`] when the user has decided; nothing runs until then. The
    /// default answers on the spot with [`Confirmer::ask`].
    fn ask_later(
        &mut self,
        action: &PlannedAction,
        class: RiskClass,
        unrequested: bool,
        reason: &str,
    ) -> Option<bool> {
        Some(self.ask(action, class, unrequested, reason))
    }
}

pub trait Clock {
    fn now_ms(&self) -> u64;
}

/// One line of a session log. A log is enough to replay a session exactly: see [`replay`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "log", rename_all = "snake_case")]
pub enum LogEntry {
    /// Initial mode and policy. Always the first entry.
    Start {
        mode: Mode,
        policy: crate::gate::Policy,
    },
    /// The screen as of the events that follow. Written only when the revision changes.
    Snapshot {
        snapshot: UiSnapshot,
    },
    Event {
        at_ms: u64,
        event: Event,
    },
    Effect {
        at_ms: u64,
        effect: Effect,
    },
}

pub struct Driver<E, H, P, C, K> {
    pub session: Session,
    pub eyes: E,
    pub hands: H,
    pub planner: P,
    pub confirmer: C,
    pub clock: K,
    log: Vec<LogEntry>,
    pending: VecDeque<Event>,
    planning: Option<UtteranceId>,
    last_logged_rev: Option<u64>,
}

impl<E: Eyes, H: Hands, P: Planner, C: Confirmer, K: Clock> Driver<E, H, P, C, K> {
    pub fn new(session: Session, eyes: E, hands: H, mut planner: P, confirmer: C, clock: K) -> Self {
        planner.mode_changed(session.mode());
        let log = vec![LogEntry::Start {
            mode: session.mode(),
            policy: session.policy().clone(),
        }];
        Self {
            session,
            eyes,
            hands,
            planner,
            confirmer,
            clock,
            log,
            pending: VecDeque::new(),
            planning: None,
            last_logged_rev: None,
        }
    }

    pub fn log(&self) -> &[LogEntry] {
        &self.log
    }

    /// Hand over the log so far and start an empty one. For a long-running engine, which would
    /// otherwise keep every screen it ever saw. Whoever takes the log owns keeping it replayable:
    /// the pieces, in order, are the whole log.
    pub fn take_log(&mut self) -> Vec<LogEntry> {
        std::mem::take(&mut self.log)
    }

    pub fn effects(&self) -> impl Iterator<Item = &Effect> {
        self.log.iter().filter_map(|l| match l {
            LogEntry::Effect { effect, .. } => Some(effect),
            _ => None,
        })
    }

    /// Feed one outside event and run until nothing more can happen without new input.
    pub fn feed(&mut self, event: Event) {
        self.pending.push_back(event);
        self.run();
    }

    /// Give a planner that answered `Pending` another chance.
    pub fn tick(&mut self) {
        self.run();
    }

    fn run(&mut self) {
        loop {
            while let Some(event) = self.pending.pop_front() {
                self.step(event);
            }
            let Some(utterance) = self.planning else { break };
            if !self.session.wants_step() {
                break;
            }
            let ui = self.eyes.snapshot();
            let next = match self.planner.poll(utterance, &ui) {
                PlanPoll::Step {
                    action,
                    seen_rev,
                    why,
                } => Event::Planned {
                    utterance,
                    action,
                    seen_rev,
                    why,
                },
                PlanPoll::Finished => Event::PlanFinished { utterance },
                PlanPoll::Failed(reason) => Event::PlanFailed { utterance, reason },
                PlanPoll::Pending => break,
            };
            self.pending.push_back(next);
        }
    }

    fn step(&mut self, event: Event) {
        let ui = self.eyes.snapshot();
        if self.last_logged_rev != Some(ui.rev) {
            self.last_logged_rev = Some(ui.rev);
            self.log.push(LogEntry::Snapshot { snapshot: ui.clone() });
        }
        let at_ms = self.clock.now_ms();
        self.log.push(LogEntry::Event {
            at_ms,
            event: event.clone(),
        });
        let mode_before = self.session.mode();
        let effects = self.session.handle(at_ms, event, &ui);
        if self.session.mode() != mode_before {
            self.planner.mode_changed(self.session.mode());
        }
        for effect in effects {
            self.log.push(LogEntry::Effect {
                at_ms,
                effect: effect.clone(),
            });
            match effect {
                Effect::RequestPlan {
                    utterance,
                    text,
                    speculative,
                    attempt,
                    note,
                    done,
                } => {
                    self.planning = Some(utterance);
                    self.planner.start(
                        &PlanRequest {
                            utterance,
                            text,
                            speculative,
                            attempt,
                            note,
                            done,
                        },
                        &ui,
                    );
                }
                Effect::CancelPlan { utterance } => {
                    self.planner.cancel(utterance);
                    if self.planning == Some(utterance) {
                        self.planning = None;
                    }
                }
                Effect::Execute { action, mode } => {
                    let outcome = if mode == Mode::DryRun {
                        crate::action::Outcome::Simulated
                    } else {
                        self.hands.perform(&action, mode)
                    };
                    self.pending.push_back(Event::Acted {
                        id: action.id,
                        outcome,
                    });
                }
                Effect::AskConfirm {
                    action,
                    class,
                    unrequested,
                    reason,
                } => {
                    if let Some(allow) = self.confirmer.ask_later(&action, class, unrequested, &reason) {
                        self.pending.push_back(Event::Confirmed { id: action.id, allow });
                    }
                }
                Effect::Finished { utterance, .. } => {
                    if self.planning == Some(utterance) {
                        self.planning = None;
                    }
                }
                Effect::Mark {
                    utterance,
                    mark: Mark::SpeechEnd,
                    ..
                } => self.planner.finalized(utterance),
                Effect::Phase { .. } | Effect::Refused { .. } | Effect::Mark { .. } => {}
            }
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum ReplayError {
    #[error("log does not begin with a start entry")]
    NoStart,
    #[error("entry {index}: expected effect {expected}, session produced {actual}")]
    Mismatch {
        index: usize,
        expected: String,
        actual: String,
    },
    #[error("entry {index}: session produced {extra} effect(s) the log does not have")]
    Extra { index: usize, extra: usize },
}

/// Re-run a recorded session through a fresh [`Session`] and check that it produces exactly the
/// recorded effects. Needs no eyes, hands or planner: everything they said is in the log.
pub fn replay(log: &[LogEntry]) -> Result<usize, ReplayError> {
    let Some(LogEntry::Start { mode, policy }) = log.first() else {
        return Err(ReplayError::NoStart);
    };
    let mut session = Session::new(*mode, policy.clone());
    let mut ui = UiSnapshot::default();
    let mut produced: VecDeque<Effect> = VecDeque::new();
    let mut checked = 0;
    for (index, entry) in log.iter().enumerate().skip(1) {
        match entry {
            LogEntry::Start { .. } => return Err(ReplayError::NoStart),
            LogEntry::Snapshot { snapshot } => ui = snapshot.clone(),
            LogEntry::Event { at_ms, event } => {
                if !produced.is_empty() {
                    return Err(ReplayError::Extra {
                        index,
                        extra: produced.len(),
                    });
                }
                produced = session.handle(*at_ms, event.clone(), &ui).into();
            }
            LogEntry::Effect { effect, .. } => {
                let actual = produced.pop_front();
                if actual.as_ref() != Some(effect) {
                    return Err(ReplayError::Mismatch {
                        index,
                        expected: format!("{effect:?}"),
                        actual: format!("{actual:?}"),
                    });
                }
                checked += 1;
            }
        }
    }
    if !produced.is_empty() {
        return Err(ReplayError::Extra {
            index: log.len(),
            extra: produced.len(),
        });
    }
    Ok(checked)
}

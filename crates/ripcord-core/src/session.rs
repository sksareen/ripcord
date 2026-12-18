//! The session state machine.
//!
//! [`Session`] does no I/O and reads no clock. It takes one [`Event`] at a time, together with
//! the newest screen snapshot and a timestamp, and returns the [`Effect`]s the driver must carry
//! out. The same events in the same order always produce the same effects, which is what makes
//! recorded sessions replayable and the benchmark deterministic.
//!
//! Rules the machine enforces:
//!
//! - One action is in flight at a time. The next is released only when the last one reports back.
//! - Every action passes the gate and a stale-screen check immediately before release.
//! - Physical input freezes the session. Only `Resume` or a new final request unfreezes it.
//! - While the user is still speaking, only safe actions may run. Anything else waits for the
//!   final transcript, and a final transcript that differs from the partial throws the plan away.

use crate::action::{Action, ActionId, Outcome, PlannedAction, Target, UtteranceId};
use crate::gate::{self, Policy, RiskClass, Verdict};
use crate::ui::UiSnapshot;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, VecDeque};

/// How many times one request may be re-planned after a stale screen or a failed action.
pub const MAX_REPLANS: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Plan and gate as usual, perform nothing.
    DryRun,
    /// Explain and annotate, never act.
    Guide,
    /// Act through accessibility calls so the user's pointer stays put.
    Background,
    /// Move the real pointer and keyboard.
    Drive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Idle,
    Listening,
    Planning,
    Acting,
    AwaitingConfirm,
    Frozen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Voice,
    Text,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// Speech or typing. Partial transcripts reuse the id of the utterance they belong to.
    Heard {
        id: UtteranceId,
        text: String,
        is_final: bool,
        source: Source,
    },
    /// The utterance was noise or not addressed to Ripcord.
    Unheard {
        id: UtteranceId,
    },
    /// The planner produced a step.
    Planned {
        utterance: UtteranceId,
        action: Action,
        seen_rev: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    PlanFinished {
        utterance: UtteranceId,
    },
    PlanFailed {
        utterance: UtteranceId,
        reason: String,
    },
    /// Hands finished (or failed) an action.
    Acted {
        id: ActionId,
        outcome: Outcome,
    },
    /// The user answered a confirmation.
    Confirmed {
        id: ActionId,
        allow: bool,
    },
    /// The user touched the mouse or keyboard.
    PhysicalInput,
    Resume,
    Stop,
    SetMode {
        mode: Mode,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mark {
    /// First partial transcript of a request.
    FirstHeard,
    /// Final transcript: the user stopped speaking or pressed enter.
    SpeechEnd,
    FirstActionIssued,
    FirstActionDone,
    Finished,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "effect", rename_all = "snake_case")]
pub enum Effect {
    Phase {
        phase: Phase,
    },
    RequestPlan {
        utterance: UtteranceId,
        text: String,
        /// The user is still speaking; `text` may change.
        speculative: bool,
        attempt: u8,
        /// Why this is a re-plan, for the planner's benefit.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        /// Actions already performed for this request, oldest first. A planner must not repeat
        /// them: this is how steps taken while the user was still speaking carry over.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        done: Vec<Action>,
    },
    CancelPlan {
        utterance: UtteranceId,
    },
    Execute {
        action: PlannedAction,
        mode: Mode,
    },
    AskConfirm {
        action: PlannedAction,
        class: RiskClass,
        unrequested: bool,
        reason: String,
    },
    /// The gate or the user turned an action down.
    Refused {
        action: PlannedAction,
        reason: String,
    },
    Finished {
        utterance: UtteranceId,
        ok: bool,
        summary: String,
    },
    /// A point on the latency timeline of one request.
    Mark {
        utterance: UtteranceId,
        mark: Mark,
        at_ms: u64,
    },
}

#[derive(Debug, Clone)]
struct Request {
    id: UtteranceId,
    text: String,
    is_final: bool,
    granted: BTreeSet<RiskClass>,
    attempt: u8,
    plan_done: bool,
    issued_any: bool,
    done_any: bool,
    /// Actions that ran successfully for this request.
    history: Vec<Action>,
}

#[derive(Debug, Clone)]
pub struct Session {
    mode: Mode,
    policy: Policy,
    phase: Phase,
    request: Option<Request>,
    queue: VecDeque<PlannedAction>,
    in_flight: Option<PlannedAction>,
    awaiting: Option<PlannedAction>,
    /// An action the user approved that has not been released yet.
    approved: Option<ActionId>,
    frozen: bool,
    /// A newer utterance is in progress; hold fire until it resolves.
    hold: Option<UtteranceId>,
    next_action: u64,
}

impl Session {
    pub fn new(mode: Mode, policy: Policy) -> Self {
        Self {
            mode,
            policy,
            phase: Phase::Idle,
            request: None,
            queue: VecDeque::new(),
            in_flight: None,
            awaiting: None,
            approved: None,
            frozen: false,
            hold: None,
            next_action: 1,
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    /// The utterance whose plan is active, if any.
    pub fn active(&self) -> Option<UtteranceId> {
        self.request.as_ref().map(|r| r.id)
    }

    /// True when the session could use another planner step right now. A pull-based driver asks
    /// the planner only when this holds.
    pub fn wants_step(&self) -> bool {
        self.request.as_ref().is_some_and(|r| !r.plan_done)
            && self.queue.is_empty()
            && self.in_flight.is_none()
            && self.awaiting.is_none()
            && !self.frozen
            && self.hold.is_none()
    }

    pub fn handle(&mut self, at_ms: u64, event: Event, ui: &UiSnapshot) -> Vec<Effect> {
        let mut out = Vec::new();
        match event {
            Event::Heard {
                id, text, is_final, ..
            } => self.heard(at_ms, id, text, is_final, ui, &mut out),
            Event::Unheard { id } => {
                if self.hold == Some(id) {
                    self.hold = None;
                    self.pump(at_ms, ui, &mut out);
                } else if self.request.as_ref().is_some_and(|r| r.id == id && !r.is_final) {
                    self.abandon(&mut out);
                }
            }
            Event::Planned {
                utterance,
                action,
                seen_rev,
                why,
            } => {
                if self.active() == Some(utterance) {
                    let id = ActionId(self.next_action);
                    self.next_action += 1;
                    self.queue.push_back(PlannedAction {
                        id,
                        utterance,
                        action,
                        seen_rev,
                        why,
                    });
                    self.pump(at_ms, ui, &mut out);
                }
            }
            Event::PlanFinished { utterance } => {
                if self.active() == Some(utterance) {
                    if let Some(r) = self.request.as_mut() {
                        r.plan_done = true;
                    }
                    self.pump(at_ms, ui, &mut out);
                }
            }
            Event::PlanFailed { utterance, reason } => {
                if self.active() == Some(utterance) {
                    self.finish(at_ms, false, reason, false, &mut out);
                }
            }
            Event::Acted { id, outcome } => {
                if self.in_flight.as_ref().is_some_and(|a| a.id == id) {
                    let acted = self.in_flight.take();
                    if let Some(r) = self.request.as_mut() {
                        if let (true, Some(a)) = (outcome.succeeded(), acted) {
                            r.history.push(a.action);
                        }
                        if !r.done_any {
                            r.done_any = true;
                            out.push(Effect::Mark {
                                utterance: r.id,
                                mark: Mark::FirstActionDone,
                                at_ms,
                            });
                        }
                    }
                    match outcome {
                        Outcome::Failed { reason } => {
                            self.replan(at_ms, format!("action failed: {reason}"), &mut out)
                        }
                        Outcome::Ok | Outcome::Simulated => self.pump(at_ms, ui, &mut out),
                    }
                }
            }
            Event::Confirmed { id, allow } => {
                if self.awaiting.as_ref().is_some_and(|a| a.id == id) {
                    let action = self.awaiting.take().expect("checked above");
                    if allow {
                        self.approved = Some(action.id);
                        self.queue.push_front(action);
                        self.pump(at_ms, ui, &mut out);
                    } else {
                        out.push(Effect::Refused {
                            action,
                            reason: "declined".into(),
                        });
                        self.finish(at_ms, false, "declined".into(), true, &mut out);
                    }
                }
            }
            Event::PhysicalInput => {
                if self.request.is_some() && !self.frozen {
                    self.frozen = true;
                }
            }
            Event::Resume => {
                self.frozen = false;
                self.hold = None;
                self.pump(at_ms, ui, &mut out);
            }
            Event::Stop => {
                if self.request.is_some() {
                    self.finish(at_ms, false, "stopped".into(), true, &mut out);
                } else {
                    self.reset();
                }
            }
            Event::SetMode { mode } => self.mode = mode,
        }
        let phase = self.derive_phase();
        if phase != self.phase {
            self.phase = phase;
            out.push(Effect::Phase { phase });
        }
        out
    }

    fn heard(
        &mut self,
        at_ms: u64,
        id: UtteranceId,
        text: String,
        is_final: bool,
        ui: &UiSnapshot,
        out: &mut Vec<Effect>,
    ) {
        let same = self.active() == Some(id);

        if !same && self.request.is_some() && !is_final {
            // The user started talking over a running task. Stop releasing actions until we
            // know whether this is a correction.
            self.hold = Some(id);
            return;
        }

        if same {
            let r = self.request.as_mut().expect("same implies a request");
            if r.is_final {
                return; // A late duplicate of a transcript we already acted on.
            }
            let unchanged = normalize(&r.text) == normalize(&text);
            if !is_final {
                if unchanged {
                    return;
                }
                // The partial moved on: the speculative plan was for different words.
                r.text = text.clone();
                r.plan_done = false;
                let done = r.history.clone();
                self.drop_plan(id, out);
                if self.policy.speculate {
                    out.push(Effect::RequestPlan {
                        utterance: id,
                        text,
                        speculative: true,
                        attempt: 0,
                        note: None,
                        done,
                    });
                }
                return;
            }
            r.is_final = true;
            r.granted = gate::grants(&text);
            out.push(Effect::Mark {
                utterance: id,
                mark: Mark::SpeechEnd,
                at_ms,
            });
            if unchanged && self.policy.speculate {
                // The speculative plan was for exactly these words. Keep it.
                self.pump(at_ms, ui, out);
            } else {
                let r = self.request.as_mut().expect("still there");
                r.text = text.clone();
                r.plan_done = false;
                let done = r.history.clone();
                self.drop_plan(id, out);
                out.push(Effect::RequestPlan {
                    utterance: id,
                    text,
                    speculative: false,
                    attempt: 0,
                    note: None,
                    done,
                });
            }
            return;
        }

        // A new request. A final one replaces whatever was running and lifts a freeze: the user
        // has spoken, which is as explicit as Resume.
        if let Some(old) = self.request.take() {
            out.push(Effect::CancelPlan { utterance: old.id });
            out.push(Effect::Finished {
                utterance: old.id,
                ok: false,
                summary: "replaced by a new request".into(),
            });
        }
        self.reset();
        self.request = Some(Request {
            id,
            text: text.clone(),
            is_final,
            granted: if is_final {
                gate::grants(&text)
            } else {
                BTreeSet::new()
            },
            attempt: 0,
            plan_done: false,
            issued_any: false,
            done_any: false,
            history: Vec::new(),
        });
        if is_final {
            out.push(Effect::Mark {
                utterance: id,
                mark: Mark::SpeechEnd,
                at_ms,
            });
            out.push(Effect::RequestPlan {
                utterance: id,
                text,
                speculative: false,
                attempt: 0,
                note: None,
                done: Vec::new(),
            });
        } else {
            out.push(Effect::Mark {
                utterance: id,
                mark: Mark::FirstHeard,
                at_ms,
            });
            if self.policy.speculate {
                out.push(Effect::RequestPlan {
                    utterance: id,
                    text,
                    speculative: true,
                    attempt: 0,
                    note: None,
                    done: Vec::new(),
                });
            }
        }
    }

    /// Release the next action if nothing is blocking.
    fn pump(&mut self, at_ms: u64, ui: &UiSnapshot, out: &mut Vec<Effect>) {
        loop {
            if self.frozen || self.hold.is_some() || self.in_flight.is_some() || self.awaiting.is_some() {
                break;
            }
            let Some(req) = self.request.as_ref() else { break };
            let (req_final, plan_done) = (req.is_final, req.plan_done);
            let granted = req.granted.clone();

            let Some(next) = self.queue.pop_front() else {
                if plan_done && req_final {
                    self.finish(at_ms, true, String::new(), false, out);
                }
                break;
            };

            if let Action::Done { summary } = &next.action {
                if !req_final {
                    self.queue.push_front(next);
                    break;
                }
                let summary = summary.clone();
                self.finish(at_ms, true, summary, true, out);
                break;
            }

            if is_stale(&next, ui) {
                self.approved = None;
                self.replan(
                    at_ms,
                    "the screen changed before the action could run".into(),
                    out,
                );
                break;
            }

            let verdict = if self.approved == Some(next.id) {
                self.approved = None;
                Verdict::Allow
            } else {
                self.policy.check(&next.action, &granted, ui, self.mode)
            };

            if !req_final && verdict != Verdict::Allow {
                // Still listening: anything that is not plainly safe waits for the final words.
                self.queue.push_front(next);
                break;
            }

            match verdict {
                Verdict::Allow => {
                    if let Some(r) = self.request.as_mut() {
                        if !r.issued_any {
                            r.issued_any = true;
                            out.push(Effect::Mark {
                                utterance: r.id,
                                mark: Mark::FirstActionIssued,
                                at_ms,
                            });
                        }
                    }
                    self.in_flight = Some(next.clone());
                    out.push(Effect::Execute {
                        action: next,
                        mode: self.mode,
                    });
                    break;
                }
                Verdict::Confirm {
                    class,
                    unrequested,
                    reason,
                } => {
                    self.awaiting = Some(next.clone());
                    out.push(Effect::AskConfirm {
                        action: next,
                        class,
                        unrequested,
                        reason,
                    });
                    break;
                }
                Verdict::Deny { reason } => {
                    out.push(Effect::Refused {
                        action: next,
                        reason: reason.clone(),
                    });
                    if self.mode == Mode::Guide {
                        continue; // Skip the step; the explanation can still land.
                    }
                    self.finish(at_ms, false, reason, true, out);
                    break;
                }
            }
        }
    }

    fn replan(&mut self, at_ms: u64, note: String, out: &mut Vec<Effect>) {
        let Some(r) = self.request.as_mut() else { return };
        r.attempt += 1;
        r.plan_done = false;
        let (id, text, attempt, speculative) = (r.id, r.text.clone(), r.attempt, !r.is_final);
        if attempt > MAX_REPLANS {
            self.finish(
                at_ms,
                false,
                format!("gave up after {MAX_REPLANS} retries: {note}"),
                true,
                out,
            );
            return;
        }
        let done = self
            .request
            .as_ref()
            .map(|r| r.history.clone())
            .unwrap_or_default();
        self.drop_plan(id, out);
        out.push(Effect::RequestPlan {
            utterance: id,
            text,
            speculative,
            attempt,
            note: Some(note),
            done,
        });
    }

    /// Cancel the planner and forget queued steps. An action already in flight still reports back.
    fn drop_plan(&mut self, id: UtteranceId, out: &mut Vec<Effect>) {
        out.push(Effect::CancelPlan { utterance: id });
        self.queue.clear();
        self.awaiting = None;
        self.approved = None;
    }

    fn abandon(&mut self, out: &mut Vec<Effect>) {
        if let Some(r) = self.request.take() {
            out.push(Effect::CancelPlan { utterance: r.id });
        }
        self.reset();
    }

    fn finish(&mut self, at_ms: u64, ok: bool, summary: String, cancel: bool, out: &mut Vec<Effect>) {
        let Some(r) = self.request.take() else { return };
        if cancel {
            out.push(Effect::CancelPlan { utterance: r.id });
        }
        self.reset();
        out.push(Effect::Mark {
            utterance: r.id,
            mark: Mark::Finished,
            at_ms,
        });
        out.push(Effect::Finished {
            utterance: r.id,
            ok,
            summary,
        });
    }

    fn reset(&mut self) {
        self.request = None;
        self.queue.clear();
        self.in_flight = None;
        self.awaiting = None;
        self.approved = None;
        self.frozen = false;
        self.hold = None;
    }

    /// The phase is a pure function of the rest of the state, so it can never drift from it.
    fn derive_phase(&self) -> Phase {
        let Some(r) = self.request.as_ref() else {
            return Phase::Idle;
        };
        if self.frozen {
            Phase::Frozen
        } else if self.awaiting.is_some() {
            Phase::AwaitingConfirm
        } else if self.hold.is_some() || !r.is_final {
            Phase::Listening
        } else if self.in_flight.is_some() {
            Phase::Acting
        } else {
            Phase::Planning
        }
    }
}

fn normalize(text: &str) -> String {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

/// An action is stale when an element it targets is gone or no longer looks like what the
/// planner saw.
fn is_stale(action: &PlannedAction, ui: &UiSnapshot) -> bool {
    action.action.targets().into_iter().any(|t| match t {
        Target::Element { id, fingerprint } => ui.element(*id).map(|e| e.fingerprint()) != Some(*fingerprint),
        Target::Point { .. } => false,
    })
}

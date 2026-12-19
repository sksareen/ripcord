//! A [`Planner`] that asks a language model and acts on its reply while it streams.
//!
//! One request is a short conversation of *turns*. In each turn the model is shown the screen
//! and writes commands. Every completed line becomes a step straight away, so the first action
//! can run while the model is still writing the rest. A turn ends when the model writes `done`
//! or `giveup`, or `look`, which starts a new turn with a fresh view of the screen.
//!
//! Nothing here decides whether a step is allowed. Steps go to the session like any other
//! planner's, and pass the gate and the stale-screen check there.

use crate::lang::{parse_line, Line, LineBuffer};
use crate::listing::{Limits, Listing, Resolved};
use crate::model::{ChatModel, ChatStream, StreamPoll};
use crate::prompt::{self, Turn};
use ripcord_core::{Action, ElementId, Mode, PlanPoll, PlanRequest, Planner, UiSnapshot, UtteranceId};
use std::collections::{BTreeMap, VecDeque};

/// The note for a model that wrote the same steps as in its previous reply.
pub const REPEATED: &str = "your reply was the same as your previous one. Those steps are already done and the \
                            screen shows their result. Write the next step, or `done` if the request is complete";

#[derive(Debug, Clone, PartialEq)]
pub struct BrainConfig {
    /// Model calls allowed for one plan. Each `look` and each unreadable reply uses one.
    pub max_turns: u8,
    /// Steps allowed for one plan, as a stop for a model that never finishes.
    pub max_steps: usize,
    /// Output tokens allowed per model call. Plans are short.
    pub max_tokens: u32,
    /// Pause before looking at the screen again after `look`, so the app can catch up.
    pub settle_ms: u32,
    /// Start planning on partial transcripts. Off by default: partials change several times a
    /// second and every change would be a model call that is thrown away.
    pub speculate: bool,
    pub limits: Limits,
}

impl Default for BrainConfig {
    fn default() -> Self {
        Self {
            max_turns: 8,
            max_steps: 40,
            max_tokens: 1024,
            settle_ms: 250,
            speculate: false,
            limits: Limits::default(),
        }
    }
}

/// Counters for the run log and the benchmark.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BrainStats {
    pub model_calls: u64,
    pub steps: u64,
    /// Replies that contained a line the planner could not act on.
    pub unreadable_replies: u64,
}

enum Stage {
    /// The next poll starts a model call against the screen it is given.
    Ask,
    Streaming {
        stream: Box<dyn ChatStream>,
        listing: Listing,
        lines: LineBuffer,
        /// Commands read from this reply so far.
        commands: usize,
    },
    Finished,
    Failed(String),
}

struct Plan {
    request: PlanRequest,
    /// Waiting for the user to stop speaking.
    held: bool,
    turns: u8,
    /// Why the model is being asked again, for the next prompt.
    note: Option<String>,
    /// Steps handed to the session by this plan, in order.
    issued: Vec<Action>,
    /// Resolved steps not yet handed over, with the revision the model saw.
    queue: VecDeque<(Action, u64)>,
    /// Steps of the reply being read, and of the reply before it that ended in `look`.
    this_reply: Vec<Action>,
    last_reply: Vec<Action>,
    /// The model has been told it repeated itself.
    warned: bool,
    /// Labels of every element shown to the model for this request.
    labels: BTreeMap<ElementId, String>,
    stage: Stage,
}

pub struct StreamingPlanner<M> {
    model: M,
    config: BrainConfig,
    /// In guide mode the model is asked to point things out instead of acting. The session
    /// refuses anything else in that mode regardless; this only stops the model from trying.
    guide: bool,
    plans: BTreeMap<UtteranceId, Plan>,
    stats: BrainStats,
}

impl<M: ChatModel> StreamingPlanner<M> {
    pub fn new(model: M, config: BrainConfig) -> Self {
        Self {
            model,
            config,
            guide: false,
            plans: BTreeMap::new(),
            stats: BrainStats::default(),
        }
    }

    pub fn stats(&self) -> BrainStats {
        self.stats
    }

    pub fn model(&self) -> &M {
        &self.model
    }
}

impl<M: ChatModel> Planner for StreamingPlanner<M> {
    fn start(&mut self, request: &PlanRequest, _ui: &UiSnapshot) {
        // Replacing an entry drops its stream, which cancels the model call behind it.
        self.plans.insert(
            request.utterance,
            Plan {
                held: request.speculative && !self.config.speculate,
                note: request.note.clone(),
                request: request.clone(),
                turns: 0,
                issued: Vec::new(),
                queue: VecDeque::new(),
                this_reply: Vec::new(),
                last_reply: Vec::new(),
                warned: false,
                labels: BTreeMap::new(),
                stage: Stage::Ask,
            },
        );
    }

    fn poll(&mut self, utterance: UtteranceId, ui: &UiSnapshot) -> PlanPoll {
        let Some(plan) = self.plans.get_mut(&utterance) else {
            return PlanPoll::Failed("no such request".into());
        };
        if plan.held {
            return PlanPoll::Pending;
        }
        loop {
            if let Some((action, seen_rev)) = plan.queue.pop_front() {
                if plan.issued.len() >= self.config.max_steps {
                    self.plans.remove(&utterance);
                    return PlanPoll::Failed(format!("stopped after {} steps", self.config.max_steps));
                }
                plan.issued.push(action.clone());
                self.stats.steps += 1;
                return PlanPoll::Step {
                    action,
                    seen_rev,
                    why: None,
                };
            }
            match &mut plan.stage {
                Stage::Finished => {
                    self.plans.remove(&utterance);
                    return PlanPoll::Finished;
                }
                Stage::Failed(reason) => {
                    let reason = std::mem::take(reason);
                    self.plans.remove(&utterance);
                    return PlanPoll::Failed(reason);
                }
                Stage::Ask => {
                    if plan.turns >= self.config.max_turns {
                        let why = plan
                            .note
                            .take()
                            .unwrap_or_else(|| "it kept asking to look".into());
                        plan.stage = Stage::Failed(format!(
                            "no finished plan after {} model calls: {why}",
                            self.config.max_turns
                        ));
                        continue;
                    }
                    plan.turns += 1;
                    self.stats.model_calls += 1;
                    let listing = Listing::of(ui).remembering(&plan.labels);
                    plan.labels
                        .extend(listing.labels().map(|(id, label)| (id, label.to_string())));
                    let done: Vec<Action> = plan.request.done.iter().chain(&plan.issued).cloned().collect();
                    let turn = Turn {
                        request: &plan.request.text,
                        done: &done,
                        note: plan.note.as_deref(),
                        guide: self.guide,
                    };
                    let request = prompt::build(&turn, &listing, &self.config.limits, self.config.max_tokens);
                    plan.note = None;
                    plan.stage = Stage::Streaming {
                        stream: self.model.start(request),
                        listing,
                        lines: LineBuffer::default(),
                        commands: 0,
                    };
                }
                Stage::Streaming {
                    stream,
                    listing,
                    lines,
                    commands,
                } => {
                    let (line, last) = match lines.next_line() {
                        Some(line) => (line, false),
                        None => match stream.poll() {
                            StreamPoll::Delta(text) => {
                                lines.push(&text);
                                continue;
                            }
                            StreamPoll::Pending => return PlanPoll::Pending,
                            StreamPoll::Failed(reason) => {
                                plan.stage = Stage::Failed(format!("the model call failed: {reason}"));
                                continue;
                            }
                            StreamPoll::Done => match lines.finish() {
                                Some(line) => (line, true),
                                None if *commands == 0 => {
                                    plan.note = Some("the reply was empty".into());
                                    plan.stage = Stage::Ask;
                                    self.stats.unreadable_replies += 1;
                                    continue;
                                }
                                // The reply stopped without `done`. Take it at its word: these
                                // were all the steps.
                                None => {
                                    plan.stage = Stage::Finished;
                                    continue;
                                }
                            },
                        },
                    };

                    let resolved = match parse_line(&line) {
                        Line::Blank => {
                            if last && *commands > 0 {
                                plan.stage = Stage::Finished;
                            }
                            continue;
                        }
                        Line::Bad(why) => Err(why),
                        Line::Cmd(cmd) => listing.resolve(&cmd),
                    };
                    *commands += 1;
                    let rev = listing.rev();
                    match resolved {
                        Ok(Resolved::Steps(steps)) => {
                            let finished = steps.iter().any(|a| matches!(a, Action::Done { .. }));
                            plan.this_reply.extend(steps.iter().cloned());
                            plan.queue.extend(steps.into_iter().map(|a| (a, rev)));
                            if finished || last {
                                plan.stage = Stage::Finished;
                            }
                        }
                        Ok(Resolved::Look) => {
                            // Small models can get stuck writing the same step and `look` over
                            // and over, as if the step had not happened. Say so once it does.
                            let reply = std::mem::take(&mut plan.this_reply);
                            if !reply.is_empty() && reply == plan.last_reply {
                                if plan.warned {
                                    // Told once already. More calls only repeat it again.
                                    plan.stage =
                                        Stage::Failed("the model kept repeating the same steps".into());
                                    continue;
                                }
                                plan.warned = true;
                                plan.note = Some(REPEATED.into());
                            }
                            plan.last_reply = reply;
                            if self.config.settle_ms > 0 {
                                plan.queue.push_back((
                                    Action::Wait {
                                        ms: self.config.settle_ms,
                                    },
                                    rev,
                                ));
                            }
                            plan.stage = Stage::Ask;
                        }
                        Ok(Resolved::GiveUp(reason)) => {
                            plan.stage = Stage::Failed(if reason.trim().is_empty() {
                                "the model could not find a way to do this".into()
                            } else {
                                reason
                            });
                        }
                        // Stop reading this reply and ask again, saying what was wrong. The
                        // steps before the bad line still run; the ones after it are dropped.
                        Err(why) => {
                            self.stats.unreadable_replies += 1;
                            plan.note = Some(why);
                            plan.stage = Stage::Ask;
                        }
                    }
                }
            }
        }
    }

    fn cancel(&mut self, utterance: UtteranceId) {
        self.plans.remove(&utterance);
    }

    fn finalized(&mut self, utterance: UtteranceId) {
        if let Some(plan) = self.plans.get_mut(&utterance) {
            plan.held = false;
        }
    }

    fn mode_changed(&mut self, mode: Mode) {
        self.guide = mode == Mode::Guide;
    }
}

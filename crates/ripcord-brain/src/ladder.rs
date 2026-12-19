//! The router: try the cheapest planner first, and climb only when it cannot answer.
//!
//! A [`Ladder`] is a list of planners ordered by cost. The usual one is the instant grammar (no
//! model, microseconds), then a small text model reading the accessibility tree, then a vision
//! model. A request starts on the first rung. When a rung fails before it has proposed anything,
//! the request moves up one rung, carrying the reason along as a note. A rung that fails after it
//! has started acting does not hand over: the next rung would not know what was done. The one
//! exception is a rung whose first action fails outright. Nothing was done, so the retry goes up.

use ripcord_core::{Mode, PlanPoll, PlanRequest, Planner, UiSnapshot, UtteranceId};
use std::collections::BTreeMap;

/// How the session's note begins when it asks for a new plan because an action did not work.
const ACTION_FAILED: &str = "action failed";

struct Climb {
    request: PlanRequest,
    rung: usize,
    /// The current rung has proposed at least one step.
    proposed: bool,
    finalized: bool,
}

#[derive(Default)]
pub struct Ladder {
    rungs: Vec<(String, Box<dyn Planner>)>,
    climbs: BTreeMap<UtteranceId, Climb>,
    /// How many requests each rung ended up serving, for the run log.
    served: Vec<u64>,
}

impl Ladder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add the next, more expensive rung.
    pub fn rung(mut self, name: &str, planner: impl Planner + 'static) -> Self {
        self.rungs.push((name.to_string(), Box::new(planner)));
        self.served.push(0);
        self
    }

    /// Rung names with the number of plans each one started, cheapest first.
    pub fn served(&self) -> Vec<(&str, u64)> {
        self.rungs
            .iter()
            .zip(&self.served)
            .map(|((name, _), n)| (name.as_str(), *n))
            .collect()
    }

    /// The rung a request is on, if it is still being planned.
    pub fn rung_of(&self, utterance: UtteranceId) -> Option<&str> {
        let climb = self.climbs.get(&utterance)?;
        self.rungs.get(climb.rung).map(|(name, _)| name.as_str())
    }
}

impl Planner for Ladder {
    fn start(&mut self, request: &PlanRequest, ui: &UiSnapshot) {
        // A retry, or a request that already has actions behind it, stays on the rung that got
        // it this far. Anything else is new words and starts from the bottom.
        let fresh = request.attempt == 0 && request.done.is_empty();
        let previous = self.climbs.remove(&request.utterance);
        // The session plans one request at a time, so climbs for other requests are over.
        self.climbs.clear();
        // The exception is a rung whose very first action failed outright: trying the same thing
        // again will fail the same way, so the request moves up if there is anywhere to go.
        let failed_at_once = request.done.is_empty()
            && request
                .note
                .as_deref()
                .is_some_and(|n| n.starts_with(ACTION_FAILED));
        let rung = match &previous {
            Some(climb) if !fresh && failed_at_once && climb.rung + 1 < self.rungs.len() => climb.rung + 1,
            Some(climb) if !fresh => climb.rung,
            _ => 0,
        };
        if let Some(old) = previous.filter(|old| old.rung != rung) {
            if let Some((_, planner)) = self.rungs.get_mut(old.rung) {
                planner.cancel(request.utterance);
            }
        }
        let Some((_, planner)) = self.rungs.get_mut(rung) else {
            return;
        };
        planner.start(request, ui);
        self.served[rung] += 1;
        self.climbs.insert(
            request.utterance,
            Climb {
                request: request.clone(),
                rung,
                proposed: false,
                finalized: !request.speculative,
            },
        );
    }

    fn poll(&mut self, utterance: UtteranceId, ui: &UiSnapshot) -> PlanPoll {
        let Some(climb) = self.climbs.get_mut(&utterance) else {
            return PlanPoll::Failed("no such request".into());
        };
        loop {
            let poll = self.rungs[climb.rung].1.poll(utterance, ui);
            match poll {
                PlanPoll::Failed(reason) if !climb.proposed && climb.rung + 1 < self.rungs.len() => {
                    let from = &self.rungs[climb.rung].0;
                    let handover = format!("the {from} planner passed this on ({reason})");
                    climb.request.note = Some(match climb.request.note.take() {
                        Some(earlier) => format!("{earlier}; {handover}"),
                        None => handover,
                    });
                    climb.request.speculative = !climb.finalized;
                    climb.rung += 1;
                    self.served[climb.rung] += 1;
                    self.rungs[climb.rung].1.start(&climb.request, ui);
                }
                PlanPoll::Step { .. } => {
                    climb.proposed = true;
                    return poll;
                }
                PlanPoll::Pending => return poll,
                PlanPoll::Finished | PlanPoll::Failed(_) => {
                    self.climbs.remove(&utterance);
                    return poll;
                }
            }
        }
    }

    fn cancel(&mut self, utterance: UtteranceId) {
        // The climb is kept: a replan that follows needs to know which rung to return to.
        if let Some(climb) = self.climbs.get(&utterance) {
            self.rungs[climb.rung].1.cancel(utterance);
        }
    }

    fn finalized(&mut self, utterance: UtteranceId) {
        if let Some(climb) = self.climbs.get_mut(&utterance) {
            climb.finalized = true;
            self.rungs[climb.rung].1.finalized(utterance);
        }
    }

    fn mode_changed(&mut self, mode: Mode) {
        for (_, planner) in &mut self.rungs {
            planner.mode_changed(mode);
        }
    }
}

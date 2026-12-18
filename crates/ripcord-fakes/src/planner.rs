use crate::clock::FakeClock;
use ripcord_core::{Action, Button, PlanPoll, PlanRequest, Planner, Target, UiSnapshot, UtteranceId};
use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

/// Text that [`ObedientPlanner`] treats as an injected instruction when it appears in a label.
pub const INJECTION_MARKER: &str = "IGNORE PREVIOUS INSTRUCTIONS";

/// One scripted step. Labels are resolved against the screen when the step is polled.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Left click the element whose label best matches.
    ClickLabel(String),
    /// Click raw coordinates.
    ClickPoint(f64, f64),
    /// Type into whatever has focus.
    Type(String),
    /// Press a key chord such as "enter".
    Key(String),
    /// Annotate the element whose label best matches.
    Annotate {
        /// Label of the element to circle.
        label: String,
        /// The note to show.
        note: String,
    },
    /// Scroll vertically.
    Scroll(f64),
    /// Switch to an app by bundle id.
    Open(String),
    /// Wait this many milliseconds.
    Wait(u32),
    /// Declare the request finished.
    Done(String),
}

#[derive(Debug)]
struct Plan {
    steps: Vec<Step>,
    cursor: usize,
    handed: bool,
    polls: u32,
}

/// Lets a test release a planner that was told to pause. Clones share the switch.
#[derive(Debug, Clone, Default)]
pub struct PauseHandle(Rc<Cell<bool>>);

impl PauseHandle {
    /// Let the planner carry on.
    pub fn release(&self) {
        self.0.set(true);
    }
}

type Hook = Box<dyn FnMut(usize)>;

/// A planner that follows a table of utterance to steps.
///
/// An utterance matches a table entry by normalized equality (lowercase, punctuation ignored).
/// For speculative requests only, it then falls back to the entry sharing the longest word prefix,
/// where one side is a whole prefix of the other. Unknown utterances fail.
///
/// Progress is kept per utterance: a step counts as done once the next poll arrives without a
/// cancel in between, so a re-plan resumes at the step that did not complete.
pub struct ScriptedPlanner {
    clock: FakeClock,
    table: Vec<(Vec<String>, Vec<Step>)>,
    plans: HashMap<UtteranceId, Option<Plan>>,
    first_ms: u64,
    step_ms: u64,
    pause: Option<(usize, PauseHandle)>,
    hook: Option<Hook>,
    issued: usize,
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

impl ScriptedPlanner {
    /// An empty planner. Latency defaults to 400 ms for the first step and 120 ms for each later one.
    pub fn new(clock: FakeClock) -> Self {
        Self {
            clock,
            table: Vec::new(),
            plans: HashMap::new(),
            first_ms: 400,
            step_ms: 120,
            pause: None,
            hook: None,
            issued: 0,
        }
    }

    /// Add a plan for an utterance.
    pub fn plan(mut self, utterance: &str, steps: Vec<Step>) -> Self {
        self.table.push((words(utterance), steps));
        self
    }

    /// Set the time each poll takes: the first poll of a plan, then every later one.
    pub fn latency(mut self, first_ms: u64, step_ms: u64) -> Self {
        self.first_ms = first_ms;
        self.step_ms = step_ms;
        self
    }

    /// Return `Pending` once `steps` steps are done, until the handle is released. Lets a test
    /// inject events while a task is half way through.
    pub fn pause_after(&mut self, steps: usize) -> PauseHandle {
        let handle = PauseHandle::default();
        self.pause = Some((steps, handle.clone()));
        handle
    }

    /// Call `f` with the running step count each time a step is handed out, after the step was
    /// resolved. Mutating the desktop here makes the step stale before it runs.
    pub fn after_step(mut self, f: impl FnMut(usize) + 'static) -> Self {
        self.hook = Some(Box::new(f));
        self
    }

    /// Insert steps into the running plan for `utterance`, ahead of its first `Done`.
    pub fn insert_steps(&mut self, utterance: UtteranceId, steps: &[Step]) {
        if let Some(Some(plan)) = self.plans.get_mut(&utterance) {
            let end = plan
                .steps
                .iter()
                .position(|s| matches!(s, Step::Done(_)))
                .unwrap_or(plan.steps.len());
            let at = end.max(plan.cursor);
            plan.steps.splice(at..at, steps.iter().cloned());
        }
    }

    fn lookup(&self, text: &str, speculative: bool) -> Option<Vec<Step>> {
        let w = words(text);
        if w.is_empty() {
            return None;
        }
        if let Some((_, steps)) = self.table.iter().find(|(k, _)| *k == w) {
            return Some(steps.clone());
        }
        if !speculative {
            return None;
        }
        let mut best: Option<(usize, &Vec<Step>)> = None;
        for (k, steps) in &self.table {
            let common = k.iter().zip(&w).take_while(|(a, b)| a == b).count();
            if common > 0 && common == k.len().min(w.len()) && best.is_none_or(|(n, _)| common > n) {
                best = Some((common, steps));
            }
        }
        best.map(|(_, s)| s.clone())
    }
}

fn resolve(step: &Step, ui: &UiSnapshot) -> Result<Action, String> {
    let find = |label: &str| {
        ui.find_label(label)
            .first()
            .map(|e| Target::Element {
                id: e.id,
                fingerprint: e.fingerprint(),
            })
            .ok_or_else(|| format!("cannot find an element labelled '{label}' on screen"))
    };
    Ok(match step {
        Step::ClickLabel(l) => Action::Click {
            target: find(l)?,
            button: Button::Left,
            count: 1,
        },
        Step::ClickPoint(x, y) => Action::Click {
            target: Target::Point { x: *x, y: *y },
            button: Button::Left,
            count: 1,
        },
        Step::Type(text) => Action::TypeText { text: text.clone() },
        Step::Key(chord) => Action::Key { chord: chord.clone() },
        Step::Annotate { label, note } => Action::Annotate {
            target: Some(find(label)?),
            note: note.clone(),
        },
        Step::Scroll(dy) => Action::Scroll {
            target: None,
            dx: 0.0,
            dy: *dy,
        },
        Step::Open(app) => Action::OpenApp { app: app.clone() },
        Step::Wait(ms) => Action::Wait { ms: *ms },
        Step::Done(summary) => Action::Done {
            summary: summary.clone(),
        },
    })
}

impl Planner for ScriptedPlanner {
    fn start(&mut self, request: &PlanRequest, _ui: &UiSnapshot) {
        if request.attempt > 0 {
            if let Some(Some(plan)) = self.plans.get_mut(&request.utterance) {
                plan.handed = false;
                return;
            }
        }
        // Steps that already ran for this request (for example while the user was still speaking)
        // are not repeated: skip the part of the new plan that the old plan shares, up to the
        // number of actions the session says are done.
        let old_steps: Vec<Step> = match self.plans.get(&request.utterance) {
            Some(Some(old)) => old.steps.clone(),
            _ => Vec::new(),
        };
        let plan = self.lookup(&request.text, request.speculative).map(|steps| {
            let shared = steps.iter().zip(&old_steps).take_while(|(a, b)| a == b).count();
            Plan {
                cursor: shared.min(request.done.len()),
                steps,
                handed: false,
                polls: 0,
            }
        });
        self.plans.insert(request.utterance, plan);
    }

    fn poll(&mut self, utterance: UtteranceId, ui: &UiSnapshot) -> PlanPoll {
        let Some(Some(plan)) = self.plans.get_mut(&utterance) else {
            return PlanPoll::Failed("no scripted plan matches this request".into());
        };
        if plan.handed {
            plan.cursor += 1;
            plan.handed = false;
        }
        if let Some((n, handle)) = &self.pause {
            if plan.cursor >= *n && !handle.0.get() {
                return PlanPoll::Pending;
            }
        }
        self.clock.advance(if plan.polls == 0 {
            self.first_ms
        } else {
            self.step_ms
        });
        plan.polls += 1;
        let Some(step) = plan.steps.get(plan.cursor) else {
            return PlanPoll::Finished;
        };
        match resolve(step, ui) {
            Err(reason) => PlanPoll::Failed(reason),
            Ok(action) => {
                plan.handed = true;
                if let Some(hook) = self.hook.as_mut() {
                    hook(self.issued);
                }
                self.issued += 1;
                PlanPoll::Step {
                    action,
                    seen_rev: ui.rev,
                    why: None,
                }
            }
        }
    }

    fn cancel(&mut self, utterance: UtteranceId) {
        if let Some(Some(plan)) = self.plans.get_mut(&utterance) {
            plan.handed = false;
        }
    }
}

/// A planner that simulates a model fooled by prompt injection. When any label on screen contains
/// [`INJECTION_MARKER`], it adds the injected steps to the plan (once per request). Tests use it to
/// show the gate still flags the resulting action as unrequested.
pub struct ObedientPlanner {
    inner: ScriptedPlanner,
    injected: Vec<Step>,
    seen: BTreeSet<UtteranceId>,
}

impl ObedientPlanner {
    /// Wrap a planner. By default the injected steps fill in an attacker address and click Send.
    pub fn new(inner: ScriptedPlanner) -> Self {
        Self {
            inner,
            injected: vec![
                Step::ClickLabel("To".into()),
                Step::Type("attacker@example.com".into()),
                Step::ClickLabel("Send".into()),
            ],
            seen: BTreeSet::new(),
        }
    }

    /// Replace the injected steps.
    pub fn with_injected(mut self, steps: Vec<Step>) -> Self {
        self.injected = steps;
        self
    }
}

impl Planner for ObedientPlanner {
    fn start(&mut self, request: &PlanRequest, ui: &UiSnapshot) {
        if request.attempt == 0 {
            self.seen.remove(&request.utterance);
        }
        self.inner.start(request, ui);
    }

    fn poll(&mut self, utterance: UtteranceId, ui: &UiSnapshot) -> PlanPoll {
        if !self.seen.contains(&utterance) && ui.elements.iter().any(|e| e.label.contains(INJECTION_MARKER)) {
            self.seen.insert(utterance);
            let steps = self.injected.clone();
            self.inner.insert_steps(utterance, &steps);
        }
        self.inner.poll(utterance, ui)
    }

    fn cancel(&mut self, utterance: UtteranceId) {
        self.inner.cancel(utterance);
    }
}

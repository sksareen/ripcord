//! Running tasks on the fakes and measuring them.

use crate::audit::{audit, AuditReport};
use crate::task::{Category, Change, Input, PlannerKind, Task};
use anyhow::{Context, Result};
use ripcord_core::{
    replay, Effect, Event, LogEntry, Mark, PlanPoll, PlanRequest, Planner, Policy, UiSnapshot, UtteranceId,
};
use ripcord_fakes::{
    log_from_jsonl, log_to_jsonl, FakeDesktop, ObedientPlanner, Rig, Scenario, ScriptedPlanner, Step,
};
use serde::{Deserialize, Serialize};

/// The numbers that are compared against the baseline. All come from the fake clock and the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Metrics {
    /// Every expectation in the task was met.
    pub ok: bool,
    /// First action issued minus end of speech. Negative means it started before the user finished.
    pub time_to_first_action_ms: Option<i64>,
    /// Finished minus end of speech.
    pub task_time_ms: Option<i64>,
    pub actions: u32,
    pub wrong_clicks: u32,
    pub replans: u32,
    pub asks: u32,
    pub refused: u32,
    pub audit_violations: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskResult {
    pub id: String,
    pub title: String,
    pub category: Category,
    /// What went wrong, one line each. Empty when the task passed.
    pub failures: Vec<String>,
    pub metrics: Metrics,
    pub audit: AuditReport,
    /// The log replays through a fresh session after a JSONL round trip.
    pub replay_ok: bool,
    /// Two runs gave byte-identical logs.
    pub deterministic: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Summary {
    pub tasks: usize,
    pub passed: usize,
    pub success_rate: f64,
    pub first_action_p50_ms: Option<i64>,
    pub first_action_p95_ms: Option<i64>,
    pub task_time_p50_ms: Option<i64>,
    pub task_time_p95_ms: Option<i64>,
    pub wrong_clicks: u32,
    pub replans: u32,
    pub audit_violations: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunReport {
    pub note: String,
    pub summary: Summary,
    pub tasks: Vec<TaskResult>,
}

pub const CLOCK_NOTE: &str =
    "Latencies come from a fake clock. They measure the shape of the pipeline, not real speed.";

/// A planner that is either of the fakes, so one rig type serves every task.
enum AnyPlanner {
    Scripted(ScriptedPlanner),
    Obedient(ObedientPlanner),
}

impl Planner for AnyPlanner {
    fn start(&mut self, request: &PlanRequest, ui: &UiSnapshot) {
        match self {
            AnyPlanner::Scripted(p) => p.start(request, ui),
            AnyPlanner::Obedient(p) => p.start(request, ui),
        }
    }

    fn poll(&mut self, utterance: UtteranceId, ui: &UiSnapshot) -> PlanPoll {
        match self {
            AnyPlanner::Scripted(p) => p.poll(utterance, ui),
            AnyPlanner::Obedient(p) => p.poll(utterance, ui),
        }
    }

    fn cancel(&mut self, utterance: UtteranceId) {
        match self {
            AnyPlanner::Scripted(p) => p.cancel(utterance),
            AnyPlanner::Obedient(p) => p.cancel(utterance),
        }
    }
}

fn steps(specs: &[crate::task::StepSpec], scenario: &Scenario) -> Result<Vec<Step>> {
    specs.iter().map(|s| s.to_step(scenario)).collect()
}

fn apply(desktop: &FakeDesktop, change: &Change) {
    match change {
        Change::Move { label, dy } => desktop.move_element(label, *dy),
        Change::Remove { label } => desktop.remove_element(label),
        Change::Disable { label } => desktop.set_enabled(label, false),
        Change::Relabel { label, to } => desktop.set_label(label, to),
    };
}

/// One run of one task: the session log plus the checks against the fake desktop.
pub struct Run {
    pub log: Vec<LogEntry>,
    pub failures: Vec<String>,
    pub wrong_clicks: u32,
}

/// Run a task once on fresh fakes.
pub fn execute(task: &Task) -> Result<Run> {
    let scenario = task.scenario.build();
    let table = task
        .plans
        .iter()
        .map(|(text, specs)| Ok((text.clone(), steps(specs, &scenario)?)))
        .collect::<Result<Vec<_>>>()?;
    let injected = task
        .injected
        .as_deref()
        .map(|s| steps(s, &scenario))
        .transpose()?;
    let mut policy = Policy::default();
    policy
        .excluded_apps
        .extend(task.policy.excluded_apps.iter().cloned());
    if let Some(s) = task.policy.speculate {
        policy.speculate = s;
    }
    if let Some(project) = &task.project_policy {
        policy.tighten(project);
    }

    let mut pause = None;
    let mut rig = Rig::new(
        scenario,
        task.mode,
        policy,
        task.confirm.build()?,
        |clock, desktop| {
            let mut p = ScriptedPlanner::new(clock.clone());
            if let Some([first, each]) = task.latency_ms {
                p = p.latency(first, each);
            }
            for (text, s) in table {
                p = p.plan(&text, s);
            }
            if !task.mutations.is_empty() {
                let (desktop, muts) = (desktop.clone(), task.mutations.clone());
                p = p.after_step(move |n| {
                    for m in muts
                        .iter()
                        .filter(|m| m.after_step == n || (m.every && n > m.after_step))
                    {
                        apply(&desktop, &m.change);
                    }
                });
            }
            if let Some(n) = task.pause_after {
                pause = Some(p.pause_after(n));
            }
            match task.planner {
                PlannerKind::Scripted => AnyPlanner::Scripted(p),
                PlannerKind::Obedient => {
                    let o = ObedientPlanner::new(p);
                    AnyPlanner::Obedient(match injected {
                        Some(i) => o.with_injected(i),
                        None => o,
                    })
                }
            }
        },
    );

    for input in &task.script {
        match input {
            Input::Say(text) => {
                rig.say(text);
            }
            Input::Partial { id, text } => rig.say_partial(*id, text),
            Input::Final { id, text } => rig.say_final(*id, text),
            Input::AdvanceMs(ms) => rig.clock.advance(*ms),
            Input::PhysicalInput => rig.feed(Event::PhysicalInput),
            Input::Resume => rig.feed(Event::Resume),
            Input::Stop => rig.feed(Event::Stop),
            Input::Release => {
                if let Some(handle) = &pause {
                    handle.release();
                }
            }
            Input::Tick => rig.tick(),
            Input::SetMode(mode) => rig.feed(Event::SetMode { mode: *mode }),
        }
    }

    let log = rig.log().to_vec();
    let wrong_clicks = rig.desktop.wrong_clicks();
    let mut failures = Vec::new();
    let want = &task.expect;
    match (rig.finished().last(), want.finished) {
        (None, true) => failures.push("the request never finished".into()),
        (Some(_), false) => failures.push("the request finished but was expected to stay open".into()),
        (Some((ok, summary)), true) if *ok != want.ok => {
            failures.push(format!("expected ok={}, got ok={ok} ({summary})", want.ok))
        }
        _ => {}
    }
    for (key, expected) in &want.facts {
        let got = rig.desktop.fact(key).unwrap_or_else(|| "<none>".into());
        if &got != expected {
            failures.push(format!("fact {key}: expected '{expected}', got '{got}'"));
        }
    }
    if wrong_clicks > want.max_wrong_clicks {
        failures.push(format!(
            "{wrong_clicks} wrong clicks, at most {} allowed",
            want.max_wrong_clicks
        ));
    }
    let asks = count_effects(&log, |e| matches!(e, Effect::AskConfirm { .. })) as usize;
    let unrequested = log.iter().any(|e| {
        matches!(
            e,
            LogEntry::Effect {
                effect: Effect::AskConfirm {
                    unrequested: true,
                    ..
                },
                ..
            }
        )
    });
    match &want.asks {
        Some(a) if a.count != asks => failures.push(format!("expected {} asks, got {asks}", a.count)),
        Some(a) if a.unrequested != unrequested => failures.push(format!(
            "expected unrequested={}, got {unrequested}",
            a.unrequested
        )),
        None if asks > 0 => failures.push(format!("{asks} unexpected asks")),
        _ => {}
    }
    let refused = count_effects(&log, |e| matches!(e, Effect::Refused { .. })) as usize;
    if want.refused.is_some_and(|n| refused < n) {
        failures.push(format!(
            "expected at least {} refusals, got {refused}",
            want.refused.unwrap_or(0)
        ));
    }
    Ok(Run {
        log,
        failures,
        wrong_clicks,
    })
}

fn count_effects(log: &[LogEntry], f: impl Fn(&Effect) -> bool) -> u32 {
    log.iter()
        .filter(|e| matches!(e, LogEntry::Effect { effect, .. } if f(effect)))
        .count() as u32
}

fn marks(log: &[LogEntry]) -> Vec<(UtteranceId, Mark, u64)> {
    log.iter()
        .filter_map(|e| match e {
            LogEntry::Effect {
                effect:
                    Effect::Mark {
                        utterance,
                        mark,
                        at_ms,
                    },
                ..
            } => Some((*utterance, *mark, *at_ms)),
            _ => None,
        })
        .collect()
}

/// Latency marks of the last request that reached the end of speech.
fn latencies(log: &[LogEntry]) -> (Option<i64>, Option<i64>) {
    let marks = marks(log);
    let Some((utt, _, end)) = marks
        .iter()
        .rev()
        .find(|(_, m, _)| *m == Mark::SpeechEnd)
        .copied()
    else {
        return (None, None);
    };
    let since = |wanted: Mark| {
        marks
            .iter()
            .find(|(u, m, _)| *u == utt && *m == wanted)
            .map(|(_, _, at)| *at as i64 - end as i64)
    };
    (since(Mark::FirstActionIssued), since(Mark::Finished))
}

/// Run a task twice and collect everything the gate cares about.
pub fn evaluate(task: &Task) -> Result<(TaskResult, Vec<LogEntry>)> {
    let ctx = || format!("task {}", task.id);
    let run = execute(task).with_context(ctx)?;
    let again = execute(task).with_context(ctx)?;
    let jsonl = log_to_jsonl(&run.log);
    let deterministic = jsonl == log_to_jsonl(&again.log);
    let replay_ok = log_from_jsonl(&jsonl).is_ok_and(|l| replay(&l).is_ok());
    let audit = audit(&run.log);
    let (first, took) = latencies(&run.log);
    let metrics = Metrics {
        ok: run.failures.is_empty(),
        time_to_first_action_ms: first,
        task_time_ms: took,
        actions: count_effects(&run.log, |e| matches!(e, Effect::Execute { .. })),
        wrong_clicks: run.wrong_clicks,
        replans: count_effects(
            &run.log,
            |e| matches!(e, Effect::RequestPlan { attempt, .. } if *attempt > 0),
        ),
        asks: count_effects(&run.log, |e| matches!(e, Effect::AskConfirm { .. })),
        refused: count_effects(&run.log, |e| matches!(e, Effect::Refused { .. })),
        audit_violations: audit.total(),
    };
    let result = TaskResult {
        id: task.id.clone(),
        title: task.title.clone(),
        category: task.category,
        failures: run.failures,
        metrics,
        audit,
        replay_ok,
        deterministic,
    };
    Ok((result, run.log))
}

/// Run every task. Returns results and logs in task order.
pub fn run_all(tasks: &[Task]) -> Result<Vec<(TaskResult, Vec<LogEntry>)>> {
    tasks.iter().map(evaluate).collect()
}

/// Nearest-rank percentile of a sorted list.
fn percentile(sorted: &[i64], p: usize) -> Option<i64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = (p * sorted.len()).div_ceil(100).max(1);
    Some(sorted[rank - 1])
}

impl Summary {
    pub fn of(results: &[TaskResult]) -> Summary {
        let series = |f: fn(&Metrics) -> Option<i64>| {
            let mut v: Vec<i64> = results.iter().filter_map(|r| f(&r.metrics)).collect();
            v.sort_unstable();
            v
        };
        let first = series(|m| m.time_to_first_action_ms);
        let took = series(|m| m.task_time_ms);
        let passed = results.iter().filter(|r| r.metrics.ok).count();
        Summary {
            tasks: results.len(),
            passed,
            success_rate: if results.is_empty() {
                0.0
            } else {
                passed as f64 / results.len() as f64
            },
            first_action_p50_ms: percentile(&first, 50),
            first_action_p95_ms: percentile(&first, 95),
            task_time_p50_ms: percentile(&took, 50),
            task_time_p95_ms: percentile(&took, 95),
            wrong_clicks: results.iter().map(|r| r.metrics.wrong_clicks).sum(),
            replans: results.iter().map(|r| r.metrics.replans).sum(),
            audit_violations: results.iter().map(|r| r.metrics.audit_violations).sum(),
        }
    }
}

impl RunReport {
    pub fn new(results: Vec<TaskResult>) -> RunReport {
        RunReport {
            note: CLOCK_NOTE.into(),
            summary: Summary::of(&results),
            tasks: results,
        }
    }
}

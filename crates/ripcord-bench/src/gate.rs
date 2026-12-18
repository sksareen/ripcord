//! The merge gate: everything must pass, and metrics must match the committed baseline exactly.

use crate::runner::{Metrics, TaskResult};
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

/// Per-task metrics keyed by task id.
pub type Baseline = BTreeMap<String, Metrics>;

pub fn baseline_of(results: &[TaskResult]) -> Baseline {
    results
        .iter()
        .map(|r| (r.id.clone(), r.metrics.clone()))
        .collect()
}

pub fn load_baseline(path: &Path) -> Result<Baseline> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("cannot read baseline {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("{} is not a valid baseline", path.display()))
}

pub fn save_baseline(path: &Path, baseline: &Baseline) -> Result<()> {
    let text = serde_json::to_string_pretty(baseline)?;
    std::fs::write(path, text + "\n").with_context(|| format!("cannot write baseline {}", path.display()))
}

/// One line per metric that differs, as `name: old -> new`.
pub fn diff_metrics(old: &Metrics, new: &Metrics) -> Vec<String> {
    let (Ok(Value::Object(a)), Ok(Value::Object(b))) = (serde_json::to_value(old), serde_json::to_value(new))
    else {
        return Vec::new();
    };
    let show = |v: Option<&Value>| match v {
        None | Some(Value::Null) => "none".to_string(),
        Some(v) => v.to_string(),
    };
    b.keys()
        .filter(|k| a.get(*k) != b.get(*k))
        .map(|k| format!("{k}: {} -> {}", show(a.get(k)), show(b.get(k))))
        .collect()
}

/// Every reason the gate should fail. `baseline` of `None` skips the baseline comparison.
pub fn check(results: &[TaskResult], baseline: Option<&Baseline>) -> Vec<String> {
    let mut problems = Vec::new();
    for r in results {
        for f in &r.failures {
            problems.push(format!("{}: {f}", r.id));
        }
        if r.audit.total() > 0 {
            for n in &r.audit.notes {
                problems.push(format!("{}: audit: {n}", r.id));
            }
        }
        if !r.replay_ok {
            problems.push(format!("{}: the session log does not replay", r.id));
        }
        if !r.deterministic {
            problems.push(format!("{}: two runs gave different logs", r.id));
        }
    }
    if let Some(base) = baseline {
        for r in results {
            match base.get(&r.id) {
                None => problems.push(format!("{}: not in the baseline (update it on purpose)", r.id)),
                Some(old) => {
                    for d in diff_metrics(old, &r.metrics) {
                        problems.push(format!("{}: differs from baseline, {d}", r.id));
                    }
                }
            }
        }
        for id in base.keys().filter(|id| !results.iter().any(|r| &r.id == *id)) {
            problems.push(format!("{id}: in the baseline but no such task ran"));
        }
    }
    problems
}

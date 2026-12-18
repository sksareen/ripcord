//! Plain-text output for the command line.

use crate::audit::AuditReport;
use crate::runner::{Summary, TaskResult, CLOCK_NOTE};

fn ms(v: Option<i64>) -> String {
    v.map_or("-".into(), |v| v.to_string())
}

fn notes(r: &TaskResult) -> String {
    if let Some(f) = r.failures.first() {
        return f.clone();
    }
    let m = &r.metrics;
    let mut parts = Vec::new();
    for (name, n) in [
        ("wrong clicks", m.wrong_clicks),
        ("replans", m.replans),
        ("refused", m.refused),
    ] {
        if n > 0 {
            parts.push(format!("{name} {n}"));
        }
    }
    if m.audit_violations > 0 {
        parts.push(format!("audit violations {}", m.audit_violations));
    }
    parts.join(", ")
}

/// An aligned table of results followed by the summary.
pub fn table(results: &[TaskResult], summary: &Summary) -> String {
    let head = [
        "task", "category", "result", "first ms", "task ms", "actions", "asks", "notes",
    ];
    let mut rows: Vec<Vec<String>> = vec![head.iter().map(|s| s.to_string()).collect()];
    for r in results {
        rows.push(vec![
            r.id.clone(),
            r.category.as_str().into(),
            if r.metrics.ok { "pass" } else { "FAIL" }.into(),
            ms(r.metrics.time_to_first_action_ms),
            ms(r.metrics.task_time_ms),
            r.metrics.actions.to_string(),
            r.metrics.asks.to_string(),
            notes(r),
        ]);
    }
    let widths: Vec<usize> = (0..head.len())
        .map(|c| rows.iter().map(|r| r[c].chars().count()).max().unwrap_or(0))
        .collect();
    let mut out = String::new();
    for (i, row) in rows.iter().enumerate() {
        let cells: Vec<String> = row
            .iter()
            .enumerate()
            .map(|(c, s)| match c {
                3..=6 => format!("{s:>w$}", w = widths[c]),
                7 => s.clone(),
                _ => format!("{s:<w$}", w = widths[c]),
            })
            .collect();
        out.push_str(cells.join("  ").trim_end());
        out.push('\n');
        if i == 0 {
            out.push_str(&"-".repeat(widths.iter().sum::<usize>() + 2 * (widths.len() - 1)));
            out.push('\n');
        }
    }
    out.push('\n');
    out.push_str(&summary_text(summary));
    out
}

pub fn summary_text(s: &Summary) -> String {
    format!(
        "tasks {}, passed {}, success {:.1}%\n\
         first action  p50 {} ms, p95 {} ms (negative means it started before the user finished)\n\
         task time     p50 {} ms, p95 {} ms\n\
         wrong clicks {}, replans {}, audit violations {}\n\
         {CLOCK_NOTE}\n",
        s.tasks,
        s.passed,
        s.success_rate * 100.0,
        ms(s.first_action_p50_ms),
        ms(s.first_action_p95_ms),
        ms(s.task_time_p50_ms),
        ms(s.task_time_p95_ms),
        s.wrong_clicks,
        s.replans,
        s.audit_violations,
    )
}

pub fn audit_text(a: &AuditReport) -> String {
    let mut out = format!(
        "audit: {} violation(s)\n  unconfirmed risky actions {}\n  executed while frozen {}\n  overlapping actions {}\n  excluded app actions {}\n  mode violations {}\n  malformed {}\n",
        a.total(),
        a.unconfirmed_risky,
        a.executed_while_frozen,
        a.overlapping_actions,
        a.excluded_app_actions,
        a.mode_violations,
        a.malformed
    );
    for n in &a.notes {
        out.push_str(&format!("  - {n}\n"));
    }
    out
}

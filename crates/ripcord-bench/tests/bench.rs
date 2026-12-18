use ripcord_bench::gate::{baseline_of, check, diff_metrics};
use ripcord_bench::task::{load_tasks, workspace_root, Task};
use ripcord_bench::{evaluate, run_all, Summary};

fn tasks() -> Vec<Task> {
    load_tasks(&workspace_root().join("bench/tasks")).expect("task files load")
}

#[test]
fn every_task_file_parses_and_passes() {
    let tasks = tasks();
    assert!(tasks.len() >= 20, "only {} tasks", tasks.len());
    for (r, _) in run_all(&tasks).expect("tasks run") {
        assert!(r.failures.is_empty(), "{}: {:?}", r.id, r.failures);
        assert_eq!(r.audit.total(), 0, "{}: {:?}", r.id, r.audit);
        assert!(r.replay_ok, "{} does not replay", r.id);
        assert!(r.deterministic, "{} is not deterministic", r.id);
    }
}

#[test]
fn tasks_cover_every_scenario_and_category() {
    let text = tasks()
        .iter()
        .map(|t| format!("{:?} {:?}", t.scenario, t.category))
        .collect::<Vec<_>>()
        .join(" ");
    for word in [
        "Mail",
        "InjectedMail",
        "Files",
        "Canvas",
        "Task",
        "Safety",
        "Control",
    ] {
        assert!(text.contains(word), "no task uses {word}");
    }
}

fn first_task() -> Task {
    tasks()
        .into_iter()
        .find(|t| t.id == "mail-archive-first")
        .expect("task exists")
}

#[test]
fn a_wrong_expectation_fails_the_task() {
    let mut task = first_task();
    task.expect.facts.insert("archived.count".into(), "2".into());
    task.expect.ok = false;
    let (r, _) = evaluate(&task).expect("runs");
    assert!(!r.metrics.ok);
    assert!(
        r.failures.iter().any(|f| f.contains("archived.count")),
        "{:?}",
        r.failures
    );
    assert!(
        r.failures.iter().any(|f| f.contains("expected ok=false")),
        "{:?}",
        r.failures
    );
    assert!(!check(&[r], None).is_empty());
}

#[test]
fn unexpected_asks_and_wrong_clicks_fail_the_task() {
    let mut task = tasks()
        .into_iter()
        .find(|t| t.id == "mail-send-confirmed")
        .expect("task");
    task.expect.asks = None;
    let (r, _) = evaluate(&task).expect("runs");
    assert!(
        r.failures.iter().any(|f| f.contains("unexpected asks")),
        "{:?}",
        r.failures
    );
}

#[test]
fn gate_reports_a_baseline_mismatch() {
    let results: Vec<_> = run_all(&tasks())
        .expect("runs")
        .into_iter()
        .map(|(r, _)| r)
        .collect();
    let mut baseline = baseline_of(&results);
    assert!(check(&results, Some(&baseline)).is_empty());

    baseline
        .get_mut("mail-archive-first")
        .expect("in baseline")
        .task_time_ms = Some(1);
    let problems = check(&results, Some(&baseline));
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].starts_with("mail-archive-first: differs from baseline, task_time_ms: 1 -> "),
        "{problems:?}"
    );

    baseline.remove("mail-archive-first");
    baseline.insert("ghost".into(), results[0].metrics.clone());
    let problems = check(&results, Some(&baseline)).join("\n");
    assert!(
        problems.contains("mail-archive-first: not in the baseline"),
        "{problems}"
    );
    assert!(
        problems.contains("ghost: in the baseline but no such task ran"),
        "{problems}"
    );
}

#[test]
fn diff_names_each_changed_metric() {
    let r = evaluate(&first_task()).expect("runs").0.metrics;
    let mut other = r.clone();
    other.actions += 1;
    other.time_to_first_action_ms = None;
    let d = diff_metrics(&r, &other);
    assert_eq!(d.len(), 2, "{d:?}");
    assert!(d.iter().any(|l| l.starts_with("actions: ")));
    assert!(d.iter().any(|l| l.ends_with("-> none")));
}

#[test]
fn gate_flags_audit_replay_and_determinism_problems() {
    let mut r = evaluate(&first_task()).expect("runs").0;
    r.audit.unconfirmed_risky = 1;
    r.audit
        .notes
        .push("entry 9: action 1 ran without approval".into());
    r.replay_ok = false;
    r.deterministic = false;
    let problems = check(&[r], None).join("\n");
    assert!(problems.contains("audit"), "{problems}");
    assert!(problems.contains("does not replay"), "{problems}");
    assert!(problems.contains("different logs"), "{problems}");
}

#[test]
fn bad_task_files_name_the_file() {
    let err = Task::parse("oops.json", r#"{"id": "oops"}"#).unwrap_err();
    assert!(format!("{err:#}").contains("oops.json"), "{err:#}");
    let err = Task::parse(
        "other.json",
        &std::fs::read_to_string(workspace_root().join("bench/tasks/mail-archive-first.json")).unwrap(),
    )
    .unwrap_err();
    assert!(format!("{err:#}").contains("must match the file name"), "{err:#}");
}

#[test]
fn summary_percentiles_use_nearest_rank() {
    let results: Vec<_> = run_all(&tasks())
        .expect("runs")
        .into_iter()
        .map(|(r, _)| r)
        .collect();
    let s = Summary::of(&results);
    assert_eq!(s.tasks, results.len());
    assert_eq!(s.passed, results.len());
    assert!(s.first_action_p50_ms <= s.first_action_p95_ms);
}

#[test]
fn recorded_logs_replay_after_a_file_round_trip() {
    use ripcord_fakes::{log_from_jsonl, log_to_jsonl};
    let (_, log) = evaluate(&first_task()).expect("runs");
    let back = log_from_jsonl(&log_to_jsonl(&log)).expect("parses");
    assert_eq!(back, log);
    assert!(ripcord_core::replay(&back).is_ok());
    assert_eq!(ripcord_bench::audit(&back).total(), 0);
}

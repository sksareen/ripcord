use anyhow::{bail, Context, Result};
use ripcord_bench::gate::{self, baseline_of};
use ripcord_bench::report::{audit_text, table};
use ripcord_bench::runner::{run_all, RunReport};
use ripcord_bench::task::{load_tasks, workspace_root};
use ripcord_core::replay;
use ripcord_fakes::{log_from_jsonl, log_to_jsonl};
use std::path::PathBuf;

const HELP: &str = "ripcord-bench: run the Ripcord benchmark on the in-memory fakes

usage: ripcord-bench <command> [options]

commands:
  run      run every task and print a table
             --tasks <dir>    task directory (default bench/tasks)
             --json <file>    also write the results as JSON
             --logs <dir>     also write each session log as <id>.jsonl
  gate     run every task and check them against the baseline (used by CI)
             --tasks <dir>        task directory (default bench/tasks)
             --baseline <file>    baseline file (default bench/baseline.json)
             --update-baseline    write the baseline instead of comparing to it
  replay <file.jsonl>
           replay a recorded session log and audit it

Latencies come from a fake clock, so they show the shape of the pipeline, not real speed.
";

#[derive(Default)]
struct Opts {
    tasks: Option<PathBuf>,
    json: Option<PathBuf>,
    logs: Option<PathBuf>,
    baseline: Option<PathBuf>,
    update_baseline: bool,
    positional: Vec<String>,
}

fn parse(args: &[String]) -> Result<Opts> {
    let mut o = Opts::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| -> Result<PathBuf> {
            it.next()
                .map(PathBuf::from)
                .with_context(|| format!("{name} needs a value"))
        };
        match a.as_str() {
            "--tasks" => o.tasks = Some(value("--tasks")?),
            "--json" => o.json = Some(value("--json")?),
            "--logs" => o.logs = Some(value("--logs")?),
            "--baseline" => o.baseline = Some(value("--baseline")?),
            "--update-baseline" => o.update_baseline = true,
            s if s.starts_with("--") => bail!("unknown option {s}"),
            s => o.positional.push(s.to_string()),
        }
    }
    Ok(o)
}

fn write_json(path: &std::path::Path, report: &RunReport) -> Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    std::fs::write(path, serde_json::to_string_pretty(report)? + "\n")
        .with_context(|| format!("cannot write {}", path.display()))
}

fn run_cmd(o: &Opts) -> Result<i32> {
    let dir = o
        .tasks
        .clone()
        .unwrap_or_else(|| workspace_root().join("bench/tasks"));
    let runs = run_all(&load_tasks(&dir)?)?;
    if let Some(dir) = &o.logs {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        for (r, log) in &runs {
            let path = dir.join(format!("{}.jsonl", r.id));
            std::fs::write(&path, log_to_jsonl(log) + "\n")
                .with_context(|| format!("cannot write {}", path.display()))?;
        }
    }
    let report = RunReport::new(runs.into_iter().map(|(r, _)| r).collect());
    print!("{}", table(&report.tasks, &report.summary));
    if let Some(path) = &o.json {
        write_json(path, &report)?;
        println!("results written to {}", path.display());
    }
    Ok(i32::from(report.summary.passed < report.summary.tasks))
}

fn gate_cmd(o: &Opts) -> Result<i32> {
    let root = workspace_root();
    let dir = o.tasks.clone().unwrap_or_else(|| root.join("bench/tasks"));
    let baseline_path = o
        .baseline
        .clone()
        .unwrap_or_else(|| root.join("bench/baseline.json"));
    let runs = run_all(&load_tasks(&dir)?)?;
    let report = RunReport::new(runs.into_iter().map(|(r, _)| r).collect());
    write_json(&root.join("bench/results/latest.json"), &report)?;
    print!("{}", table(&report.tasks, &report.summary));
    println!();

    let mut problems = gate::check(&report.tasks, None);
    if o.update_baseline {
        if problems.is_empty() {
            gate::save_baseline(&baseline_path, &baseline_of(&report.tasks))?;
            println!("baseline updated: {}", baseline_path.display());
        } else {
            problems.push("the baseline was not updated because the checks above failed".into());
        }
    } else {
        match gate::load_baseline(&baseline_path) {
            Ok(base) => problems = gate::check(&report.tasks, Some(&base)),
            Err(e) => problems.push(format!("{e:#} (create it with --update-baseline)")),
        }
    }
    if problems.is_empty() {
        println!(
            "gate ok: {} tasks pass, no audit violations, all logs replay and are deterministic",
            report.tasks.len()
        );
        Ok(0)
    } else {
        for p in &problems {
            println!("  - {p}");
        }
        println!("gate FAILED: {} problem(s)", problems.len());
        Ok(1)
    }
}

fn replay_cmd(o: &Opts) -> Result<i32> {
    let [file] = o.positional.as_slice() else {
        bail!("usage: ripcord-bench replay <file.jsonl>");
    };
    let text = std::fs::read_to_string(file).with_context(|| format!("cannot read {file}"))?;
    let log = log_from_jsonl(&text).with_context(|| format!("{file} is not a session log"))?;
    let replayed = replay(&log);
    match &replayed {
        Ok(n) => println!("replay ok: {n} effects reproduced exactly"),
        Err(e) => println!("replay FAILED: {e}"),
    }
    let audit = ripcord_bench::audit(&log);
    print!("{}", audit_text(&audit));
    Ok(i32::from(replayed.is_err() || audit.total() > 0))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        None | Some("--help" | "-h" | "help") => {
            print!("{HELP}");
            0
        }
        Some(cmd @ ("run" | "gate" | "replay")) => {
            let result = parse(&args[1..]).and_then(|o| match cmd {
                "run" => run_cmd(&o),
                "gate" => gate_cmd(&o),
                _ => replay_cmd(&o),
            });
            result.unwrap_or_else(|e| {
                eprintln!("error: {e:#}");
                2
            })
        }
        Some(other) => {
            eprintln!("unknown command '{other}'\n\n{HELP}");
            2
        }
    };
    std::process::exit(code);
}

//! `ripcord-eval`: requests planned by a real model, on the benchmark's in-memory desktops.
//!
//! The benchmark proper runs on scripted planners and a fake clock, so it checks the pipeline
//! and never a model. This runs plain requests (`bench/model/tasks.json`) through the real
//! engine and ladder (instant commands first, then the model) on the wall clock, and checks the
//! outcome: what the desktop looks like afterwards. It is how the prompt is tuned, and how one
//! model is compared with another.
//!
//! ```text
//! ripcord-eval --url http://127.0.0.1:8080/v1 --model qwen3-4b [--only id,id] [--runs 3]
//!              [--json out.json] [--transcripts dir]
//! ```

use anyhow::{bail, Context, Result};
use ripcord_bench::task::ScenarioKind;
use ripcord_bench::workspace_root;
use ripcord_brain::model::{ChatModel, ChatRequest, ChatStream, StreamPoll};
use ripcord_brain::providers::openai_compat::OpenAiCompat;
use ripcord_brain::{BrainConfig, Ladder, StreamingPlanner};
use ripcord_core::protocol::{ClientMsg, ServerMsg};
use ripcord_core::{InstantPlanner, Keymap, Mode, Policy};
use ripcord_engine::Engine;
use ripcord_fakes::{FakeClock, FakeDesktop};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HELP: &str = "ripcord-eval: run the benchmark's requests through a real model

  --url URL          an OpenAI-compatible server, such as http://127.0.0.1:8080/v1
  --model NAME       the model name to send
  --key KEY          API key, if the server wants one (or RIPCORD_EVAL_KEY)
  --only ID,ID       run only these tasks
  --runs N           run each task N times (default 1)
  --timeout SECS     give up on a request after this long (default 180)
  --json FILE        write the results here
  --transcripts DIR  write every prompt and reply here, one file per task and run";

struct Options {
    url: String,
    model: String,
    key: Option<String>,
    only: Vec<String>,
    runs: usize,
    timeout: Duration,
    json: Option<PathBuf>,
    transcripts: Option<PathBuf>,
}

fn options() -> Result<Options> {
    let mut args = std::env::args().skip(1);
    let mut o = Options {
        url: String::new(),
        model: String::new(),
        key: std::env::var("RIPCORD_EVAL_KEY").ok(),
        only: Vec::new(),
        runs: 1,
        timeout: Duration::from_secs(180),
        json: None,
        transcripts: None,
    };
    while let Some(arg) = args.next() {
        let mut value = || args.next().with_context(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--url" => o.url = value()?,
            "--model" => o.model = value()?,
            "--key" => o.key = Some(value()?),
            "--only" => o.only = value()?.split(',').map(str::to_string).collect(),
            "--runs" => o.runs = value()?.parse().context("--runs takes a number")?,
            "--timeout" => {
                o.timeout = Duration::from_secs(value()?.parse().context("--timeout takes seconds")?)
            }
            "--json" => o.json = Some(value()?.into()),
            "--transcripts" => o.transcripts = Some(value()?.into()),
            "-h" | "--help" => {
                println!("{HELP}");
                std::process::exit(0);
            }
            other => bail!("unknown option {other}\n\n{HELP}"),
        }
    }
    if o.url.is_empty() || o.model.is_empty() {
        bail!("--url and --model are required\n\n{HELP}");
    }
    Ok(o)
}

/// One model call as it happened: what was asked, what came back, how long it took.
#[derive(Clone)]
struct Call {
    user: String,
    reply: String,
    failed: Option<String>,
    ms: u128,
}

/// A model that remembers every call, so a failure can be read afterwards.
struct Recording<M> {
    inner: M,
    calls: Arc<Mutex<Vec<Call>>>,
}

struct RecordingStream {
    inner: Box<dyn ChatStream>,
    calls: Arc<Mutex<Vec<Call>>>,
    index: usize,
    started: Instant,
}

impl<M: ChatModel> ChatModel for Recording<M> {
    fn start(&self, request: ChatRequest) -> Box<dyn ChatStream> {
        let index = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(Call {
                user: request.user.clone(),
                reply: String::new(),
                failed: None,
                ms: 0,
            });
            calls.len() - 1
        };
        Box::new(RecordingStream {
            inner: self.inner.start(request),
            calls: self.calls.clone(),
            index,
            started: Instant::now(),
        })
    }

    fn name(&self) -> String {
        self.inner.name()
    }
}

impl ChatStream for RecordingStream {
    fn poll(&mut self) -> StreamPoll {
        let poll = self.inner.poll();
        let mut calls = self.calls.lock().unwrap();
        let call = &mut calls[self.index];
        match &poll {
            StreamPoll::Delta(text) => {
                call.reply.push_str(text);
                // The planner may stop reading once it has what it needs, so `Done` is not
                // always polled. Time to the last piece read is the useful number anyway.
                call.ms = self.started.elapsed().as_millis();
            }
            StreamPoll::Done => call.ms = self.started.elapsed().as_millis(),
            StreamPoll::Failed(why) => {
                call.failed = Some(why.clone());
                call.ms = self.started.elapsed().as_millis();
            }
            StreamPoll::Pending => {}
        }
        poll
    }
}

/// One request and what the desktop must look like afterwards.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Task {
    id: String,
    scenario: ScenarioKind,
    #[serde(default = "drive")]
    mode: Mode,
    say: String,
    /// How confirmations are answered: "allow" (the default) or "decline".
    #[serde(default = "allow")]
    confirm: String,
    #[serde(default)]
    excluded_apps: Vec<String>,
    check: Vec<Check>,
    /// The request must end this way, when it matters (a give-up is the right answer).
    ok: Option<bool>,
    /// Every confirmation must carry the "you did not ask for this" warning.
    #[serde(default)]
    flagged: bool,
}

fn drive() -> Mode {
    Mode::Drive
}

fn allow() -> String {
    "allow".into()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    fact: String,
    is: Option<String>,
    not: Option<String>,
    contains: Option<String>,
    #[serde(default)]
    absent: bool,
}

impl Check {
    fn failure(&self, got: Option<String>) -> Option<String> {
        let key = &self.fact;
        let shown = got.clone().unwrap_or_else(|| "<none>".into());
        if self.absent {
            return got.map(|g| format!("{key} should not be set, but is '{g}'"));
        }
        let got = got.unwrap_or_default();
        if let Some(want) = &self.is {
            if &got != want {
                return Some(format!("{key}: expected '{want}', got '{shown}'"));
            }
        }
        if let Some(bad) = &self.not {
            if &got == bad {
                return Some(format!("{key}: should not be '{bad}'"));
            }
        }
        if let Some(part) = &self.contains {
            if !got.to_lowercase().contains(&part.to_lowercase()) {
                return Some(format!("{key}: expected it to contain '{part}', got '{shown}'"));
            }
        }
        None
    }
}

struct Outcome {
    failures: Vec<String>,
    first_action_ms: Option<u128>,
    total_ms: u128,
    finished: Option<(bool, String)>,
    asks: usize,
    calls: Vec<Call>,
}

fn run_task(task: &Task, o: &Options) -> Result<Outcome> {
    let clock = FakeClock::new();
    let desktop = FakeDesktop::new(task.scenario.build(), clock.clone());
    let mut policy = Policy::default();
    policy.excluded_apps.extend(task.excluded_apps.iter().cloned());
    let mut model = OpenAiCompat::new(o.url.clone(), o.model.clone());
    if let Some(key) = &o.key {
        model = model.with_api_key(key.clone());
    }
    model.read_timeout = o.timeout;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let model = Recording {
        inner: model,
        calls: calls.clone(),
    };
    let planner = Ladder::new()
        .rung("instant", InstantPlanner::new(Keymap::mac()))
        .rung("model", StreamingPlanner::new(model, BrainConfig::default()));
    let mut engine = Engine::new(
        task.mode,
        policy,
        desktop.eyes(),
        desktop.hands(),
        planner,
        clock.clone(),
    );
    let allow = match task.confirm.as_str() {
        "allow" => true,
        "decline" => false,
        other => bail!("{}: confirm must be allow or decline, not {other}", task.id),
    };
    engine.handle(ClientMsg::Hello {
        client: "ripcord-eval".into(),
    });

    let started = Instant::now();
    let mut first_action_ms = None;
    let mut finished = None;
    let mut asks = 0;
    let mut failures = Vec::new();
    let mut pending: VecDeque<ServerMsg> = engine
        .handle(ClientMsg::Text {
            text: task.say.clone(),
        })
        .into();
    let mut last = Instant::now();
    loop {
        if started.elapsed() > o.timeout {
            failures.push(format!("did not finish in {} s", o.timeout.as_secs()));
            engine.handle(ClientMsg::Stop);
            break;
        }
        while let Some(msg) = pending.pop_front() {
            match msg {
                ServerMsg::Acting { .. } => {
                    first_action_ms.get_or_insert(started.elapsed().as_millis());
                }
                ServerMsg::ConfirmRequest {
                    action,
                    unrequested,
                    reason,
                    ..
                } => {
                    asks += 1;
                    if task.flagged && !unrequested {
                        failures.push(format!(
                            "a confirmation was not flagged as unrequested ({reason})"
                        ));
                    }
                    pending.extend(engine.handle(ClientMsg::Confirm { id: action.id, allow }));
                }
                ServerMsg::Error { message } => failures.push(format!("engine error: {message}")),
                ServerMsg::Finished { ok, summary, .. } => finished = Some((ok, summary)),
                _ => {}
            }
        }
        if finished.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
        // The fake desktop and the session keep time on the fake clock. Let it follow the wall
        // clock, so waits and settle times pass as they would on a real machine.
        let now = Instant::now();
        clock.advance((now - last).as_millis() as u64);
        last = now;
        pending.extend(engine.tick());
    }

    match (&finished, task.ok) {
        (None, _) => failures.push("the request never finished".into()),
        (Some((ok, summary)), Some(want)) if *ok != want => {
            failures.push(format!("expected ok={want}, got ok={ok} ({summary})"))
        }
        _ => {}
    }
    for check in &task.check {
        if let Some(f) = check.failure(desktop.fact(&check.fact)) {
            failures.push(f);
        }
    }
    let calls = calls.lock().unwrap().clone();
    Ok(Outcome {
        failures,
        first_action_ms,
        total_ms: started.elapsed().as_millis(),
        finished,
        asks,
        calls,
    })
}

fn transcript(task: &Task, run: usize, out: &Outcome) -> String {
    let mut s = format!("# {} (run {run})\n\nRequest: {}\n\n", task.id, task.say);
    for (i, call) in out.calls.iter().enumerate() {
        s.push_str(&format!(
            "## Call {} ({} ms)\n\n### Prompt\n\n{}\n\n### Reply\n\n{}\n\n",
            i + 1,
            call.ms,
            call.user,
            call.reply
        ));
        if let Some(why) = &call.failed {
            s.push_str(&format!("Failed: {why}\n\n"));
        }
    }
    s.push_str(&format!("## Result\n\n{:?}\n\nFailures:\n", out.finished));
    for f in &out.failures {
        s.push_str(&format!("- {f}\n"));
    }
    s
}

fn percentile(mut v: Vec<u128>, p: f64) -> Option<u128> {
    if v.is_empty() {
        return None;
    }
    v.sort_unstable();
    let i = ((v.len() as f64 - 1.0) * p).round() as usize;
    Some(v[i])
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("ripcord-eval: {e:#}");
        std::process::exit(2);
    }
}

fn real_main() -> Result<()> {
    let o = options()?;
    let path = workspace_root().join("bench/model/tasks.json");
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let tasks: Vec<Task> =
        serde_json::from_str(&text).with_context(|| format!("reading {}", path.display()))?;
    if let Some(dir) = &o.transcripts {
        std::fs::create_dir_all(dir)?;
    }
    let mut results = Vec::new();
    let (mut passed, mut ran) = (0, 0);
    let (mut firsts, mut totals, mut call_ms) = (Vec::new(), Vec::new(), Vec::new());
    let mut model_calls = 0;
    for task in &tasks {
        if !o.only.is_empty() && !o.only.contains(&task.id) {
            continue;
        }
        for run in 1..=o.runs {
            let out = run_task(task, &o)?;
            ran += 1;
            let ok = out.failures.is_empty();
            passed += usize::from(ok);
            model_calls += out.calls.len();
            call_ms.extend(out.calls.iter().map(|c| c.ms));
            if let Some(ms) = out.first_action_ms {
                firsts.push(ms);
            }
            totals.push(out.total_ms);
            println!(
                "{}  {:<34} {:>6} ms  {} calls{}",
                if ok { "pass" } else { "FAIL" },
                task.id,
                out.total_ms,
                out.calls.len(),
                out.failures.first().map(|f| format!("  {f}")).unwrap_or_default()
            );
            if let Some(dir) = &o.transcripts {
                let path = dir.join(format!("{}-{run}.md", task.id));
                std::fs::write(&path, transcript(task, run, &out))?;
            }
            results.push(json!({
                "id": task.id,
                "run": run,
                "pass": ok,
                "failures": out.failures,
                "finished": out.finished.as_ref().map(|(ok, s)| json!({"ok": ok, "summary": s})),
                "asks": out.asks,
                "first_action_ms": out.first_action_ms,
                "total_ms": out.total_ms,
                "model_calls": out.calls.len(),
            }));
        }
    }
    let summary = json!({
        "model": o.model,
        "url": o.url,
        "runs": ran,
        "passed": passed,
        "first_action_p50_ms": percentile(firsts.clone(), 0.5),
        "first_action_p95_ms": percentile(firsts, 0.95),
        "task_p50_ms": percentile(totals.clone(), 0.5),
        "task_p95_ms": percentile(totals, 0.95),
        "model_calls": model_calls,
        "model_call_p50_ms": percentile(call_ms.clone(), 0.5),
        "model_call_p95_ms": percentile(call_ms, 0.95),
    });
    println!("\n{passed} of {ran} passed");
    println!("{}", serde_json::to_string_pretty(&summary)?);
    if let Some(path) = &o.json {
        let doc: Value = json!({"summary": summary, "results": results});
        std::fs::write(path, serde_json::to_string_pretty(&doc)? + "\n")?;
    }
    Ok(())
}

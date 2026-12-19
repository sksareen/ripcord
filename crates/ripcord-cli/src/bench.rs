//! `ripcord bench-senses`: measure the phase 1 gate on this Mac and write the numbers down.
//!
//! Safety rules this file keeps:
//! - It acts only in windows it opened itself: a scratch text file in TextEdit, Calculator, and a
//!   Finder window on the sandbox folder. Before acting it checks the window title.
//! - Other apps are only counted. Their labels and values are never printed or written.
//! - Drive mode (which moves the pointer) runs only with `--drive`, only when the user has been
//!   idle, and stops the moment the watcher sees real input.

use ripcord_core::instant::{self, Instant as Parsed};
use ripcord_core::{
    Action, ActionId, Button, Clock, Confirmer, Driver, Element, Event, Eyes, Hands, InstantPlanner, Keymap,
    Mode, Outcome, PlannedAction, Policy, Rect, RiskClass, Role, Session, Source, Target, UiSnapshot,
    UtteranceId,
};
use ripcord_mac::ax::{Limits, MacEyes};
use ripcord_mac::input::{self, MacHands};
use ripcord_mac::watch::{probe, Watcher};
use ripcord_mac::{apps, perm};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SCRATCH: &str = "ripcord-scratch.txt";
const TEXTEDIT: &str = "com.apple.TextEdit";
const CALCULATOR: &str = "com.apple.calculator";
const FINDER: &str = "com.apple.finder";

fn ms(d: Duration) -> f64 {
    (d.as_secs_f64() * 1_000_000.0).round() / 1000.0
}

/// p50, p95 and worst of a set of durations, in milliseconds.
fn stats(samples: &[Duration]) -> Value {
    if samples.is_empty() {
        return json!({"n": 0});
    }
    let mut v: Vec<f64> = samples.iter().map(|d| ms(*d)).collect();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    json!({"n": v.len(), "p50_ms": at(0.5), "p95_ms": at(0.95), "worst_ms": v[v.len() - 1], "best_ms": v[0]})
}

fn sandbox() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("coding/oss/ripcord-sandbox")
}

fn open(args: &[&str]) {
    let _ = Command::new("/usr/bin/open").args(args).status();
}

fn wait_until(timeout: Duration, mut done: impl FnMut() -> bool) -> Option<Duration> {
    let start = Instant::now();
    loop {
        if done() {
            return Some(start.elapsed());
        }
        if start.elapsed() > timeout {
            return None;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn patient_eyes() -> MacEyes {
    MacEyes::with_limits(BTreeSet::new(), Limits::patient())
}

fn title(snapshot: &UiSnapshot) -> &str {
    snapshot
        .elements
        .first()
        .filter(|e| e.role == Role::Window)
        .map(|e| e.label.as_str())
        .unwrap_or("")
}

/// A test app: started if needed, and remembered so that only what we started is quit.
struct TestApp {
    pid: i32,
    ours: bool,
}

fn start(bundle: &str, open_args: &[&str]) -> Result<TestApp, String> {
    let ours = apps::running(bundle).is_empty();
    open(open_args);
    let mut pid = None;
    wait_until(Duration::from_secs(8), || {
        pid = apps::running(bundle).into_iter().next();
        pid.is_some()
    });
    pid.map(|pid| TestApp { pid, ours })
        .ok_or_else(|| format!("{bundle} did not start"))
}

/// Wait for the app's focused window to carry the expected title. Refuses to go on otherwise:
/// the tests must never act in a window they did not open.
fn own_window(eyes: &mut MacEyes, app: &TestApp, expect: &str) -> Result<UiSnapshot, String> {
    let mut last = UiSnapshot::default();
    let found = wait_until(Duration::from_secs(8), || {
        last = eyes.snapshot_pid(app.pid);
        title(&last).contains(expect)
    });
    match found {
        Some(_) => Ok(last),
        None => Err(format!(
            "the window in front of that app is not the test's own (\"{expect}\"), so nothing was done there"
        )),
    }
}

fn find<'a>(snapshot: &'a UiSnapshot, role: Option<Role>, label: &str) -> Option<&'a Element> {
    snapshot
        .elements
        .iter()
        .find(|e| role.as_ref().is_none_or(|r| &e.role == r) && e.label == label)
}

fn element_target(e: &Element) -> Target {
    Target::Element {
        id: e.id,
        fingerprint: e.fingerprint(),
    }
}

struct Acts {
    hands: MacHands,
    next: u64,
    rows: Vec<Value>,
}

impl Acts {
    /// Perform one action and time the call.
    fn perform(&mut self, action: Action, mode: Mode) -> (Outcome, Duration) {
        self.next += 1;
        let planned = PlannedAction {
            id: ActionId(self.next),
            utterance: UtteranceId(0),
            action,
            seen_rev: 0,
            why: None,
        };
        let start = Instant::now();
        let outcome = self.hands.perform(&planned, mode);
        (outcome, start.elapsed())
    }

    /// Perform, then wait for the effect to show, and record all of it.
    fn check(
        &mut self,
        app: &str,
        what: &str,
        action: Action,
        mode: Mode,
        effect: impl FnMut() -> bool,
    ) -> bool {
        let (outcome, took) = self.perform(action, mode);
        let seen = if outcome.succeeded() {
            wait_until(Duration::from_millis(1500), effect)
        } else {
            None
        };
        let reason = match &outcome {
            Outcome::Failed { reason } => Some(reason.clone()),
            _ => None,
        };
        println!(
            "  {app:<10} {:<10} {what:<34} {}",
            format!("{mode:?}").to_lowercase(),
            match (&reason, seen) {
                (Some(r), _) => format!("FAILED: {r}"),
                (None, Some(d)) => format!(
                    "ok, call {:.1} ms, effect seen after {:.0} ms",
                    ms(took),
                    ms(d + took)
                ),
                (None, None) => "call returned ok but the effect was NOT seen".into(),
            }
        );
        self.rows.push(json!({
            "app": app, "mode": format!("{mode:?}").to_lowercase(), "action": what,
            "call_ok": outcome.succeeded(), "call_ms": ms(took), "failure": reason,
            "effect_verified": seen.is_some(),
            "effect_seen_after_ms": seen.map(|d| ms(d + took)),
        }));
        seen.is_some()
    }
}

fn click(e: &Element) -> Action {
    Action::Click {
        target: element_target(e),
        button: Button::Left,
        count: 1,
    }
}

fn key(chord: &str) -> Action {
    Action::Key { chord: chord.into() }
}

fn typed(text: &str) -> Action {
    Action::TypeText { text: text.into() }
}

// ---------------------------------------------------------------------------------------------

fn bench_grammar() -> Value {
    let elements: Vec<Element> = (0..500)
        .map(|i| Element {
            id: ripcord_core::ElementId(i),
            role: if i % 3 == 0 { Role::Button } else { Role::Row },
            label: format!("Item number {i}"),
            value: None,
            bounds: Rect::new((i % 10) as f64 * 90.0, (i / 10) as f64 * 26.0, 80.0, 24.0),
            enabled: true,
            focused: false,
            app: "com.example.big".into(),
        })
        .collect();
    let ui = UiSnapshot {
        rev: 1,
        focused_app: None,
        elements,
    };
    let keys = Keymap::mac();
    let mut out = serde_json::Map::new();
    for text in [
        "scroll down",
        "click 250",
        "click item number 499",
        "please type hello world",
        "summarize this page",
    ] {
        let mut samples = Vec::with_capacity(2000);
        let mut instant = false;
        for _ in 0..2000 {
            let start = Instant::now();
            let parsed = instant::parse(text, &ui, &keys);
            samples.push(start.elapsed());
            instant = !matches!(parsed, Parsed::NotInstant { .. });
        }
        let mut s = stats(&samples);
        s["instant"] = json!(instant);
        out.insert(text.to_string(), s);
    }
    json!({"what": "grammar only, text to action, against a 500-element screen", "commands": out})
}

fn bench_freeze() -> Result<Value, String> {
    ripcord_mac::interactive_thread();
    let halt = Arc::new(AtomicBool::new(false));
    let watcher = Watcher::start(vec![halt.clone()])?;
    let mut session = Session::new(Mode::Drive, Policy::default());
    let ui = UiSnapshot::default();
    session.handle(
        0,
        Event::Heard {
            id: UtteranceId(1),
            text: "a long task".into(),
            is_final: true,
            source: Source::Text,
        },
        &ui,
    );
    std::thread::sleep(Duration::from_millis(100));
    let (mut end_to_end, mut tap_delay, mut handle) = (Vec::new(), Vec::new(), Vec::new());
    let (mut to_halt, mut stamp_to_halt, mut unstamped) = (Vec::new(), Vec::new(), 0);
    let mut lost = 0;
    for _ in 0..100 {
        if session.is_frozen() {
            session.handle(0, Event::Resume, &ui);
        }
        watcher.clear();
        halt.store(false, Ordering::SeqCst);
        let posted = Instant::now();
        probe::post_untagged_pointer_event()?;
        let Ok(event) = watcher.events().recv_timeout(Duration::from_millis(500)) else {
            lost += 1;
            continue;
        };
        let before = Instant::now();
        session.handle(0, Event::PhysicalInput, &ui);
        let frozen = Instant::now();
        if !session.is_frozen() {
            return Err("the session did not freeze on physical input".into());
        }
        // If the user's own input arrived first, `seen_at` can precede our post. Count from the
        // event either way: it is still untagged input being turned into a freeze.
        end_to_end.push(frozen.saturating_duration_since(posted.min(event.seen_at)));
        if !halt.load(Ordering::SeqCst) {
            return Err("the watcher did not raise the halt flag".into());
        }
        to_halt.push(
            event
                .halted_at
                .saturating_duration_since(posted.min(event.seen_at)),
        );
        match event.delay {
            Some(d) => {
                tap_delay.push(d);
                stamp_to_halt.push(d + event.halted_at.saturating_duration_since(event.seen_at));
            }
            None => unstamped += 1,
        }
        handle.push(frozen - before);
        std::thread::sleep(Duration::from_millis(15));
    }
    let worst = end_to_end.iter().max().copied().unwrap_or_default();
    let worst_halt = stamp_to_halt.iter().max().copied().unwrap_or_default();
    let complete = lost == 0 && end_to_end.len() == 100;
    Ok(json!({
        "what": "untagged synthetic pointer event posted, to the hands halted and to the session frozen",
        "gate": "The hands stop when the halt flag is raised: every post checks it first. A real mouse or keyboard event is stamped by the system when it arrives, so the gate is event_timestamp_to_halt, per trial. post_to_halt also counts the bench building and posting its event, and post_to_frozen also needs a sleeping thread to wake; both are reported beside it.",
        "event_timestamp_to_halt": stats(&stamp_to_halt),
        "halt_trials_over_target": stamp_to_halt.iter().filter(|d| ms(**d) >= 20.0).count(),
        "unstamped_events": unstamped,
        "post_to_halt": stats(&to_halt),
        "post_to_halt_over_target": to_halt.iter().filter(|d| ms(**d) >= 20.0).count(),
        "proxy": "The events are posted by software at the HID tap, not by a real mouse or keyboard. Hardware adds its own path (USB or Bluetooth, the driver) before this point, which this does not measure.",
        "trials": 100, "lost": lost,
        "post_to_frozen": stats(&end_to_end),
        "event_timestamp_to_callback": stats(&tap_delay),
        "session_handle_only": stats(&handle),
        "target_ms": 20.0,
        "trials_over_target": end_to_end.iter().filter(|d| ms(**d) >= 20.0).count(),
        "user_idle_seconds_at_end": input::seconds_since_user_input(),
        "pass": complete && unstamped == 0 && ms(worst_halt) < 20.0,
        "session_frozen_pass": complete && ms(worst) < 20.0,
        "tagged_events_ignored_check": watcher.synthetic_seen(),
    }))
}

/// A page of our own for Safari and an image of our own for Preview, so those apps have a window
/// to read without opening anything of the user's.
fn write_fixtures() -> std::io::Result<()> {
    let dir = sandbox();
    std::fs::create_dir_all(&dir)?;
    let mut page =
        String::from("<!doctype html><title>Ripcord test page</title><h1>Ripcord test page</h1><form>");
    for i in 0..20 {
        page.push_str(&format!(
            "<label>Field {i} <input name=f{i}></label><button type=button>Button {i}</button><br>"
        ));
    }
    page.push_str("</form>");
    for i in 0..100 {
        page.push_str(&format!(
            "<p><a href=\"#l{i}\">Link {i}</a> Some text for paragraph {i}.</p>"
        ));
    }
    std::fs::write(dir.join("test-page.html"), page)?;
    const PNG: [u8; 67] = [
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0x0D, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0,
        0, 0, 1, 8, 6, 0, 0, 0, 0x1F, 0x15, 0xC4, 0x89, 0, 0, 0, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C,
        0x63, 0, 1, 0, 0, 5, 0, 1, 0x0D, 0x0A, 0x2D, 0xB4, 0, 0, 0, 0, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42,
        0x60, 0x82,
    ];
    std::fs::write(dir.join("test-image.png"), PNG)?;
    for name in ["alpha.txt", "bravo.txt", "charlie.txt"] {
        std::fs::write(dir.join(name), "ripcord test file\n")?;
    }
    for i in 1..=60 {
        std::fs::write(dir.join(format!("filler-{i:02}.txt")), "")?;
    }
    std::fs::write(dir.join(SCRATCH), "")
}

fn bench_snapshots(started: &mut Vec<(String, i32)>) -> Value {
    let dir = sandbox();
    let page = dir.join("test-page.html").display().to_string();
    let image = dir.join("test-image.png").display().to_string();
    let scratch = dir.join(SCRATCH).display().to_string();
    let folder = dir.display().to_string();
    // (name, bundle id, what to open when the app is not running yet)
    let list: Vec<(&str, &str, Vec<String>)> = vec![
        ("Finder", FINDER, vec![folder]),
        ("Safari", "com.apple.Safari", vec![page]),
        ("TextEdit", TEXTEDIT, vec![scratch]),
        ("Calculator", CALCULATOR, vec![]),
        ("System Settings", "com.apple.systempreferences", vec![]),
        ("Notes", "com.apple.Notes", vec![]),
        ("Terminal", "com.apple.Terminal", vec![]),
        ("Preview", "com.apple.Preview", vec![image]),
        ("Calendar", "com.apple.iCal", vec![]),
        ("Music", "com.apple.Music", vec![]),
    ];
    let mut rows = Vec::new();
    for (name, bundle, extra) in list {
        let was_running = !apps::running(bundle).is_empty();
        if !was_running || bundle == FINDER || bundle == TEXTEDIT {
            let mut args: Vec<&str> = vec!["-g", "-b", bundle];
            args.extend(extra.iter().map(String::as_str));
            open(&args);
        }
        let mut pid = None;
        wait_until(Duration::from_secs(8), || {
            pid = apps::running(bundle).into_iter().next();
            pid.is_some()
        });
        let Some(pid) = pid else {
            println!("  {name:<16} did not start, skipped");
            rows.push(json!({"app": name, "skipped": "did not start"}));
            continue;
        };
        if !was_running {
            started.push((bundle.to_string(), pid));
        }
        // A fresh pair of eyes per app, so the first read is a cold one, as after a launch.
        let mut bounded = MacEyes::new(BTreeSet::new());
        let mut full = patient_eyes();
        let ready = wait_until(Duration::from_secs(8), || {
            full.snapshot_pid(pid);
            full.report().kept > 0
        });
        if ready.is_none() {
            println!("  {name:<16} has no window to read, skipped");
            rows.push(json!({"app": name, "skipped": "no window", "was_running": was_running}));
            continue;
        }
        bounded.snapshot_pid(pid);
        let cold = bounded.report().clone();
        let mut bounded_times = Vec::new();
        let mut bounded_report = cold.clone();
        for _ in 0..5 {
            bounded.snapshot_pid(pid);
            bounded_report = bounded.report().clone();
            bounded_times.push(bounded_report.elapsed);
        }
        let mut full_times = Vec::new();
        let mut full_report = full.report().clone();
        for _ in 0..3 {
            full.snapshot_pid(pid);
            full_report = full.report().clone();
            full_times.push(full_report.elapsed);
        }
        println!(
            "  {name:<16} 30 ms budget: {:>4} kept of {:>5} looked at, p50 {:>5.1} ms{} | whole window: {:>5} kept of {:>5}, p50 {:>6.1} ms{}",
            bounded_report.kept,
            bounded_report.visited,
            stats(&bounded_times)["p50_ms"].as_f64().unwrap_or(0.0),
            if bounded_report.truncated.is_some() { " (cut short)" } else { "" },
            full_report.kept,
            full_report.visited,
            stats(&full_times)["p50_ms"].as_f64().unwrap_or(0.0),
            if full_report.truncated.is_some() { " (cut short)" } else { "" },
        );
        // Counts and role names only. No labels, no values.
        rows.push(json!({
            "app": name, "bundle_id": bundle, "was_running": was_running,
            "first_read_in_process_ms": ms(cold.elapsed),
            "first_read_window_lookup_ms": ms(cold.window_lookup),
            "bounded": {
                "limits": "default: 30 ms walk budget",
                "time": stats(&bounded_times), "window_lookup_ms": ms(bounded_report.window_lookup),
                "elements_kept": bounded_report.kept, "elements_visited": bounded_report.visited,
                "cut_short": bounded_report.truncated,
            },
            "whole_window": {
                "limits": "patient: 1500 ms walk budget",
                "time": stats(&full_times),
                "elements_kept": full_report.kept, "elements_visited": full_report.visited,
                "cut_short": full_report.truncated, "roles": full_report.roles,
            },
        }));
    }
    json!({"what": "focused window of each app, read only, counts and role names only", "apps": rows})
}

struct Zero(Instant);
impl Clock for Zero {
    fn now_ms(&self) -> u64 {
        self.0.elapsed().as_millis() as u64
    }
}

struct Never;
impl Confirmer for Never {
    fn ask(&mut self, _: &PlannedAction, _: RiskClass, _: bool, _: &str) -> bool {
        false
    }
}

struct Timed {
    inner: MacHands,
    times: Rc<RefCell<Vec<(Instant, Instant, bool)>>>,
}
impl Hands for Timed {
    fn perform(&mut self, action: &PlannedAction, mode: Mode) -> Outcome {
        let start = Instant::now();
        let outcome = self.inner.perform(action, mode);
        self.times
            .borrow_mut()
            .push((start, Instant::now(), outcome.succeeded()));
        outcome
    }
}

/// The whole instant path: text in, grammar, session, gate, real eyes, real hands.
fn bench_instant(app: &str, pid: i32, mode: Mode, commands: &[&str], trials: usize) -> Value {
    let mut eyes = MacEyes::with_limits(
        BTreeSet::new(),
        Limits {
            time_budget: Duration::from_millis(250),
            ..Limits::default()
        },
    );
    eyes.pin(Some(pid));
    eyes.snapshot(); // The engine is long-running: the first, cold read is not part of a command.
    let times = Rc::new(RefCell::new(Vec::new()));
    let hands = Timed {
        inner: MacHands::new(eyes.live()),
        times: times.clone(),
    };
    let mut driver = Driver::new(
        Session::new(mode, Policy::default()),
        eyes,
        hands,
        InstantPlanner::new(Keymap::mac()),
        Never,
        Zero(Instant::now()),
    );
    let (mut issued, mut done, mut finished) = (Vec::new(), Vec::new(), Vec::new());
    let mut failed = 0;
    for i in 0..trials {
        // Longer than the snapshot reuse window, so every command starts with a real screen read.
        std::thread::sleep(Duration::from_millis(70));
        times.borrow_mut().clear();
        let text = commands[i % commands.len()];
        let start = Instant::now();
        driver.feed(instant::event_for(
            UtteranceId(i as u64 + 1),
            text,
            true,
            Source::Text,
        ));
        let end = Instant::now();
        match times.borrow().first() {
            Some((a, b, true)) => {
                issued.push(*a - start);
                done.push(*b - start);
                finished.push(end - start);
            }
            _ => failed += 1,
        }
    }
    let worst = done.iter().max().copied().unwrap_or_default();
    println!(
        "  {app:<10} {:<10} n={} issued p50 {:.1} ms, done p50 {:.1} ms, worst {:.1} ms, failed {failed}",
        format!("{mode:?}").to_lowercase(),
        done.len(),
        stats(&issued)["p50_ms"].as_f64().unwrap_or(0.0),
        stats(&done)["p50_ms"].as_f64().unwrap_or(0.0),
        ms(worst),
    );
    json!({
        "app": app, "mode": format!("{mode:?}").to_lowercase(), "commands": commands, "trials": trials,
        "failed": failed,
        "text_in_to_action_issued": stats(&issued),
        "text_in_to_action_done": stats(&done),
        "text_in_to_request_finished": stats(&finished),
        "target_ms": 150.0,
        "pass": failed == 0 && !done.is_empty() && ms(worst) < 150.0,
        "note": "Each command begins with a fresh accessibility read of the window (the reuse window is waited out). Action done means the call into the app returned.",
    })
}

fn display(snapshot: &UiSnapshot) -> String {
    snapshot
        .elements
        .iter()
        // The expression line comes first and the result last.
        .rfind(|e| e.role.is_content())
        .map(|e| {
            e.label
                .chars()
                .filter(|c| c.is_ascii_digit() || *c == '.')
                .collect()
        })
        .unwrap_or_default()
}

fn field_value(snapshot: &UiSnapshot) -> Option<String> {
    snapshot
        .elements
        .iter()
        .find(|e| e.role == Role::TextField)
        .map(|e| e.value.clone().unwrap_or_default())
}

fn textedit_actions(acts: &mut Acts, eyes: &mut MacEyes, app: &TestApp, mode: Mode) -> Result<(), String> {
    let snap = own_window(eyes, app, "ripcord-scratch")?;
    let area = find(&snap, Some(Role::TextField), "")
        .cloned()
        .ok_or("TextEdit has no text area")?;
    let pid = app.pid;
    let word = if mode == Mode::Drive {
        "drive"
    } else {
        "background"
    };
    acts.check(
        "TextEdit",
        "focus the text area (click)",
        click(&area),
        mode,
        || {
            eyes.snapshot_pid(pid)
                .focused()
                .is_some_and(|e| e.role == Role::TextField)
        },
    );
    acts.check("TextEdit", "select all (cmd+a)", key("cmd+a"), mode, || true);
    let first = format!("ripcord {word} typing");
    acts.check("TextEdit", "type a sentence", typed(&first), mode, || {
        field_value(&eyes.snapshot_pid(pid)).as_deref() == Some(first.as_str())
    });
    // Only true if cmd+a really selected everything: otherwise the old text is still there.
    acts.check(
        "TextEdit",
        "select all, then type over it",
        key("cmd+a"),
        mode,
        || true,
    );
    let second = format!("replaced by {word} ✓ é");
    acts.check(
        "TextEdit",
        "typed text replaced the selection",
        typed(&second),
        mode,
        || field_value(&eyes.snapshot_pid(pid)).as_deref() == Some(second.as_str()),
    );
    // A long document, so there is something to scroll. Always filled through accessibility.
    let long: String = (1..=300)
        .map(|i| format!("line {i} of the ripcord scroll test\n"))
        .collect();
    acts.perform(key("cmd+a"), Mode::Background);
    acts.perform(typed(&long), Mode::Background);
    acts.perform(key("cmd+up"), Mode::Background);
    std::thread::sleep(Duration::from_millis(250));
    eyes.snapshot_pid(pid);
    let before = acts.hands.vertical_scroll().unwrap_or(0.0);
    let target = if mode == Mode::Drive {
        Some(element_target(&area))
    } else {
        None
    };
    let hands_view: *const MacHands = &acts.hands;
    acts.check(
        "TextEdit",
        "scroll down",
        Action::Scroll {
            target,
            dx: 0.0,
            dy: -600.0,
        },
        mode,
        // SAFETY: `check` only uses the hands for the action, which is over before this runs.
        || {
            unsafe { &*hands_view }
                .vertical_scroll()
                .is_some_and(|v| v > before + 0.0005)
        },
    );
    // Leave the scratch file empty again.
    acts.perform(key("cmd+a"), Mode::Background);
    acts.perform(typed(" "), Mode::Background);
    Ok(())
}

fn calculator_actions(
    acts: &mut Acts,
    eyes: &mut MacEyes,
    app: &TestApp,
    mode: Mode,
    keys: [&str; 4],
    expect: &str,
) -> Result<(), String> {
    let pid = app.pid;
    let snap = own_window(eyes, app, "Calculator")?;
    let button = |label: &str| {
        find(&snap, Some(Role::Button), label)
            .cloned()
            .ok_or(format!("Calculator has no \"{label}\" button"))
    };
    acts.check(
        "Calculator",
        "press All Clear",
        click(&button("All Clear")?),
        mode,
        || display(&eyes.snapshot_pid(pid)) == "0",
    );
    for (i, label) in keys.iter().enumerate() {
        let last = i == keys.len() - 1;
        let what = format!("press {label}");
        acts.check("Calculator", &what, click(&button(label)?), mode, || {
            !last || display(&eyes.snapshot_pid(pid)) == expect
        });
    }
    Ok(())
}

fn finder_actions(
    acts: &mut Acts,
    eyes: &mut MacEyes,
    app: &TestApp,
    mode: Mode,
    file: &str,
) -> Result<(), String> {
    let snap = own_window(eyes, app, "ripcord-sandbox")?;
    let Some(item) = find(&snap, Some(Role::Row), file)
        .or_else(|| find(&snap, None, file))
        // Icon view: the file name is the value of an unlabeled text field under the icon.
        .or_else(|| snap.elements.iter().find(|e| e.value.as_deref() == Some(file)))
        .cloned()
    else {
        if std::env::var_os("RIPCORD_TRACE").is_some() {
            // Our own window, on our own folder: safe to show.
            for e in snap
                .elements
                .iter()
                .filter(|e| {
                    e.label.ends_with(".txt") || e.value.as_deref().is_some_and(|v| v.ends_with(".txt"))
                })
                .take(6)
            {
                eprintln!("trace: {:?} label {:?} value {:?}", e.role, e.label, e.value);
            }
        }
        return Err(format!(
            "the sandbox window does not show {file} (view mode may hide it)"
        ));
    };
    let id = item.id;
    let hands_view: *const MacHands = &acts.hands;
    let what = format!("select {file} ({})", crate::words::role_word(&item.role));
    acts.check("Finder", &what, click(&item), mode, || {
        // SAFETY: as above, the hands are idle while the effect is being checked.
        unsafe { &*hands_view }.flag(id, "AXSelected") == Some(true)
    });
    Ok(())
}

pub fn run(args: &[String]) -> Result<(), String> {
    let out = crate::mac::option(args, "--out")
        .unwrap_or("metrics/senses-mac.json")
        .to_string();
    let drive = crate::mac::flag(args, "--drive");
    let p = perm::check();
    if !p.accessibility {
        return Err(
            "The Accessibility permission is missing, so nothing can be measured. Run `ripcord doctor`."
                .into(),
        );
    }
    write_fixtures().map_err(|e| format!("could not write the sandbox files: {e}"))?;
    let mut ours: Vec<(String, i32)> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    println!("Instant grammar");
    let grammar = bench_grammar();

    println!("Physical input to freeze (100 trials)");
    let freeze = match bench_freeze() {
        Ok(v) => {
            println!("  event to hands halted (gate): {}", v["event_timestamp_to_halt"]);
            println!("  post to hands halted: {}", v["post_to_halt"]);
            println!("  post to frozen: {}", v["post_to_frozen"]);
            v
        }
        Err(e) => json!({"blocked": e}),
    };

    println!("Accessibility snapshots");
    let snapshots = if crate::mac::flag(args, "--skip-snapshots") {
        json!({"skipped": "--skip-snapshots"})
    } else {
        bench_snapshots(&mut ours)
    };

    println!("Actions");
    let mut eyes = patient_eyes();
    let mut acts = Acts {
        hands: MacHands::new(eyes.live()),
        next: 0,
        rows: Vec::new(),
    };
    let dir = sandbox();
    let scratch = dir.join(SCRATCH).display().to_string();
    let folder = dir.display().to_string();
    let apps_ready = (
        start(TEXTEDIT, &["-g", "-b", TEXTEDIT, &scratch]),
        start(CALCULATOR, &["-g", "-b", CALCULATOR]),
        start(FINDER, &["-g", &folder]),
    );
    let (textedit, calculator, finder) = match apps_ready {
        (Ok(t), Ok(c), Ok(f)) => (t, c, f),
        (t, c, f) => {
            return Err(format!(
                "a test app did not start: {:?} {:?} {:?}",
                t.err(),
                c.err(),
                f.err()
            ))
        }
    };
    for (bundle, app) in [(TEXTEDIT, &textedit), (CALCULATOR, &calculator)] {
        if app.ours && !ours.iter().any(|(_, pid)| *pid == app.pid) {
            ours.push((bundle.to_string(), app.pid));
        }
    }
    let mut step = |r: Result<(), String>| {
        if let Err(e) = r {
            println!("  skipped: {e}");
            notes.push(e);
        }
    };
    step(textedit_actions(
        &mut acts,
        &mut eyes,
        &textedit,
        Mode::Background,
    ));
    step(calculator_actions(
        &mut acts,
        &mut eyes,
        &calculator,
        Mode::Background,
        ["7", "Add", "5", "Equals"],
        "12",
    ));
    step(finder_actions(
        &mut acts,
        &mut eyes,
        &finder,
        Mode::Background,
        "bravo.txt",
    ));

    let mut drive_state = "not requested (run with --drive)".to_string();
    if drive {
        let idle = input::seconds_since_user_input();
        if idle < 15.0 {
            drive_state = format!("skipped: the mouse or keyboard was used {idle:.1} s ago");
        } else {
            let before_app = eyes.frontmost_app();
            let before_pointer = input::pointer_position();
            let watcher = Watcher::start(vec![acts.hands.halt_flag()])?;
            let began = Instant::now();
            let front = |app: &TestApp| {
                apps::activate(app.pid);
                wait_until(Duration::from_secs(2), || {
                    apps::frontmost().map(|a| a.pid) == Some(app.pid)
                })
                .is_some()
            };
            if front(&calculator) {
                step(calculator_actions(
                    &mut acts,
                    &mut eyes,
                    &calculator,
                    Mode::Drive,
                    ["9", "Multiply", "3", "Equals"],
                    "27",
                ));
            }
            if !watcher.seen() && front(&textedit) {
                step(textedit_actions(&mut acts, &mut eyes, &textedit, Mode::Drive));
            }
            if !watcher.seen() && front(&finder) {
                step(finder_actions(
                    &mut acts,
                    &mut eyes,
                    &finder,
                    Mode::Drive,
                    "charlie.txt",
                ));
            }
            drive_state = if watcher.seen() {
                "stopped early: real mouse or keyboard input was seen".into()
            } else {
                format!("ran for {:.1} s", began.elapsed().as_secs_f64())
            };
            if let (false, Some((x, y))) = (watcher.seen(), before_pointer) {
                let _ = acts.hands.move_pointer(x, y);
            }
            if let Some(app) = before_app {
                apps::activate(app.pid);
            }
        }
        println!("  drive mode: {drive_state}");
    }

    println!("Instant commands, whole path");
    let mut instant_rows = Vec::new();
    if own_window(&mut eyes, &calculator, "Calculator").is_ok() {
        instant_rows.push(bench_instant(
            "Calculator",
            calculator.pid,
            Mode::Background,
            &["click add", "click subtract"],
            50,
        ));
        let _ = calculator_actions(
            &mut acts,
            &mut eyes,
            &calculator,
            Mode::Background,
            ["1", "Add", "1", "Equals"],
            "2",
        );
    }
    if own_window(&mut eyes, &textedit, "ripcord-scratch").is_ok() {
        instant_rows.push(bench_instant(
            "TextEdit",
            textedit.pid,
            Mode::Background,
            &["type a", "select all"],
            50,
        ));
    }

    // Tidy up: quit only what this run started.
    for (bundle, pid) in &ours {
        if apps::quit(*pid) {
            println!("  quit {bundle} (started by this run)");
        }
    }

    let report = json!({
        "schema": 1,
        "measured_at_unix": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
        "machine": {
            "macos": Command::new("/usr/bin/sw_vers").arg("-productVersion").output().ok().and_then(|o| String::from_utf8(o.stdout).ok()).map(|s| s.trim().to_string()),
            "chip": Command::new("/usr/sbin/sysctl").args(["-n", "machdep.cpu.brand_string"]).output().ok().and_then(|o| String::from_utf8(o.stdout).ok()).map(|s| s.trim().to_string()),
        },
        "permissions": {
            "accessibility": p.accessibility, "listen_events": p.listen_events,
            "post_events": p.post_events, "screen_recording": p.screen_recording,
        },
        "instant_grammar": grammar,
        "instant_commands": instant_rows,
        "physical_input_to_freeze": freeze,
        "snapshots": snapshots,
        "actions": {"drive_mode": drive_state, "results": acts.rows},
        "notes": notes,
    });
    if let Some(parent) = PathBuf::from(&out).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let text = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    std::fs::write(&out, text + "\n").map_err(|e| format!("could not write {out}: {e}"))?;
    println!("Wrote {out}");
    Ok(())
}

//! Commands that need a Mac.

use ripcord_core::instant;
use ripcord_core::{
    Action, Clock, Confirmer, Driver, Effect, Element, Eyes, Hands, InstantPlanner, Keymap, Mark, Mode,
    Outcome, PlannedAction, Policy, RiskClass, Role, Session, Source, Target, UiSnapshot, UtteranceId,
};
use ripcord_mac::ax::{Limits, MacEyes};
use ripcord_mac::input::MacHands;
use ripcord_mac::watch::Watcher;
use ripcord_mac::{apps, input, perm};
use std::cell::RefCell;
use std::io::{IsTerminal, Write};
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant};

const HELP: &str = "\
ripcord: control your Mac by text (voice comes next)

  ripcord doctor                       Check permissions and say what is missing
  ripcord snapshot [--json] [--app ID] What Ripcord can see in the front window
  ripcord labels [--app ID]            The numbered things you can click
  ripcord do \"<text>\" [--mode M] [--app ID]
                                       Run one instant command, for example \"scroll down\"
                                       Modes: dry-run (default), guide, background, drive
  ripcord watch [--seconds N]          Show your own mouse and keyboard events as Ripcord sees them
  ripcord bench-senses [--out FILE]    Measure this Mac and write metrics/senses-mac.json

--app takes a bundle id such as com.apple.TextEdit. Without it, Ripcord uses the app in front.
";

pub fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("doctor") => doctor(),
        Some("snapshot") => snapshot(&args[1..], false),
        Some("labels") => snapshot(&args[1..], true),
        Some("do") => run_command(&args[1..]),
        Some("watch") => watch(&args[1..]),
        Some("bench-senses") => crate::bench::run(&args[1..]),
        Some("help" | "--help" | "-h") | None => {
            print!("{HELP}");
            Ok(())
        }
        Some(other) => Err(format!(
            "\"{other}\" is not a ripcord command. Run `ripcord help`."
        )),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

pub fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

pub fn option<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

/// The words that are not options or option values.
fn positional(args: &[String], with_value: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
        } else if with_value.contains(&a.as_str()) {
            skip = true;
        } else if !a.starts_with("--") {
            out.push(a.clone());
        }
    }
    out
}

fn macos_version() -> String {
    std::process::Command::new("/usr/bin/sw_vers")
        .arg("-productVersion")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "unknown".into())
}

/// The app whose permissions this process runs under: the terminal or app that started it.
fn host_app() -> String {
    std::env::var("TERM_PROGRAM")
        .ok()
        .map(|t| match t.as_str() {
            "Apple_Terminal" => "Terminal".to_string(),
            "iTerm.app" => "iTerm".to_string(),
            "vscode" => "Visual Studio Code".to_string(),
            other => other.to_string(),
        })
        .unwrap_or_else(|| "the app you started ripcord from".into())
}

fn doctor() -> Result<(), String> {
    let p = perm::check();
    let host = host_app();
    let mark = |ok: bool| if ok { "ok     " } else { "MISSING" };
    println!("macOS {}", macos_version());
    println!();
    println!(
        "{}  Accessibility      read windows, press buttons, type",
        mark(p.accessibility)
    );
    println!(
        "{}  Watching input     notice when you touch the mouse or keyboard",
        mark(p.listen_events)
    );
    println!(
        "{}  Sending input      move the pointer and press keys in drive mode",
        mark(p.post_events)
    );
    println!(
        "{}  Screen recording   look at pixels (not used yet)",
        mark(p.screen_recording)
    );
    println!();
    if p.accessibility && p.listen_events && p.post_events {
        println!("Ripcord can see and act. Try: ripcord labels");
    } else {
        println!("To fix: open System Settings > Privacy & Security > Accessibility,");
        println!("turn on the switch for {host}, then quit and reopen {host}.");
        println!("macOS gives the permission to the app that runs ripcord, not to ripcord itself.");
    }
    if !p.screen_recording {
        println!();
        println!("Screen recording is only needed later, for apps that have no accessibility labels.");
        println!("When you want it: System Settings > Privacy & Security > Screen & System Audio Recording,");
        println!("turn on {host}.");
    }
    Ok(())
}

fn need_accessibility() -> Result<(), String> {
    if perm::check().accessibility {
        Ok(())
    } else {
        Err("Ripcord cannot read the screen yet: the Accessibility permission is missing.\nRun `ripcord doctor` to see how to turn it on.".into())
    }
}

/// The running app for a bundle id.
pub fn pid_of(bundle_id: &str) -> Result<i32, String> {
    apps::running(bundle_id)
        .into_iter()
        .next()
        .ok_or_else(|| format!("{bundle_id} is not running"))
}

pub fn role_word(role: &Role) -> String {
    match role {
        Role::Button => "button".into(),
        Role::TextField => "text field".into(),
        Role::SecureTextField => "password field".into(),
        Role::Link => "link".into(),
        Role::MenuItem => "menu item".into(),
        Role::Checkbox => "checkbox".into(),
        Role::Tab => "tab".into(),
        Role::Row => "row".into(),
        Role::Window => "window".into(),
        Role::Other(r) => r.trim_start_matches("AX").to_lowercase(),
    }
}

fn describe(e: &Element) -> String {
    let name = if e.label.is_empty() {
        "(no label)".to_string()
    } else {
        format!("\"{}\"", e.label)
    };
    let mut line = format!("{name}  {}", role_word(&e.role));
    if let Some(v) = e.value.as_deref().filter(|v| !v.is_empty()) {
        line.push_str(&format!("  = \"{v}\""));
    }
    if !e.enabled {
        line.push_str("  (disabled)");
    }
    if e.focused {
        line.push_str("  (has focus)");
    }
    line
}

fn snapshot(args: &[String], labels_only: bool) -> Result<(), String> {
    need_accessibility()?;
    // A one-shot command reads a window from a cold process, which blows the engine's 30 ms
    // budget and would show a cut-off window. Nobody is waiting on a running task here.
    let mut eyes = MacEyes::with_limits(Policy::default().excluded_apps, Limits::patient());
    let snap = match option(args, "--app") {
        Some(bundle) => eyes.snapshot_pid(pid_of(bundle)?),
        None => eyes.fresh(),
    };
    if flag(args, "--json") {
        println!(
            "{}",
            serde_json::to_string_pretty(&snap).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    let report = eyes.report();
    let app = report.app.as_ref().map(|a| a.name.as_str()).unwrap_or("no app");
    if labels_only {
        for (n, e) in snap.actionable().iter().enumerate() {
            println!("{:>3}  {}", n + 1, describe(e));
        }
        println!();
        println!(
            "{} things you can act on in {app}. Try: ripcord do \"click 1\"",
            snap.actionable().len()
        );
    } else {
        for e in &snap.elements {
            println!("{}", describe(e));
        }
        println!();
        println!(
            "{} elements in {app}, read in {:.1} ms ({} looked at).",
            report.kept,
            report.elapsed.as_secs_f64() * 1000.0,
            report.visited
        );
    }
    if let Some(why) = &report.truncated {
        println!("Cut short: {why}.");
    }
    Ok(())
}

pub struct WallClock(pub Instant);
impl Clock for WallClock {
    fn now_ms(&self) -> u64 {
        self.0.elapsed().as_millis() as u64
    }
}

/// Hands that note when each action started and ended.
pub struct TimedHands<H> {
    pub inner: H,
    pub times: Rc<RefCell<Vec<(Instant, Instant, Outcome)>>>,
}

impl<H: Hands> Hands for TimedHands<H> {
    fn perform(&mut self, action: &PlannedAction, mode: Mode) -> Outcome {
        let start = Instant::now();
        let outcome = self.inner.perform(action, mode);
        self.times
            .borrow_mut()
            .push((start, Instant::now(), outcome.clone()));
        outcome
    }
}

/// Asks on the terminal. Says no when there is nobody to ask.
struct AskOnTerminal;
impl Confirmer for AskOnTerminal {
    fn ask(&mut self, _action: &PlannedAction, class: RiskClass, unrequested: bool, reason: &str) -> bool {
        if !std::io::stdin().is_terminal() {
            println!("  needs your OK ({reason}), and nobody is here to ask: not doing it");
            return false;
        }
        let extra = if unrequested {
            " You did not ask for this."
        } else {
            ""
        };
        print!("  This is a {class:?} action: {reason}.{extra} Go ahead? [y/N] ");
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        let _ = std::io::stdin().read_line(&mut answer);
        matches!(answer.trim().to_lowercase().as_str(), "y" | "yes")
    }
}

fn target_words(target: &Target, ui: &UiSnapshot) -> String {
    match target {
        Target::Element { id, .. } => match ui.element(*id) {
            Some(e) if !e.label.is_empty() => format!("\"{}\" ({})", e.label, role_word(&e.role)),
            Some(e) => format!("an unlabeled {}", role_word(&e.role)),
            None => "something that is gone".into(),
        },
        Target::Point { x, y } => format!("the point {x:.0}, {y:.0}"),
    }
}

pub fn action_words(action: &Action, ui: &UiSnapshot) -> String {
    match action {
        Action::Click { target, count, .. } if *count > 1 => {
            format!("double-click {}", target_words(target, ui))
        }
        Action::Click { target, .. } => format!("click {}", target_words(target, ui)),
        Action::TypeText { text } => format!("type \"{text}\""),
        Action::Key { chord } => format!("press {chord}"),
        Action::Scroll { dy, dx, .. } => {
            let way = if *dy < 0.0 {
                "down"
            } else if *dy > 0.0 {
                "up"
            } else if *dx < 0.0 {
                "right"
            } else {
                "left"
            };
            format!("scroll {way}")
        }
        Action::Drag { from, to } => format!("drag {} to {}", target_words(from, ui), target_words(to, ui)),
        Action::OpenApp { app } => format!("open {app}"),
        Action::Annotate { note, .. } => format!("point out: {note}"),
        Action::Wait { ms } => format!("wait {ms} ms"),
        Action::Done { summary } => format!("done: {summary}"),
    }
}

fn parse_mode(args: &[String]) -> Result<Mode, String> {
    Ok(match option(args, "--mode").unwrap_or("dry-run") {
        "dry-run" | "dry_run" | "dry" => Mode::DryRun,
        "guide" => Mode::Guide,
        "background" => Mode::Background,
        "drive" => Mode::Drive,
        other => {
            return Err(format!(
                "\"{other}\" is not a mode. Use dry-run, guide, background or drive."
            ))
        }
    })
}

fn ms(d: Duration) -> String {
    format!("{:.1} ms", d.as_secs_f64() * 1000.0)
}

fn run_command(args: &[String]) -> Result<(), String> {
    let text = positional(args, &["--mode", "--app"]).join(" ");
    if text.trim().is_empty() {
        return Err("Say what to do, for example: ripcord do \"scroll down\"".into());
    }
    let mode = parse_mode(args)?;
    need_accessibility()?;
    let policy = Policy::default();
    let mut eyes = MacEyes::with_limits(policy.excluded_apps.clone(), Limits::patient());
    let before = eyes.frontmost_app();

    // Which app to work in. Background mode can work in an app that is not in front.
    if let Some(bundle) = option(args, "--app") {
        let pid = pid_of(bundle)?;
        if mode == Mode::Drive {
            apps::activate(pid);
            let deadline = Instant::now() + Duration::from_secs(2);
            while eyes.frontmost_app().map(|a| a.pid) != Some(pid) {
                if Instant::now() > deadline {
                    return Err(format!(
                        "{bundle} did not come to the front, so nothing was done."
                    ));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        } else {
            eyes.pin(Some(pid));
        }
    }

    let hands = MacHands::new(eyes.live());
    // In drive mode, your own mouse or keyboard stops Ripcord at once.
    let watcher = if mode == Mode::Drive {
        ripcord_mac::interactive_thread();
        Some(Watcher::start(vec![hands.halt_flag()])?)
    } else {
        None
    };
    let times = Rc::new(RefCell::new(Vec::new()));
    let hands = TimedHands {
        inner: hands,
        times: times.clone(),
    };
    let screen = eyes.snapshot();
    let mut driver = Driver::new(
        Session::new(mode, policy),
        eyes,
        hands,
        InstantPlanner::new(Keymap::mac()),
        AskOnTerminal,
        WallClock(Instant::now()),
    );

    let started = Instant::now();
    driver.feed(instant::event_for(UtteranceId(1), &text, true, Source::Text));
    let total = started.elapsed();

    let mut ok = None;
    for effect in driver.effects() {
        match effect {
            Effect::Execute { action, mode } => {
                let verb = if *mode == Mode::DryRun { "would" } else { "→" };
                println!("  {verb} {}", action_words(&action.action, &screen));
            }
            Effect::AskConfirm { action, .. } => {
                println!("  asked before: {}", action_words(&action.action, &screen))
            }
            Effect::Refused { action, reason } => {
                println!("  refused: {} ({reason})", action_words(&action.action, &screen))
            }
            Effect::Finished {
                ok: done, summary, ..
            } => ok = Some((*done, summary.clone())),
            Effect::Mark { mark, at_ms, .. } if *mark != Mark::SpeechEnd => {
                let _ = at_ms;
            }
            _ => {}
        }
    }
    for (start, end, outcome) in times.borrow().iter() {
        if let Outcome::Failed { reason } = outcome {
            println!("  it did not work: {reason}");
        }
        println!(
            "  text in → action issued {} → action done {}",
            ms(start.duration_since(started)),
            ms(end.duration_since(started))
        );
    }
    if watcher.as_ref().is_some_and(|w| w.seen()) {
        println!("  You touched the mouse or keyboard, so Ripcord stopped.");
    }
    if let (Mode::Drive, Some(app)) = (mode, before) {
        if option(args, "--app").is_some() {
            std::thread::sleep(Duration::from_millis(150));
            apps::activate(app.pid);
        }
    }
    match ok {
        Some((true, _)) if mode == Mode::DryRun => {
            println!(
                "Dry run, nothing was touched ({}). Add --mode background or --mode drive to do it.",
                ms(total)
            )
        }
        Some((true, _)) => println!("Done in {}.", ms(total)),
        Some((false, why)) => return Err(format!("Not done: {why}.")),
        None if text.trim().eq_ignore_ascii_case("stop") => println!("Stopped."),
        None => println!("Nothing to do."),
    }
    Ok(())
}

fn watch(args: &[String]) -> Result<(), String> {
    let seconds: u64 = option(args, "--seconds")
        .and_then(|s| s.parse().ok())
        .unwrap_or(10);
    let watcher = Watcher::start(Vec::new())?;
    println!("Watching for {seconds} seconds. Move the mouse or press a key. Nothing is recorded: only the kind of event and the delay are shown.");
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut count = 0u64;
    let mut worst = Duration::ZERO;
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        let Ok(event) = watcher.events().recv_timeout(left) else {
            break;
        };
        count += 1;
        let delay = event.delay.unwrap_or_default();
        worst = worst.max(delay);
        // Mouse moves arrive by the hundred. Show the first few and then every fiftieth.
        if count <= 5 || count.is_multiple_of(50) || event.kind != ripcord_mac::watch::InputKind::MouseMove {
            println!("  {:?}  seen {} after it happened", event.kind, ms(delay));
        }
    }
    println!(
        "{count} events from you, slowest seen after {}. Idle for {:.1} s.",
        ms(worst),
        input::seconds_since_user_input()
    );
    Ok(())
}

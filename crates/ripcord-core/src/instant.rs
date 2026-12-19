//! Instant commands: a fixed grammar that turns a short request into one action without a model.
//!
//! This is the cheapest path in the router. "scroll down", "next tab", "click 3" and "click Save"
//! resolve against the current [`UiSnapshot`] in microseconds. Anything the grammar does not
//! recognise, or cannot resolve to exactly one element, comes back as [`Instant::NotInstant`] so the
//! request can fall through to a planner. The grammar never guesses.
//!
//! Instant actions get no special treatment after this point: [`InstantPlanner`] is an ordinary
//! [`Planner`], so every action it proposes still passes the gate and the stale-screen check.

use crate::action::{Action, Button, Target, UtteranceId};
use crate::driver::{PlanPoll, PlanRequest, Planner};
use crate::session::{Event, Source};
use crate::ui::{Element, Role, UiSnapshot};
use std::collections::BTreeMap;

/// How far one "scroll down" moves, in the units of [`Action::Scroll`].
pub const SCROLL_STEP: f64 = 300.0;

/// Words that steer the session itself. They become session events, never actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Stop,
    Resume,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Instant {
    Action {
        action: Action,
        why: String,
    },
    Control(Control),
    /// Not something the grammar can answer. The reason is for logs and for the planner that
    /// takes over.
    NotInstant {
        reason: String,
    },
}

impl Instant {
    fn not(reason: impl Into<String>) -> Self {
        Instant::NotInstant {
            reason: reason.into(),
        }
    }
}

/// The key chords behind the commands that differ between platforms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    pub next_tab: &'static str,
    pub previous_tab: &'static str,
    pub back: &'static str,
    pub forward: &'static str,
    pub select_all: &'static str,
    pub copy: &'static str,
    pub paste: &'static str,
    pub undo: &'static str,
    pub redo: &'static str,
}

impl Keymap {
    pub const fn mac() -> Self {
        Self {
            next_tab: "ctrl+tab",
            previous_tab: "ctrl+shift+tab",
            back: "cmd+[",
            forward: "cmd+]",
            select_all: "cmd+a",
            copy: "cmd+c",
            paste: "cmd+v",
            undo: "cmd+z",
            redo: "cmd+shift+z",
        }
    }

    /// Windows and Linux conventions.
    pub const fn pc() -> Self {
        Self {
            next_tab: "ctrl+tab",
            previous_tab: "ctrl+shift+tab",
            back: "alt+left",
            forward: "alt+right",
            select_all: "ctrl+a",
            copy: "ctrl+c",
            paste: "ctrl+v",
            undo: "ctrl+z",
            redo: "ctrl+shift+z",
        }
    }

    /// The keymap of the platform this was compiled for.
    pub const fn native() -> Self {
        if cfg!(target_os = "macos") {
            Self::mac()
        } else {
            Self::pc()
        }
    }
}

impl Default for Keymap {
    fn default() -> Self {
        Self::native()
    }
}

/// Words people put in front of a command that carry no meaning.
const LEADING_FILLER: &[&str] = &[
    "please", "can", "could", "would", "will", "you", "hey", "ok", "okay", "ripcord", "now", "just", "and",
    "then",
];
const TRAILING_FILLER: &[&str] = &["please", "now", "thanks"];

fn bare(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()
}

fn number(word: &str) -> Option<usize> {
    if let Ok(n) = word.parse::<usize>() {
        return Some(n);
    }
    const NAMES: &[&str] = &[
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
        "twenty",
    ];
    NAMES.iter().position(|n| *n == word).map(|i| i + 1)
}

fn named_key(word: &str) -> Option<&'static str> {
    Some(match word {
        "enter" | "return" => "enter",
        "escape" | "esc" => "escape",
        "tab" => "tab",
        "space" | "spacebar" => "space",
        "up" => "up",
        "down" => "down",
        "left" => "left",
        "right" => "right",
        _ => return None,
    })
}

fn key(chord: &str, why: &str) -> Instant {
    Instant::Action {
        action: Action::Key {
            chord: chord.to_string(),
        },
        why: why.to_string(),
    }
}

fn scroll(dx: f64, dy: f64, why: &str) -> Instant {
    Instant::Action {
        action: Action::Scroll { target: None, dx, dy },
        why: why.to_string(),
    }
}

/// Labels are compared without case, surrounding space, or the decoration apps put on them
/// ("Save…", "Name:").
fn label_key(label: &str) -> String {
    label
        .trim()
        .trim_end_matches(['…', '.', ':'])
        .trim()
        .to_lowercase()
}

fn click(el: &Element, why: String) -> Instant {
    Instant::Action {
        action: Action::Click {
            target: Target::Element {
                id: el.id,
                fingerprint: el.fingerprint(),
            },
            button: Button::Left,
            count: 1,
        },
        why,
    }
}

fn click_number(n: usize, ui: &UiSnapshot) -> Instant {
    let items = ui.actionable();
    match n.checked_sub(1).and_then(|i| items.get(i)) {
        Some(el) => click(el, format!("label {n} is \"{}\"", el.label)),
        None => Instant::not(format!("there is no label {n} (the screen has {})", items.len())),
    }
}

fn click_label(query: &str, ui: &UiSnapshot) -> Instant {
    let want = label_key(query);
    if want.is_empty() {
        return Instant::not("nothing to click was named");
    }
    let exact: Vec<&Element> = ui
        .find_label(&want)
        .into_iter()
        .filter(|e| e.role != Role::Window && label_key(&e.label) == want)
        .collect();
    match exact.as_slice() {
        [] => Instant::not(format!("nothing on screen is labelled exactly \"{query}\"")),
        [el] if !el.enabled => Instant::not(format!("\"{}\" is disabled", el.label)),
        [el] => click(el, format!("the only element labelled \"{}\"", el.label)),
        many => Instant::not(format!("{} elements are labelled \"{query}\"", many.len())),
    }
}

/// Parse `text` against the current screen. Pure and allocation-light: no I/O, no clock.
pub fn parse(text: &str, ui: &UiSnapshot, keys: &Keymap) -> Instant {
    let mut words: Vec<&str> = text.split_whitespace().collect();
    while words
        .first()
        .is_some_and(|w| LEADING_FILLER.contains(&bare(w).as_str()))
    {
        words.remove(0);
    }
    let Some(verb) = words.first().map(|w| bare(w)) else {
        return Instant::not("empty request");
    };

    // "type" keeps the rest exactly as given: case, punctuation and all.
    if verb == "type" {
        let rest = text
            .split_once(words[0])
            .map(|(_, r)| r.trim())
            .unwrap_or_default();
        return if rest.is_empty() {
            Instant::not("nothing to type was given")
        } else {
            Instant::Action {
                action: Action::TypeText {
                    text: rest.to_string(),
                },
                why: "typed as dictated".into(),
            }
        };
    }

    while words.len() > 1
        && words
            .last()
            .is_some_and(|w| TRAILING_FILLER.contains(&bare(w).as_str()))
    {
        words.pop();
    }
    let lower: Vec<String> = words.iter().map(|w| bare(w)).filter(|w| !w.is_empty()).collect();
    let phrase: Vec<&str> = lower.iter().map(String::as_str).collect();

    match phrase.as_slice() {
        ["stop"] | ["stop", "it"] | ["cancel"] | ["halt"] | ["abort"] => Instant::Control(Control::Stop),
        ["resume"] | ["continue"] | ["go", "on"] | ["keep", "going"] | ["carry", "on"] => {
            Instant::Control(Control::Resume)
        }

        ["scroll", "down"] => scroll(0.0, -SCROLL_STEP, "scroll down"),
        ["scroll", "up"] => scroll(0.0, SCROLL_STEP, "scroll up"),
        ["scroll", "right"] => scroll(-SCROLL_STEP, 0.0, "scroll right"),
        ["scroll", "left"] => scroll(SCROLL_STEP, 0.0, "scroll left"),
        ["page", "down"] => key("pagedown", "page down"),
        ["page", "up"] => key("pageup", "page up"),

        ["next", "tab"] => key(keys.next_tab, "next tab"),
        ["previous", "tab"] | ["prev", "tab"] | ["last", "tab"] => key(keys.previous_tab, "previous tab"),
        ["go", "back"] | ["back"] => key(keys.back, "go back"),
        ["go", "forward"] | ["forward"] => key(keys.forward, "go forward"),

        ["select", "all"] | ["select", "everything"] => key(keys.select_all, "select all"),
        ["copy"] | ["copy", "that"] | ["copy", "this"] | ["copy", "it"] => key(keys.copy, "copy"),
        ["paste"] | ["paste", "that"] | ["paste", "it"] => key(keys.paste, "paste"),
        ["undo"] | ["undo", "that"] => key(keys.undo, "undo"),
        ["redo"] | ["redo", "that"] => key(keys.redo, "redo"),

        ["press" | "hit", k] if named_key(k).is_some() => {
            key(named_key(k).expect("checked by the guard"), "a named key")
        }

        // On a keypad ("click 7" in a calculator) the user means the key, not label 7. A key
        // labelled with the number wins when there is exactly one; "click number 7" always means
        // the label.
        ["click" | "press" | "tap", n] if number(n).is_some() => {
            let n = number(n).expect("checked by the guard");
            match click_label(&n.to_string(), ui) {
                act @ Instant::Action { .. } => act,
                _ => click_number(n, ui),
            }
        }
        ["click" | "press" | "tap", "number" | "label", n] if number(n).is_some() => {
            click_number(number(n).expect("checked by the guard"), ui)
        }
        ["click" | "press" | "tap", ..] => {
            // Take the label from the original words so punctuation inside it survives.
            let mut label: Vec<&str> = words[1..].to_vec();
            while label
                .first()
                .is_some_and(|w| matches!(bare(w).as_str(), "on" | "the"))
            {
                label.remove(0);
            }
            if label.len() > 1
                && label
                    .last()
                    .is_some_and(|w| matches!(bare(w).as_str(), "button" | "link"))
            {
                label.pop();
            }
            let query = label.join(" ");
            click_label(
                query.trim_matches(|c: char| matches!(c, '.' | ',' | '!' | '?' | '"' | '\'')),
                ui,
            )
        }

        _ => Instant::not("not an instant command"),
    }
}

/// The session event for a line of text or a transcript. Control words become `Stop` and
/// `Resume`; everything else is passed on as heard.
///
/// A partial "stop" already stops, because stopping early is the safe direction. "resume" waits
/// for the final transcript.
pub fn event_for(id: UtteranceId, text: &str, is_final: bool, source: Source) -> Event {
    match parse(text, &UiSnapshot::default(), &Keymap::native()) {
        Instant::Control(Control::Stop) => Event::Stop,
        Instant::Control(Control::Resume) if is_final => Event::Resume,
        _ => Event::Heard {
            id,
            text: text.to_string(),
            is_final,
            source,
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Stage {
    /// The user is still speaking. Instant commands are too cheap to be worth a wrong guess, so
    /// nothing is proposed until the words are final.
    Waiting,
    Ready,
    Issued,
}

#[derive(Debug, Clone)]
struct Pending {
    text: String,
    already_done: bool,
    stage: Stage,
}

/// A [`Planner`] that answers from the instant grammar and fails for everything else.
#[derive(Debug, Clone, Default)]
pub struct InstantPlanner {
    keys: Keymap,
    plans: BTreeMap<UtteranceId, Pending>,
}

impl InstantPlanner {
    pub fn new(keys: Keymap) -> Self {
        Self {
            keys,
            plans: BTreeMap::new(),
        }
    }
}

impl Planner for InstantPlanner {
    fn start(&mut self, request: &PlanRequest, _ui: &UiSnapshot) {
        self.plans.insert(
            request.utterance,
            Pending {
                text: request.text.clone(),
                // An instant command is a single action. If one already ran for this request
                // there is nothing left to do.
                already_done: !request.done.is_empty(),
                stage: if request.speculative {
                    Stage::Waiting
                } else {
                    Stage::Ready
                },
            },
        );
    }

    fn poll(&mut self, utterance: UtteranceId, ui: &UiSnapshot) -> PlanPoll {
        let Some(plan) = self.plans.get_mut(&utterance) else {
            return PlanPoll::Failed("no such request".into());
        };
        match plan.stage {
            Stage::Waiting => PlanPoll::Pending,
            Stage::Issued => {
                self.plans.remove(&utterance);
                PlanPoll::Finished
            }
            Stage::Ready if plan.already_done => {
                self.plans.remove(&utterance);
                PlanPoll::Finished
            }
            Stage::Ready => match parse(&plan.text, ui, &self.keys) {
                Instant::Action { action, why } => {
                    plan.stage = Stage::Issued;
                    PlanPoll::Step {
                        action,
                        seen_rev: ui.rev,
                        why: Some(why),
                    }
                }
                Instant::Control(_) => {
                    self.plans.remove(&utterance);
                    PlanPoll::Failed("that is a control word, not an action".into())
                }
                Instant::NotInstant { reason } => {
                    self.plans.remove(&utterance);
                    PlanPoll::Failed(if reason == "not an instant command" {
                        reason
                    } else {
                        format!("not an instant command: {reason}")
                    })
                }
            },
        }
    }

    fn cancel(&mut self, utterance: UtteranceId) {
        self.plans.remove(&utterance);
    }

    fn finalized(&mut self, utterance: UtteranceId) {
        if let Some(plan) = self.plans.get_mut(&utterance) {
            if plan.stage == Stage::Waiting {
                plan.stage = Stage::Ready;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{ElementId, Rect};

    fn el(id: u64, role: Role, label: &str, y: f64) -> Element {
        Element {
            id: ElementId(id),
            role,
            label: label.into(),
            value: None,
            bounds: Rect::new(0.0, y, 100.0, 24.0),
            enabled: true,
            focused: false,
            app: "com.example.editor".into(),
        }
    }

    fn ui() -> UiSnapshot {
        let mut disabled = el(6, Role::Button, "Revert", 150.0);
        disabled.enabled = false;
        UiSnapshot {
            rev: 4,
            focused_app: Some("com.example.editor".into()),
            elements: vec![
                el(1, Role::Window, "Untitled", 0.0),
                el(2, Role::Button, "Save…", 30.0),
                el(3, Role::Button, "Save As", 60.0),
                el(4, Role::Button, "Open", 90.0),
                el(5, Role::Link, "Open", 120.0),
                disabled,
                el(7, Role::TextField, "Name:", 180.0),
            ],
        }
    }

    fn p(text: &str) -> Instant {
        parse(text, &ui(), &Keymap::mac())
    }

    fn chord(text: &str) -> String {
        match p(text) {
            Instant::Action {
                action: Action::Key { chord },
                ..
            } => chord,
            other => panic!("{text:?} gave {other:?}"),
        }
    }

    fn clicked(text: &str) -> u64 {
        match p(text) {
            Instant::Action {
                action:
                    Action::Click {
                        target: Target::Element { id, fingerprint },
                        button: Button::Left,
                        count: 1,
                    },
                ..
            } => {
                assert_eq!(ui().element(id).unwrap().fingerprint(), fingerprint);
                id.0
            }
            other => panic!("{text:?} gave {other:?}"),
        }
    }

    fn not_instant(text: &str) -> String {
        match p(text) {
            Instant::NotInstant { reason } => reason,
            other => panic!("{text:?} should not be instant, gave {other:?}"),
        }
    }

    #[test]
    fn scrolling_and_paging() {
        let dy = |t: &str| match p(t) {
            Instant::Action {
                action:
                    Action::Scroll {
                        target: None,
                        dx: _,
                        dy,
                    },
                ..
            } => dy,
            other => panic!("{other:?}"),
        };
        assert_eq!(dy("scroll down"), -SCROLL_STEP);
        assert_eq!(dy("Scroll up."), SCROLL_STEP);
        assert_eq!(chord("page down"), "pagedown");
        assert_eq!(chord("Page Up"), "pageup");
    }

    #[test]
    fn tabs_history_and_editing_chords() {
        assert_eq!(chord("next tab"), "ctrl+tab");
        assert_eq!(chord("previous tab"), "ctrl+shift+tab");
        assert_eq!(chord("go back"), "cmd+[");
        assert_eq!(chord("go forward"), "cmd+]");
        assert_eq!(chord("select all"), "cmd+a");
        assert_eq!(chord("copy"), "cmd+c");
        assert_eq!(chord("paste"), "cmd+v");
        assert_eq!(chord("undo"), "cmd+z");
        assert_eq!(chord("press enter"), "enter");
        assert_eq!(chord("press Escape"), "escape");
        assert_eq!(chord("press tab"), "tab");
        assert_eq!(
            parse("copy", &ui(), &Keymap::pc()),
            Instant::Action {
                action: Action::Key {
                    chord: "ctrl+c".into()
                },
                why: "copy".into()
            }
        );
    }

    #[test]
    fn filler_case_and_trailing_punctuation_are_tolerated() {
        assert_eq!(chord("Please, go back."), "cmd+[");
        assert_eq!(chord("can you select all please?"), "cmd+a");
        assert_eq!(chord("OK now NEXT TAB!"), "ctrl+tab");
        assert_eq!(clicked("could you click the Save button, please"), 2);
    }

    #[test]
    fn numbered_labels_index_the_actionable_list_from_one() {
        // The window is not actionable, so label 1 is the first button.
        assert_eq!(clicked("click 1"), 2);
        assert_eq!(clicked("click three"), 4);
        assert_eq!(clicked("press number 2"), 3);
        // The disabled button is skipped, so label 5 is the text field.
        assert_eq!(clicked("click 5"), 7);
        assert!(not_instant("click 0").contains("no label 0"));
        assert!(not_instant("click 9").contains("no label 9"));
    }

    #[test]
    fn a_key_labelled_with_the_number_wins_over_the_numbered_label() {
        let mut keypad = ui();
        keypad.elements.push(el(8, Role::Button, "2", 210.0));
        let parse_on = |text: &str| parse(text, &keypad, &Keymap::mac());
        let target = |i: Instant| match i {
            Instant::Action {
                action:
                    Action::Click {
                        target: Target::Element { id, .. },
                        ..
                    },
                ..
            } => id.0,
            other => panic!("not a click: {other:?}"),
        };
        assert_eq!(target(parse_on("click 2")), 8);
        assert_eq!(
            target(parse_on("press two")),
            8,
            "spoken numbers match the key's digits"
        );
        assert_eq!(target(parse_on("click number 2")), 3);
        assert_eq!(target(parse_on("click 1")), 2, "no key is labelled 1");
    }

    #[test]
    fn labels_must_match_exactly_one_element() {
        assert_eq!(clicked("click save"), 2, "decoration on the label is ignored");
        assert_eq!(clicked("press Save As"), 3);
        assert_eq!(clicked("click name"), 7);
        assert!(not_instant("click open").contains("2 elements"));
        assert!(not_instant("click sav").contains("exactly"));
        assert!(not_instant("click export").contains("exactly"));
        assert!(not_instant("click revert").contains("disabled"));
        assert!(
            not_instant("click untitled").contains("exactly"),
            "windows are not clickable"
        );
        assert!(not_instant("click").contains("nothing to click"));
    }

    #[test]
    fn typing_keeps_the_text_as_given() {
        assert_eq!(
            p("please type Hello, World. Please"),
            Instant::Action {
                action: Action::TypeText {
                    text: "Hello, World. Please".into()
                },
                why: "typed as dictated".into()
            }
        );
        assert!(not_instant("type").contains("nothing to type"));
    }

    #[test]
    fn control_words_are_not_actions() {
        assert_eq!(p("stop"), Instant::Control(Control::Stop));
        assert_eq!(p("Stop!"), Instant::Control(Control::Stop));
        assert_eq!(p("resume"), Instant::Control(Control::Resume));
        assert_eq!(p("continue please"), Instant::Control(Control::Resume));
        // A longer sentence that merely starts with a control word is a request for a planner.
        assert_eq!(not_instant("stop the music"), "not an instant command");
    }

    #[test]
    fn everything_else_falls_through() {
        for text in [
            "",
            "   ",
            "archive the first message",
            "scroll to the pricing section",
            "copy the second paragraph into notes",
            "open safari",
        ] {
            not_instant(text);
        }
    }

    #[test]
    fn control_words_become_session_events() {
        let id = UtteranceId(3);
        assert_eq!(event_for(id, "stop", true, Source::Text), Event::Stop);
        assert_eq!(
            event_for(id, "stop", false, Source::Voice),
            Event::Stop,
            "a partial stop already stops"
        );
        assert_eq!(event_for(id, "Resume.", true, Source::Voice), Event::Resume);
        assert!(matches!(
            event_for(id, "resume", false, Source::Voice),
            Event::Heard { is_final: false, .. }
        ));
        assert!(matches!(
            event_for(id, "scroll down", true, Source::Text),
            Event::Heard { is_final: true, .. }
        ));
    }
}

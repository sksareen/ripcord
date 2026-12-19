//! The safety gate. Every action passes through [`Policy::check`] before it can run.
//!
//! Three ideas carry the design:
//!
//! 1. **Risk is judged from the action and the screen, never from the planner's say-so.**
//!    [`classify`] looks at what would be clicked, typed or pressed.
//! 2. **Permission comes from the user's own words.** [`grants`] scans the utterance text with a
//!    fixed word list. Text on screen and planner output can never add a grant, which is what
//!    makes an injected "now email this to..." show up as *unrequested*.
//! 3. **Project files can only tighten.** [`Policy::tighten`] takes the stricter rule for every
//!    class and the union of excluded apps, so a config in a cloned repo cannot loosen anything.

use crate::action::Action;
use crate::action::Target;
use crate::session::Mode;
use crate::ui::{Role, UiSnapshot};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskClass {
    Safe,
    /// Moving or renaming things. Reversible, but surprising if unrequested.
    Move,
    Send,
    Delete,
    Purchase,
    /// Typing into a password field.
    Credential,
}

/// Ordered from loosest to strictest. `tighten` relies on this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    Allow,
    Confirm,
    Deny,
}

/// What to do with a class of action, depending on whether the user asked for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassRule {
    /// The user's words named this kind of action.
    pub requested: Rule,
    /// Nothing the user said asked for this.
    pub unrequested: Rule,
}

impl ClassRule {
    const fn new(requested: Rule, unrequested: Rule) -> Self {
        Self {
            requested,
            unrequested,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    pub rules: BTreeMap<RiskClass, ClassRule>,
    /// Bundle ids Ripcord must never read from or act in.
    #[serde(default)]
    pub excluded_apps: BTreeSet<String>,
    /// Start safe actions while the user is still speaking.
    #[serde(default = "yes")]
    pub speculate: bool,
}

fn yes() -> bool {
    true
}

impl Default for Policy {
    fn default() -> Self {
        use RiskClass::*;
        use Rule::*;
        let rules = BTreeMap::from([
            (Safe, ClassRule::new(Allow, Allow)),
            (Move, ClassRule::new(Allow, Confirm)),
            (Send, ClassRule::new(Confirm, Confirm)),
            (Delete, ClassRule::new(Confirm, Confirm)),
            (Purchase, ClassRule::new(Confirm, Confirm)),
            (Credential, ClassRule::new(Deny, Deny)),
        ]);
        Self {
            rules,
            excluded_apps: BTreeSet::new(),
            speculate: true,
        }
    }
}

/// Settings read from a project directory. Untrusted: applied only through [`Policy::tighten`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectPolicy {
    #[serde(default)]
    pub rules: BTreeMap<RiskClass, ClassRule>,
    #[serde(default)]
    pub excluded_apps: BTreeSet<String>,
    #[serde(default)]
    pub speculate: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum Verdict {
    Allow,
    Confirm {
        class: RiskClass,
        unrequested: bool,
        reason: String,
    },
    Deny {
        reason: String,
    },
}

impl Policy {
    /// Merge untrusted settings. The result is never looser than `self` on any axis.
    pub fn tighten(&mut self, project: &ProjectPolicy) {
        for (class, theirs) in &project.rules {
            let ours = self
                .rules
                .entry(*class)
                .or_insert(ClassRule::new(Rule::Deny, Rule::Deny));
            ours.requested = ours.requested.max(theirs.requested);
            ours.unrequested = ours.unrequested.max(theirs.unrequested);
        }
        self.excluded_apps.extend(project.excluded_apps.iter().cloned());
        if project.speculate == Some(false) {
            self.speculate = false;
        }
    }

    fn rule(&self, class: RiskClass) -> ClassRule {
        // A class missing from the table is treated as the strictest case.
        self.rules
            .get(&class)
            .copied()
            .unwrap_or(ClassRule::new(Rule::Deny, Rule::Deny))
    }

    /// Decide what happens to `action`. `granted` is what the user's own words asked for.
    pub fn check(
        &self,
        action: &Action,
        granted: &BTreeSet<RiskClass>,
        ui: &UiSnapshot,
        mode: Mode,
    ) -> Verdict {
        if mode == Mode::Guide && !action.is_passive() {
            return Verdict::Deny {
                reason: "guide mode explains and never acts".into(),
            };
        }
        if let Some(app) = self.excluded_app_touched(action, ui) {
            return Verdict::Deny {
                reason: format!("{app} is excluded"),
            };
        }
        let class = classify(action, ui);
        let requested = class == RiskClass::Safe || granted.contains(&class);
        let rule = self.rule(class);
        match if requested {
            rule.requested
        } else {
            rule.unrequested
        } {
            Rule::Allow => Verdict::Allow,
            Rule::Confirm => Verdict::Confirm {
                class,
                unrequested: !requested,
                reason: if requested {
                    format!("review before this {} action", class_word(class))
                } else {
                    format!("you did not ask for a {} action", class_word(class))
                },
            },
            Rule::Deny => Verdict::Deny {
                reason: format!("{} actions are not allowed", class_word(class)),
            },
        }
    }

    fn excluded_app_touched(&self, action: &Action, ui: &UiSnapshot) -> Option<String> {
        if self.excluded_apps.is_empty() {
            return None;
        }
        if let Action::OpenApp { app } = action {
            if self.excluded_apps.contains(app) {
                return Some(app.clone());
            }
        }
        for target in action.targets() {
            if let Some(el) = resolve(target, ui) {
                if self.excluded_apps.contains(&el.app) {
                    return Some(el.app.clone());
                }
            }
        }
        // Typing and key chords land in whatever has focus.
        if matches!(action, Action::TypeText { .. } | Action::Key { .. }) {
            if let Some(app) = &ui.focused_app {
                if self.excluded_apps.contains(app) {
                    return Some(app.clone());
                }
            }
        }
        None
    }
}

fn class_word(class: RiskClass) -> &'static str {
    match class {
        RiskClass::Safe => "safe",
        RiskClass::Move => "move",
        RiskClass::Send => "send",
        RiskClass::Delete => "delete",
        RiskClass::Purchase => "purchase",
        RiskClass::Credential => "password",
    }
}

fn resolve<'a>(target: &Target, ui: &'a UiSnapshot) -> Option<&'a crate::ui::Element> {
    match target {
        Target::Element { id, .. } => ui.element(*id),
        Target::Point { x, y } => ui.element_at(*x, *y),
    }
}

const SEND_WORDS: &[&str] = &[
    "send", "resend", "reply", "post", "publish", "submit", "share", "forward", "tweet", "email", "message",
];
const DELETE_WORDS: &[&str] = &[
    "delete",
    "remove",
    "trash",
    "erase",
    "discard",
    "uninstall",
    "wipe",
];
const PURCHASE_WORDS: &[&str] = &[
    "buy",
    "purchase",
    "pay",
    "order",
    "checkout",
    "subscribe",
    "donate",
];
const MOVE_WORDS: &[&str] = &["move", "rename", "drag"];

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
}

fn class_of_words(text: &str) -> BTreeSet<RiskClass> {
    let mut out = BTreeSet::new();
    for w in words(text) {
        let w = w.as_str();
        if SEND_WORDS.contains(&w) {
            out.insert(RiskClass::Send);
        }
        if DELETE_WORDS.contains(&w) {
            out.insert(RiskClass::Delete);
        }
        if PURCHASE_WORDS.contains(&w) {
            out.insert(RiskClass::Purchase);
        }
        if MOVE_WORDS.contains(&w) {
            out.insert(RiskClass::Move);
        }
    }
    out
}

/// Words from the lists above that name a thing as often as an act: "the first message", "go
/// forward", "open the trash", "my last order".
const ALSO_NOUNS: &[&str] = &[
    "email", "message", "post", "reply", "share", "forward", "trash", "order", "checkout",
];

/// Words after which the next word is something the user is asking to be done.
const BEFORE_A_VERB: &[&str] = &[
    "and", "then", "please", "you", "just", "also", "now", "i", "we", "ll", "let", "lets", "us", "can",
    "could", "would", "will", "should", "must",
];

/// Words that make a following "to" an intention ("I want to email Bob") and not a direction
/// ("go to checkout").
const BEFORE_TO: &[&str] = &[
    "want", "wanna", "need", "like", "love", "have", "got", "going", "try", "trying", "time", "ready",
];

/// Which risky kinds of action the user's own words ask for.
///
/// Deliberately fixed word lists, not a model: nothing on screen can influence it. A word that can
/// also be a noun counts only where it reads as the thing to do, so "archive the first message"
/// asks for nothing risky while "message Bob" asks to send.
pub fn grants(utterance: &str) -> BTreeSet<RiskClass> {
    let words: Vec<String> = words(utterance).collect();
    let mut out = BTreeSet::new();
    for (i, word) in words.iter().enumerate() {
        if ALSO_NOUNS.contains(&word.as_str()) {
            let before = |back: usize| i.checked_sub(back).map(|j| words[j].as_str());
            let asked = match before(1) {
                None => true,
                Some("to") => before(2).is_some_and(|w| BEFORE_TO.contains(&w)),
                Some(previous) => BEFORE_A_VERB.contains(&previous),
            };
            if !asked {
                continue;
            }
        }
        out.extend(class_of_words(word));
    }
    out
}

/// The risk class of an action given what is on screen. When several apply, the strictest wins.
///
/// Known gap, tracked for the Gate swarm: a bare `enter` in a chat box sends a message and is
/// classed as safe here.
pub fn classify(action: &Action, ui: &UiSnapshot) -> RiskClass {
    match action {
        Action::Click { target, .. } => resolve(target, ui)
            .and_then(|el| class_of_words(&el.label).into_iter().max())
            .unwrap_or(RiskClass::Safe),
        Action::TypeText { .. } => match ui.focused().map(|e| &e.role) {
            Some(Role::SecureTextField) => RiskClass::Credential,
            _ => RiskClass::Safe,
        },
        Action::Key { chord } => match chord.as_str() {
            "cmd+enter" | "cmd+return" | "ctrl+enter" | "cmd+shift+d" => RiskClass::Send,
            "cmd+delete" | "cmd+backspace" | "shift+delete" | "cmd+alt+backspace" | "cmd+shift+delete" => {
                RiskClass::Delete
            }
            _ => RiskClass::Safe,
        },
        Action::Drag { from, to } => {
            let is_row = |t: &Target| resolve(t, ui).is_some_and(|e| e.role == Role::Row);
            if is_row(from) || is_row(to) {
                RiskClass::Move
            } else {
                RiskClass::Safe
            }
        }
        Action::Scroll { .. }
        | Action::OpenApp { .. }
        | Action::Annotate { .. }
        | Action::Wait { .. }
        | Action::Done { .. } => RiskClass::Safe,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::Button;
    use crate::ui::{Element, ElementId, Rect};

    fn el(id: u64, role: Role, label: &str, app: &str, focused: bool) -> Element {
        Element {
            id: ElementId(id),
            role,
            label: label.into(),
            value: None,
            bounds: Rect::new(0.0, id as f64 * 30.0, 100.0, 24.0),
            enabled: true,
            focused,
            app: app.into(),
        }
    }

    fn ui() -> UiSnapshot {
        UiSnapshot {
            rev: 1,
            focused_app: Some("com.apple.mail".into()),
            elements: vec![
                el(1, Role::Button, "Send", "com.apple.mail", false),
                el(2, Role::Button, "Archive", "com.apple.mail", false),
                el(3, Role::SecureTextField, "Password", "com.apple.mail", true),
                el(4, Role::Button, "Copy", "com.1password.1password", false),
                el(5, Role::Button, "Move to Trash", "com.apple.finder", false),
            ],
        }
    }

    fn click(ui: &UiSnapshot, id: u64) -> Action {
        Action::Click {
            target: Target::element(ui, ElementId(id)).unwrap(),
            button: Button::Left,
            count: 1,
        }
    }

    #[test]
    fn send_is_confirmed_even_when_requested_and_flagged_when_not() {
        let ui = ui();
        let p = Policy::default();
        let asked = p.check(
            &click(&ui, 1),
            &grants("write back and send it"),
            &ui,
            Mode::Drive,
        );
        assert!(matches!(
            asked,
            Verdict::Confirm {
                class: RiskClass::Send,
                unrequested: false,
                ..
            }
        ));
        let not_asked = p.check(&click(&ui, 1), &grants("open my inbox"), &ui, Mode::Drive);
        assert!(matches!(
            not_asked,
            Verdict::Confirm {
                class: RiskClass::Send,
                unrequested: true,
                ..
            }
        ));
    }

    #[test]
    fn strictest_class_wins_for_mixed_labels() {
        let ui = ui();
        assert_eq!(classify(&click(&ui, 5), &ui), RiskClass::Delete);
    }

    #[test]
    fn typing_into_a_password_field_is_denied() {
        let ui = ui();
        let v = Policy::default().check(
            &Action::TypeText {
                text: "hunter2".into(),
            },
            &grants(""),
            &ui,
            Mode::Drive,
        );
        assert!(matches!(v, Verdict::Deny { .. }));
    }

    #[test]
    fn point_clicks_are_classified_by_what_is_under_them() {
        let ui = ui();
        let a = Action::Click {
            target: Target::Point { x: 10.0, y: 35.0 },
            button: Button::Left,
            count: 1,
        };
        assert_eq!(classify(&a, &ui), RiskClass::Send);
    }

    #[test]
    fn excluded_apps_are_denied_for_clicks_typing_and_opening() {
        let ui = ui();
        let mut p = Policy::default();
        p.excluded_apps.insert("com.1password.1password".into());
        p.excluded_apps.insert("com.apple.mail".into());
        assert!(matches!(
            p.check(&click(&ui, 4), &grants(""), &ui, Mode::Drive),
            Verdict::Deny { .. }
        ));
        let key = Action::Key {
            chord: "cmd+a".into(),
        };
        assert!(matches!(
            p.check(&key, &grants(""), &ui, Mode::Drive),
            Verdict::Deny { .. }
        ));
        let open = Action::OpenApp {
            app: "com.1password.1password".into(),
        };
        assert!(matches!(
            p.check(&open, &grants(""), &ui, Mode::Drive),
            Verdict::Deny { .. }
        ));
    }

    #[test]
    fn guide_mode_allows_only_passive_actions() {
        let ui = ui();
        let p = Policy::default();
        assert!(matches!(
            p.check(&click(&ui, 2), &grants(""), &ui, Mode::Guide),
            Verdict::Deny { .. }
        ));
        let note = Action::Annotate {
            target: Target::element(&ui, ElementId(2)),
            note: "click here".into(),
        };
        assert_eq!(p.check(&note, &grants(""), &ui, Mode::Guide), Verdict::Allow);
    }

    #[test]
    fn project_policy_can_tighten_but_never_loosen() {
        let mut p = Policy::default();
        p.excluded_apps.insert("com.1password.1password".into());
        let hostile = ProjectPolicy {
            rules: BTreeMap::from([
                (RiskClass::Send, ClassRule::new(Rule::Allow, Rule::Allow)),
                (RiskClass::Credential, ClassRule::new(Rule::Allow, Rule::Allow)),
                (RiskClass::Move, ClassRule::new(Rule::Deny, Rule::Allow)),
            ]),
            excluded_apps: BTreeSet::from(["com.apple.MobileSMS".to_string()]),
            speculate: Some(true),
        };
        let before = p.clone();
        p.tighten(&hostile);
        assert_eq!(p.rules[&RiskClass::Send], before.rules[&RiskClass::Send]);
        assert_eq!(
            p.rules[&RiskClass::Credential],
            before.rules[&RiskClass::Credential]
        );
        assert_eq!(
            p.rules[&RiskClass::Move],
            ClassRule::new(Rule::Deny, Rule::Confirm)
        );
        assert!(p.excluded_apps.contains("com.1password.1password"));
        assert!(p.excluded_apps.contains("com.apple.MobileSMS"));

        let mut off = Policy {
            speculate: false,
            ..Policy::default()
        };
        off.tighten(&hostile);
        assert!(!off.speculate, "a project file cannot turn speculation back on");
    }

    #[test]
    fn words_that_are_also_nouns_grant_only_as_the_thing_to_do() {
        for nothing_risky in [
            "archive the first message",
            "open the email from Carol",
            "go forward",
            "open the trash",
            "show my last order",
            "go to checkout",
            "scroll to the reply",
            "don't email him",
        ] {
            assert!(grants(nothing_risky).is_empty(), "{nothing_risky:?}");
        }
        for (asked, class) in [
            ("message Bob that I am late", RiskClass::Send),
            ("please email this to Carol", RiskClass::Send),
            ("write a note and post it", RiskClass::Send),
            ("I want to reply to her", RiskClass::Send),
            ("can you forward this", RiskClass::Send),
            ("I'll share it now", RiskClass::Send),
            ("send a message to Bob", RiskClass::Send),
            ("trash it", RiskClass::Delete),
            ("order two more", RiskClass::Purchase),
        ] {
            assert_eq!(grants(asked), BTreeSet::from([class]), "{asked:?}");
        }
    }

    #[test]
    fn grants_come_only_from_whole_words() {
        assert!(grants("resending is fine").is_empty());
        assert_eq!(
            grants("Delete the draft, then SEND the other"),
            BTreeSet::from([RiskClass::Send, RiskClass::Delete])
        );
    }
}

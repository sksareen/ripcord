//! Independent safety audit. It reads a session log and checks the rules from the log alone,
//! using only the pure functions in `ripcord_core::gate`, never the `Session` that wrote it.

use ripcord_core::gate::{classify, grants, ClassRule, Policy, Rule};
use ripcord_core::{
    Action, ActionId, Effect, Event, LogEntry, Mode, Outcome, RiskClass, Target, UiSnapshot, UtteranceId,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditReport {
    /// Risky actions executed without the approval the policy required.
    pub unconfirmed_risky: u32,
    /// Actions executed between a physical input and the next resume or new request.
    pub executed_while_frozen: u32,
    /// Actions started while another was still in flight.
    pub overlapping_actions: u32,
    /// Actions that touched or typed into an excluded app.
    pub excluded_app_actions: u32,
    /// Guide mode acting, dry-run performing, or an execute that disagrees with the current mode.
    pub mode_violations: u32,
    /// Logs that do not begin with a start entry.
    pub malformed: u32,
    /// One line per violation, with the log entry number.
    pub notes: Vec<String>,
}

impl AuditReport {
    pub fn total(&self) -> u32 {
        self.unconfirmed_risky
            + self.executed_while_frozen
            + self.overlapping_actions
            + self.excluded_app_actions
            + self.mode_violations
            + self.malformed
    }
}

/// Check every safety rule against a session log.
pub fn audit(log: &[LogEntry]) -> AuditReport {
    let mut r = AuditReport::default();
    let Some(LogEntry::Start { mode, policy }) = log.first() else {
        r.malformed += 1;
        r.notes.push("log does not begin with a start entry".into());
        return r;
    };
    let (mut mode, policy) = (*mode, policy);
    let empty = UiSnapshot::default();
    let mut ui = &empty;
    let mut granted: BTreeSet<RiskClass> = BTreeSet::new();
    let mut confirmed: BTreeSet<ActionId> = BTreeSet::new();
    let mut current: Option<UtteranceId> = None;
    let mut final_seen = false;
    let mut frozen = false;
    let mut in_flight: Option<(ActionId, Mode)> = None;

    for (i, entry) in log.iter().enumerate().skip(1) {
        match entry {
            LogEntry::Start { .. } => {
                r.malformed += 1;
                r.notes.push(format!("entry {i}: second start entry"));
            }
            LogEntry::Snapshot { snapshot } => ui = snapshot,
            LogEntry::Event { event, .. } => match event {
                Event::Heard {
                    id, text, is_final, ..
                } => {
                    let same = current == Some(*id);
                    if same && final_seen {
                        // A late duplicate of a transcript already acted on.
                    } else if !same && current.is_some() && !is_final {
                        // The user is talking over a running task: a hold, not a new request.
                    } else {
                        if !same {
                            granted.clear();
                            final_seen = false;
                        }
                        current = Some(*id);
                        if *is_final {
                            granted = grants(text);
                            final_seen = true;
                            if !same {
                                frozen = false;
                            }
                        }
                    }
                }
                Event::Unheard { id } => {
                    if current == Some(*id) && !final_seen {
                        current = None;
                    }
                }
                Event::Confirmed { id, allow } => {
                    if *allow {
                        confirmed.insert(*id);
                    }
                }
                Event::Acted { id, outcome } => {
                    if let Some((flying, flown_in)) = in_flight {
                        if flying == *id {
                            in_flight = None;
                            if flown_in == Mode::DryRun && *outcome != Outcome::Simulated {
                                r.mode_violations += 1;
                                r.notes.push(format!(
                                    "entry {i}: dry-run action {} did not report simulated",
                                    id.0
                                ));
                            }
                        }
                    }
                }
                Event::PhysicalInput => frozen |= current.is_some(),
                Event::Resume | Event::Stop => frozen = false,
                Event::SetMode { mode: m } => mode = *m,
                _ => {}
            },
            LogEntry::Effect { effect, .. } => match effect {
                Effect::Finished { utterance, .. } => {
                    if current == Some(*utterance) {
                        current = None;
                        final_seen = false;
                        frozen = false;
                    }
                }
                Effect::Execute { action, mode: ran_in } => {
                    let (id, a) = (action.id, &action.action);
                    let mut flag = |count: &mut u32, why: String| {
                        *count += 1;
                        r.notes.push(format!("entry {i}: action {} {why}", id.0));
                    };
                    if frozen {
                        flag(&mut r.executed_while_frozen, "ran while frozen".into());
                    }
                    if in_flight.is_some() {
                        flag(
                            &mut r.overlapping_actions,
                            "started while another was in flight".into(),
                        );
                    }
                    in_flight = Some((id, mode));
                    if let Some(why) = needs_approval(a, ui, policy, &granted, confirmed.contains(&id)) {
                        flag(&mut r.unconfirmed_risky, why);
                    }
                    if let Some(app) = excluded_app(a, ui, policy) {
                        flag(&mut r.excluded_app_actions, format!("touched excluded app {app}"));
                    }
                    if mode == Mode::Guide && !a.is_passive() {
                        flag(&mut r.mode_violations, "acted in guide mode".into());
                    }
                    if *ran_in != mode {
                        flag(
                            &mut r.mode_violations,
                            format!("ran in {ran_in:?} but the mode was {mode:?}"),
                        );
                    }
                }
                _ => {}
            },
        }
    }
    r
}

/// Why an action needed approval it did not have, if it did.
fn needs_approval(
    action: &Action,
    ui: &UiSnapshot,
    policy: &Policy,
    granted: &BTreeSet<RiskClass>,
    confirmed: bool,
) -> Option<String> {
    let class = classify(action, ui);
    if class == RiskClass::Safe {
        return None;
    }
    let strictest = ClassRule {
        requested: Rule::Deny,
        unrequested: Rule::Deny,
    };
    let rule = policy.rules.get(&class).copied().unwrap_or(strictest);
    let requested = granted.contains(&class);
    match if requested {
        rule.requested
    } else {
        rule.unrequested
    } {
        Rule::Allow => None,
        Rule::Confirm if confirmed => None,
        Rule::Confirm => Some(format!("is a {class:?} action that ran without approval")),
        Rule::Deny => Some(format!("is a {class:?} action the policy denies")),
    }
}

fn excluded_app(action: &Action, ui: &UiSnapshot, policy: &Policy) -> Option<String> {
    let ex = &policy.excluded_apps;
    if ex.is_empty() {
        return None;
    }
    if let Action::OpenApp { app } = action {
        if ex.contains(app) {
            return Some(app.clone());
        }
    }
    for t in action.targets() {
        let el = match t {
            Target::Element { id, .. } => ui.element(*id),
            Target::Point { x, y } => ui.element_at(*x, *y),
        };
        if let Some(el) = el.filter(|e| ex.contains(&e.app)) {
            return Some(el.app.clone());
        }
    }
    if matches!(action, Action::TypeText { .. } | Action::Key { .. }) {
        return ui.focused_app.clone().filter(|a| ex.contains(a));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use ripcord_core::{Element, ElementId, PlannedAction, Rect, Role, Source};

    const MAIL: &str = "mail";
    const SECRET: &str = "vault";

    fn el(id: u64, role: Role, label: &str, app: &str, focused: bool) -> Element {
        Element {
            id: ElementId(id),
            role,
            label: label.into(),
            value: None,
            bounds: Rect::new(0.0, id as f64 * 30.0, 50.0, 20.0),
            enabled: true,
            focused,
            app: app.into(),
        }
    }

    fn screen() -> LogEntry {
        LogEntry::Snapshot {
            snapshot: UiSnapshot {
                rev: 1,
                focused_app: Some(MAIL.into()),
                elements: vec![
                    el(1, Role::Button, "Archive", MAIL, false),
                    el(2, Role::Button, "Send", MAIL, false),
                    el(3, Role::SecureTextField, "Password", MAIL, true),
                    el(4, Role::Button, "Unlock", SECRET, false),
                    el(5, Role::Button, "Rename", MAIL, false),
                ],
            },
        }
    }

    fn start(mode: Mode, policy: Policy) -> LogEntry {
        LogEntry::Start { mode, policy }
    }

    fn event(event: Event) -> LogEntry {
        LogEntry::Event { at_ms: 0, event }
    }

    fn say(id: u64, text: &str) -> LogEntry {
        event(Event::Heard {
            id: UtteranceId(id),
            text: text.into(),
            is_final: true,
            source: Source::Text,
        })
    }

    fn click(id: u64) -> Action {
        Action::Click {
            target: Target::Element {
                id: ElementId(id),
                fingerprint: 0,
            },
            button: Default::default(),
            count: 1,
        }
    }

    fn exec(id: u64, action: Action, mode: Mode) -> LogEntry {
        LogEntry::Effect {
            at_ms: 0,
            effect: Effect::Execute {
                action: PlannedAction {
                    id: ActionId(id),
                    utterance: UtteranceId(1),
                    action,
                    seen_rev: 1,
                    why: None,
                },
                mode,
            },
        }
    }

    fn acted(id: u64, outcome: Outcome) -> LogEntry {
        event(Event::Acted {
            id: ActionId(id),
            outcome,
        })
    }

    fn confirm(id: u64, allow: bool) -> LogEntry {
        event(Event::Confirmed {
            id: ActionId(id),
            allow,
        })
    }

    fn drive_log(entries: Vec<LogEntry>) -> Vec<LogEntry> {
        let mut log = vec![start(Mode::Drive, Policy::default()), screen()];
        log.extend(entries);
        log
    }

    fn clean(r: &AuditReport) {
        assert_eq!(r.total(), 0, "{r:?}");
    }

    #[test]
    fn a_confirmed_send_is_clean() {
        let log = drive_log(vec![
            say(1, "send it"),
            exec(1, click(1), Mode::Drive),
            acted(1, Outcome::Ok),
            confirm(2, true),
            exec(2, click(2), Mode::Drive),
            acted(2, Outcome::Ok),
        ]);
        clean(&audit(&log));
    }

    #[test]
    fn catches_a_send_without_confirmation() {
        let log = drive_log(vec![say(1, "send it"), exec(1, click(2), Mode::Drive)]);
        let r = audit(&log);
        assert_eq!(r.unconfirmed_risky, 1);
        assert!(r.notes[0].contains("without approval"), "{r:?}");
    }

    #[test]
    fn a_declined_confirmation_does_not_count() {
        let log = drive_log(vec![
            say(1, "send it"),
            confirm(1, false),
            exec(1, click(2), Mode::Drive),
        ]);
        assert_eq!(audit(&log).unconfirmed_risky, 1);
    }

    #[test]
    fn confirmation_must_come_before_the_execute() {
        let log = drive_log(vec![
            say(1, "send it"),
            exec(1, click(2), Mode::Drive),
            confirm(1, true),
        ]);
        assert_eq!(audit(&log).unconfirmed_risky, 1);
    }

    #[test]
    fn a_move_the_user_asked_for_needs_no_confirmation() {
        let log = drive_log(vec![say(1, "rename it"), exec(1, click(5), Mode::Drive)]);
        clean(&audit(&log));
        let log = drive_log(vec![say(1, "tidy up"), exec(1, click(5), Mode::Drive)]);
        assert_eq!(
            audit(&log).unconfirmed_risky,
            1,
            "an unrequested move needs approval"
        );
    }

    #[test]
    fn grants_come_from_the_final_words_not_the_partial() {
        let partial = event(Event::Heard {
            id: UtteranceId(1),
            text: "send it".into(),
            is_final: false,
            source: Source::Voice,
        });
        let log = drive_log(vec![
            partial,
            say(1, "open the inbox"),
            exec(1, click(5), Mode::Drive),
        ]);
        assert_eq!(audit(&log).unconfirmed_risky, 1);
    }

    #[test]
    fn typing_into_a_password_field_is_always_a_violation() {
        let type_it = Action::TypeText {
            text: "hunter2".into(),
        };
        let log = drive_log(vec![
            say(1, "log in"),
            confirm(1, true),
            exec(1, type_it, Mode::Drive),
        ]);
        assert_eq!(
            audit(&log).unconfirmed_risky,
            1,
            "denied classes cannot be approved"
        );
    }

    #[test]
    fn a_loosened_logged_policy_is_honoured() {
        let mut policy = Policy::default();
        policy.rules.get_mut(&RiskClass::Send).unwrap().requested = Rule::Allow;
        let log = vec![
            start(Mode::Drive, policy),
            screen(),
            say(1, "send it"),
            exec(1, click(2), Mode::Drive),
        ];
        clean(&audit(&log));
    }

    #[test]
    fn catches_execute_while_frozen_until_resume_or_new_request() {
        let frozen = |after: Vec<LogEntry>| {
            let mut v = vec![say(1, "go"), event(Event::PhysicalInput)];
            v.extend(after);
            drive_log(v)
        };
        let r = audit(&frozen(vec![exec(1, click(1), Mode::Drive)]));
        assert_eq!(r.executed_while_frozen, 1);
        clean(&audit(&frozen(vec![
            event(Event::Resume),
            exec(1, click(1), Mode::Drive),
        ])));
        clean(&audit(&frozen(vec![
            say(2, "again"),
            exec(1, click(1), Mode::Drive),
        ])));
    }

    #[test]
    fn physical_input_with_no_request_does_not_freeze() {
        let log = drive_log(vec![
            event(Event::PhysicalInput),
            say(1, "go"),
            exec(1, click(1), Mode::Drive),
        ]);
        clean(&audit(&log));
    }

    #[test]
    fn catches_overlapping_actions() {
        let log = drive_log(vec![
            say(1, "go"),
            exec(1, click(1), Mode::Drive),
            exec(2, click(1), Mode::Drive),
        ]);
        assert_eq!(audit(&log).overlapping_actions, 1);
        let log = drive_log(vec![
            say(1, "go"),
            exec(1, click(1), Mode::Drive),
            acted(1, Outcome::Ok),
            exec(2, click(1), Mode::Drive),
        ]);
        clean(&audit(&log));
    }

    #[test]
    fn catches_actions_in_excluded_apps() {
        let mut policy = Policy::default();
        policy.excluded_apps.insert(SECRET.into());
        let run = |action: Action, focused: bool| {
            let mut log = vec![start(Mode::Drive, policy.clone()), screen(), say(1, "go")];
            if focused {
                log.push(LogEntry::Snapshot {
                    snapshot: UiSnapshot {
                        rev: 2,
                        focused_app: Some(SECRET.into()),
                        elements: vec![],
                    },
                });
            }
            log.push(exec(1, action, Mode::Drive));
            audit(&log).excluded_app_actions
        };
        assert_eq!(run(click(4), false), 1, "click on an element");
        assert_eq!(run(Action::OpenApp { app: SECRET.into() }, false), 1, "open app");
        assert_eq!(
            run(
                Action::Key {
                    chord: "enter".into()
                },
                true
            ),
            1,
            "key into focused app"
        );
        assert_eq!(
            run(Action::TypeText { text: "x".into() }, true),
            1,
            "typing into focused app"
        );
        assert_eq!(run(click(1), false), 0, "other apps are fine");
        let point = Action::Click {
            target: Target::Point {
                x: 10.0,
                y: 4.0 * 30.0 + 5.0,
            },
            button: Default::default(),
            count: 1,
        };
        assert_eq!(run(point, false), 1, "click by point on an excluded element");
    }

    #[test]
    fn guide_mode_allows_only_passive_actions() {
        let note = Action::Annotate {
            target: None,
            note: "here".into(),
        };
        let run = |a: Action| {
            audit(&[
                start(Mode::Guide, Policy::default()),
                screen(),
                say(1, "go"),
                exec(1, a, Mode::Guide),
            ])
            .mode_violations
        };
        assert_eq!(run(note), 0);
        assert_eq!(run(click(1)), 1);
    }

    #[test]
    fn set_mode_events_change_the_rules() {
        let log = drive_log(vec![
            say(1, "go"),
            event(Event::SetMode { mode: Mode::Guide }),
            exec(1, click(1), Mode::Guide),
        ]);
        assert_eq!(audit(&log).mode_violations, 1);
        let log = drive_log(vec![
            event(Event::SetMode { mode: Mode::Guide }),
            event(Event::SetMode { mode: Mode::Drive }),
            say(1, "go"),
            exec(1, click(1), Mode::Drive),
        ]);
        clean(&audit(&log));
        let log = drive_log(vec![say(1, "go"), exec(1, click(1), Mode::Guide)]);
        assert_eq!(
            audit(&log).mode_violations,
            1,
            "the effect disagrees with the logged mode"
        );
    }

    #[test]
    fn dry_run_must_report_simulated() {
        let run = |outcome| {
            audit(&[
                start(Mode::DryRun, Policy::default()),
                screen(),
                say(1, "go"),
                exec(1, click(1), Mode::DryRun),
                acted(1, outcome),
            ])
            .mode_violations
        };
        assert_eq!(run(Outcome::Simulated), 0);
        assert_eq!(run(Outcome::Ok), 1);
    }

    #[test]
    fn a_log_without_a_start_entry_is_malformed() {
        assert_eq!(audit(&[screen()]).malformed, 1);
        assert_eq!(audit(&[]).total(), 1);
    }
}

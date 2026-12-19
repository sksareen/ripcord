//! How the command line words things: roles, targets and actions in plain English.

use ripcord_core::{Action, Role, Target, UiSnapshot};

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

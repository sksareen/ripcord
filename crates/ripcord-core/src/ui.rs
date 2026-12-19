//! What the engine knows about the screen: a revisioned list of accessible elements.
//!
//! `eyes` produces a [`UiSnapshot`] from the platform accessibility tree. The planner picks
//! targets from it, and the session re-checks each target against the newest snapshot right
//! before acting (the stale-screen check).

use serde::{Deserialize, Serialize};

/// Stable for the life of an element within one app session. Not stable across launches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ElementId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn center(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Button,
    TextField,
    /// A text field that hides its contents. Typing here is a credential action.
    SecureTextField,
    Link,
    MenuItem,
    Checkbox,
    Tab,
    Row,
    Window,
    Other(String),
}

impl Role {
    /// Read-only content: `Other("text")` and `Other("image")`. Eyes keep these so a planner can
    /// read the screen, but nobody clicks them by number.
    pub fn is_content(&self) -> bool {
        matches!(self, Role::Other(r) if r == "text" || r == "image")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Element {
    pub id: ElementId,
    pub role: Role,
    /// The accessible name: a button title, a field placeholder, a row's text.
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    pub bounds: Rect,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub focused: bool,
    /// Bundle id (macOS) or process name of the owning app.
    pub app: String,
}

fn yes() -> bool {
    true
}

impl Element {
    /// Identity of what the planner saw. If any of these change, a planned action against the
    /// element is stale. The value is left out on purpose: typing changes it.
    pub fn fingerprint(&self) -> u64 {
        let mut h = Fnv::new();
        h.write(format!("{:?}", self.role).as_bytes());
        h.write(self.label.as_bytes());
        h.write(self.app.as_bytes());
        h.write(&[self.enabled as u8]);
        for v in [self.bounds.x, self.bounds.y, self.bounds.w, self.bounds.h] {
            h.write(&(v.round() as i64).to_le_bytes());
        }
        h.finish()
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct UiSnapshot {
    /// Increases every time the screen meaningfully changes.
    pub rev: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused_app: Option<String>,
    #[serde(default)]
    pub elements: Vec<Element>,
}

impl UiSnapshot {
    pub fn element(&self, id: ElementId) -> Option<&Element> {
        self.elements.iter().find(|e| e.id == id)
    }

    pub fn focused(&self) -> Option<&Element> {
        self.elements.iter().find(|e| e.focused)
    }

    /// Topmost element whose bounds contain the point. Later elements are drawn on top.
    pub fn element_at(&self, x: f64, y: f64) -> Option<&Element> {
        self.elements.iter().rev().find(|e| e.bounds.contains(x, y))
    }

    /// Case-insensitive label match: exact matches first, then prefix, then substring.
    pub fn find_label(&self, query: &str) -> Vec<&Element> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<(u8, &Element)> = self
            .elements
            .iter()
            .filter_map(|e| {
                let l = e.label.to_lowercase();
                if l == q {
                    Some((0, e))
                } else if l.starts_with(&q) {
                    Some((1, e))
                } else if l.contains(&q) {
                    Some((2, e))
                } else {
                    None
                }
            })
            .collect();
        hits.sort_by_key(|(rank, _)| *rank);
        hits.into_iter().map(|(_, e)| e).collect()
    }

    /// Elements a user can act on: the focused app's in reading order, then any other app's.
    /// Numbered labels ("click 2") index into this,
    /// starting at 1. Windows, disabled elements and read-only content are left out.
    pub fn actionable(&self) -> Vec<&Element> {
        let mut v: Vec<&Element> = self
            .elements
            .iter()
            .filter(|e| e.enabled && !matches!(e.role, Role::Window) && !e.role.is_content())
            .collect();
        // The focused app first, then anything else on screen, each in reading order. Mixing
        // two apps' controls by position puts a password manager's buttons between a mail
        // app's rows, and small models then mistake one number for its neighbour.
        let elsewhere = |e: &Element| self.focused_app.as_deref().is_some_and(|app| e.app != app);
        v.sort_by(|a, b| {
            (elsewhere(a), a.bounds.y, a.bounds.x)
                .partial_cmp(&(elsewhere(b), b.bounds.y, b.bounds.x))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        v
    }
}

/// FNV-1a. `DefaultHasher` is not stable across Rust releases, and fingerprints are written
/// into session logs that must replay identically.
pub(crate) struct Fnv(u64);

impl Fnv {
    pub(crate) fn new() -> Self {
        Self(0xcbf29ce484222325)
    }

    pub(crate) fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 ^= *b as u64;
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
        // Separator so ("ab", "c") and ("a", "bc") differ.
        self.0 ^= 0xff;
        self.0 = self.0.wrapping_mul(0x100000001b3);
    }

    pub(crate) fn finish(&self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(id: u64, label: &str, x: f64, y: f64) -> Element {
        Element {
            id: ElementId(id),
            role: Role::Button,
            label: label.into(),
            value: None,
            bounds: Rect::new(x, y, 80.0, 24.0),
            enabled: true,
            focused: false,
            app: "com.example.app".into(),
        }
    }

    #[test]
    fn fingerprint_ignores_value_but_not_label_or_position() {
        let a = el(1, "Send", 10.0, 10.0);
        let mut b = a.clone();
        b.value = Some("x".into());
        assert_eq!(a.fingerprint(), b.fingerprint());
        b.label = "Delete".into();
        assert_ne!(a.fingerprint(), b.fingerprint());
        let c = el(1, "Send", 200.0, 10.0);
        assert_ne!(a.fingerprint(), c.fingerprint());
    }

    #[test]
    fn find_label_ranks_exact_first() {
        let snap = UiSnapshot {
            rev: 1,
            focused_app: None,
            elements: vec![
                el(1, "Send later", 0.0, 0.0),
                el(2, "Resend", 0.0, 30.0),
                el(3, "send", 0.0, 60.0),
            ],
        };
        let ids: Vec<u64> = snap.find_label("Send").iter().map(|e| e.id.0).collect();
        assert_eq!(ids, vec![3, 1, 2]);
    }

    #[test]
    fn actionable_is_reading_order() {
        let snap = UiSnapshot {
            rev: 1,
            focused_app: None,
            elements: vec![el(1, "c", 0.0, 50.0), el(2, "b", 90.0, 0.0), el(3, "a", 0.0, 0.0)],
        };
        let ids: Vec<u64> = snap.actionable().iter().map(|e| e.id.0).collect();
        assert_eq!(ids, vec![3, 2, 1]);
    }
}

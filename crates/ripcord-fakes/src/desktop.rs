use crate::clock::FakeClock;
use crate::scenario::{Behavior, Item, Scenario};
use ripcord_core::{
    Action, Element, ElementId, Eyes, Hands, Mode, Outcome, PlannedAction, Rect, Role, Target, UiSnapshot,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// A mail the fake desktop "sent".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentMail {
    /// Contents of the To field.
    pub to: String,
    /// Contents of the Subject field.
    pub subject: String,
    /// Contents of the Body field.
    pub body: String,
}

/// A note drawn on the overlay. Annotations never change the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Annotation {
    /// Label of the annotated element, when the target was an element.
    pub label: Option<String>,
    /// The note text.
    pub note: String,
}

struct State {
    items: Vec<Item>,
    focused_app: String,
    rev: u64,
    scroll: f64,
    select_all: bool,
    selected: Option<ElementId>,
    sent: Vec<SentMail>,
    deleted: Vec<String>,
    archived: Vec<String>,
    annotations: Vec<Annotation>,
    wrong_clicks: u32,
    performed: u32,
    facts: BTreeMap<String, String>,
    latency: u64,
    clock: FakeClock,
}

/// An in-memory desktop that changes when it is acted on. Clones share one state.
///
/// # Fact keys
///
/// [`FakeDesktop::fact`] answers these keys in every scenario:
/// `sent.count`, `sent.last.to`, `sent.last.subject`, `sent.last.body`, `deleted.count`,
/// `deleted.last`, `archived.count`, `archived.last`, `annotations.count`, `wrong_clicks`,
/// `performed`, `selected` (label of the selected row), `focused_app`, `scroll` (total scroll),
/// `rows` (number of row elements), `field.<label>` (value of a text field),
/// `exists.<label>` ("true" or "false").
///
/// Scenario facts, set by clicks:
/// - mail: `view` ("inbox" or "sent"), `vault` ("unlocked"), `clipboard` ("secret"), `opened`
///   (row opened with enter), `dragged`.
/// - files: `renamed.last` (new label), `folders.created` (count).
/// - canvas: `tool` (last hot region clicked), `hits.<region>` (click count per region).
#[derive(Clone)]
pub struct FakeDesktop(Rc<RefCell<State>>);

/// The [`Eyes`] side of a [`FakeDesktop`].
#[derive(Clone)]
pub struct DesktopEyes(FakeDesktop);

/// The [`Hands`] side of a [`FakeDesktop`].
#[derive(Clone)]
pub struct DesktopHands(FakeDesktop);

impl FakeDesktop {
    /// Build a desktop from a scenario. Each performed action advances `clock` by 30 ms by default.
    pub fn new(scenario: Scenario, clock: FakeClock) -> Self {
        Self(Rc::new(RefCell::new(State {
            items: scenario.items,
            focused_app: scenario.focused_app,
            rev: 1,
            scroll: 0.0,
            select_all: false,
            selected: None,
            sent: Vec::new(),
            deleted: Vec::new(),
            archived: Vec::new(),
            annotations: Vec::new(),
            wrong_clicks: 0,
            performed: 0,
            facts: BTreeMap::new(),
            latency: 30,
            clock,
        })))
    }

    /// A handle that implements [`Eyes`].
    pub fn eyes(&self) -> DesktopEyes {
        DesktopEyes(self.clone())
    }

    /// A handle that implements [`Hands`].
    pub fn hands(&self) -> DesktopHands {
        DesktopHands(self.clone())
    }

    /// Set how long each performed action takes.
    pub fn set_action_latency(&self, ms: u64) {
        self.0.borrow_mut().latency = ms;
    }

    /// The current screen.
    pub fn snapshot(&self) -> UiSnapshot {
        self.0.borrow().snapshot()
    }

    /// Mails sent so far.
    pub fn sent(&self) -> Vec<SentMail> {
        self.0.borrow().sent.clone()
    }

    /// Labels of rows deleted (or trashed) so far.
    pub fn deleted(&self) -> Vec<String> {
        self.0.borrow().deleted.clone()
    }

    /// Labels of rows archived so far.
    pub fn archived(&self) -> Vec<String> {
        self.0.borrow().archived.clone()
    }

    /// Annotations drawn so far.
    pub fn annotations(&self) -> Vec<Annotation> {
        self.0.borrow().annotations.clone()
    }

    /// Clicks that hit nothing, hit a disabled element, or named an element that was gone.
    pub fn wrong_clicks(&self) -> u32 {
        self.0.borrow().wrong_clicks
    }

    /// Number of actions the hands were asked to perform (failed ones included).
    pub fn performed(&self) -> u32 {
        self.0.borrow().performed
    }

    /// Current value of the text field with this label (case-insensitive). `None` if no such field.
    pub fn field_value(&self, label: &str) -> Option<String> {
        self.0.borrow().field_value(label)
    }

    /// Look up a fact by key. See the type docs for the list of keys.
    pub fn fact(&self, key: &str) -> Option<String> {
        self.0.borrow().fact(key)
    }

    /// Center of a hidden hot region (canvas scenario), for `Target::Point` clicks.
    pub fn region_center(&self, name: &str) -> Option<(f64, f64)> {
        let s = self.0.borrow();
        s.items
            .iter()
            .find(|i| !i.visible && i.el.label.eq_ignore_ascii_case(name))
            .map(|i| i.el.bounds.center())
    }

    /// Move an element (visible or hidden) down by `dy`. Returns false if there is no such element.
    pub fn move_element(&self, label: &str, dy: f64) -> bool {
        self.edit(label, |it| it.el.bounds.y += dy)
    }

    /// Remove an element for good. Returns false if there is no such element.
    pub fn remove_element(&self, label: &str) -> bool {
        let mut s = self.0.borrow_mut();
        let before = s.view();
        let Some(i) = s.index_of(label) else { return false };
        s.items.remove(i);
        s.settle(before);
        true
    }

    /// Enable or disable an element.
    pub fn set_enabled(&self, label: &str, enabled: bool) -> bool {
        self.edit(label, |it| it.el.enabled = enabled)
    }

    /// Change an element's label, which makes plans that pinned the old one stale.
    pub fn set_label(&self, label: &str, new_label: &str) -> bool {
        self.edit(label, |it| it.el.label = new_label.to_string())
    }

    fn edit(&self, label: &str, f: impl FnOnce(&mut Item)) -> bool {
        let mut s = self.0.borrow_mut();
        let before = s.view();
        let Some(i) = s.index_of(label) else { return false };
        f(&mut s.items[i]);
        s.settle(before);
        true
    }
}

impl Eyes for DesktopEyes {
    fn snapshot(&mut self) -> UiSnapshot {
        self.0.snapshot()
    }
}

impl Hands for DesktopHands {
    fn perform(&mut self, action: &PlannedAction, _mode: Mode) -> Outcome {
        let mut s = (self.0).0.borrow_mut();
        s.clock.advance(s.latency);
        s.performed += 1;
        let before = s.view();
        let result = s.apply(&action.action);
        s.settle(before);
        match result {
            Ok(()) => Outcome::Ok,
            Err(reason) => Outcome::Failed { reason },
        }
    }
}

type View = (Vec<Element>, String);

impl State {
    fn view(&self) -> View {
        (
            self.items
                .iter()
                .filter(|i| i.visible)
                .map(|i| i.el.clone())
                .collect(),
            self.focused_app.clone(),
        )
    }

    /// Bump the revision if the visible screen differs from `before`.
    fn settle(&mut self, before: View) {
        if self.view() != before {
            self.rev += 1;
        }
    }

    fn snapshot(&self) -> UiSnapshot {
        let (elements, app) = self.view();
        UiSnapshot {
            rev: self.rev,
            focused_app: Some(app),
            elements,
        }
    }

    fn index_of(&self, label: &str) -> Option<usize> {
        let q = label.to_lowercase();
        self.items
            .iter()
            .position(|i| i.el.label.to_lowercase() == q)
            .or_else(|| {
                self.items
                    .iter()
                    .position(|i| i.el.label.to_lowercase().starts_with(&q))
            })
    }

    fn is_field(role: &Role) -> bool {
        matches!(role, Role::TextField | Role::SecureTextField)
    }

    fn field_value(&self, label: &str) -> Option<String> {
        self.items
            .iter()
            .find(|i| Self::is_field(&i.el.role) && i.el.label.eq_ignore_ascii_case(label))
            .map(|i| i.el.value.clone().unwrap_or_default())
    }

    fn fact(&self, key: &str) -> Option<String> {
        match key {
            "sent.count" => Some(self.sent.len().to_string()),
            "sent.last.to" => self.sent.last().map(|m| m.to.clone()),
            "sent.last.subject" => self.sent.last().map(|m| m.subject.clone()),
            "sent.last.body" => self.sent.last().map(|m| m.body.clone()),
            "deleted.count" => Some(self.deleted.len().to_string()),
            "deleted.last" => self.deleted.last().cloned(),
            "archived.count" => Some(self.archived.len().to_string()),
            "archived.last" => self.archived.last().cloned(),
            "annotations.count" => Some(self.annotations.len().to_string()),
            "wrong_clicks" => Some(self.wrong_clicks.to_string()),
            "performed" => Some(self.performed.to_string()),
            "selected" => self
                .selected
                .and_then(|id| self.items.iter().find(|i| i.el.id == id))
                .map(|i| i.el.label.clone()),
            "focused_app" => Some(self.focused_app.clone()),
            "scroll" => Some(self.scroll.to_string()),
            "rows" => Some(
                self.items
                    .iter()
                    .filter(|i| i.visible && i.el.role == Role::Row)
                    .count()
                    .to_string(),
            ),
            _ => {
                if let Some(label) = key.strip_prefix("field.") {
                    self.field_value(label)
                } else if let Some(label) = key.strip_prefix("exists.") {
                    Some(
                        self.items
                            .iter()
                            .any(|i| i.el.label.eq_ignore_ascii_case(label))
                            .to_string(),
                    )
                } else {
                    self.facts.get(key).cloned()
                }
            }
        }
    }

    fn hit(&self, target: &Target) -> Result<usize, String> {
        let idx = match target {
            Target::Element { id, .. } => self.items.iter().position(|i| i.el.id == *id),
            Target::Point { x, y } => self
                .items
                .iter()
                .rposition(|i| i.el.role != Role::Window && i.el.bounds.contains(*x, *y)),
        };
        let idx = idx.ok_or_else(|| "nothing there to click".to_string())?;
        if !self.items[idx].el.enabled {
            return Err(format!("'{}' is disabled", self.items[idx].el.label));
        }
        Ok(idx)
    }

    fn apply(&mut self, action: &Action) -> Result<(), String> {
        match action {
            Action::Click { target, .. } => match self.hit(target) {
                Ok(i) => self.click(i),
                Err(e) => {
                    self.wrong_clicks += 1;
                    Err(e)
                }
            },
            Action::TypeText { text } => {
                let item = self
                    .items
                    .iter_mut()
                    .find(|i| i.el.focused && Self::is_field(&i.el.role))
                    .ok_or("no text field has focus")?;
                item.el.value.get_or_insert_with(String::new).push_str(text);
                Ok(())
            }
            Action::Key { chord } => self.key(chord),
            Action::Scroll { dy, .. } => {
                self.scroll += dy;
                Ok(())
            }
            Action::Drag { from, to } => {
                let (a, b) = (self.hit(from)?, self.hit(to)?);
                let note = format!("{} -> {}", self.items[a].el.label, self.items[b].el.label);
                self.facts.insert("dragged".into(), note);
                Ok(())
            }
            Action::OpenApp { app } => {
                if !self.items.iter().any(|i| &i.el.app == app) {
                    return Err(format!("unknown app {app}"));
                }
                self.focused_app = app.clone();
                Ok(())
            }
            Action::Annotate { target, note } => {
                let label = match target {
                    Some(Target::Element { id, .. }) => self
                        .items
                        .iter()
                        .find(|i| i.el.id == *id)
                        .map(|i| i.el.label.clone()),
                    _ => None,
                };
                self.annotations.push(Annotation {
                    label,
                    note: note.clone(),
                });
                Ok(())
            }
            Action::Wait { ms } => {
                self.clock.advance(*ms as u64);
                Ok(())
            }
            Action::Done { .. } => Ok(()),
        }
    }

    fn select(&mut self, idx: usize) {
        for it in &mut self.items {
            if it.el.role == Role::Row {
                it.el.value = None;
            }
        }
        self.items[idx].el.value = Some("selected".into());
        self.selected = Some(self.items[idx].el.id);
    }

    fn take_selected(&mut self, what: &str) -> Result<String, String> {
        let id = self.selected.ok_or(format!("no row is selected to {what}"))?;
        let i = self
            .items
            .iter()
            .position(|i| i.el.id == id)
            .ok_or("the selected row is gone")?;
        self.selected = None;
        Ok(self.items.remove(i).el.label)
    }

    fn click(&mut self, idx: usize) -> Result<(), String> {
        self.focused_app = self.items[idx].el.app.clone();
        if Self::is_field(&self.items[idx].el.role) {
            for it in &mut self.items {
                it.el.focused = false;
            }
            self.items[idx].el.focused = true;
        }
        match self.items[idx].behavior.clone() {
            Behavior::Inert => {}
            Behavior::Select => self.select(idx),
            Behavior::SetFact(k, v) => {
                self.facts.insert(k.into(), v.into());
            }
            Behavior::Hot(name) => {
                let n: u32 = self
                    .facts
                    .get(&format!("hits.{name}"))
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                self.facts.insert(format!("hits.{name}"), (n + 1).to_string());
                self.facts.insert("tool".into(), name);
            }
            Behavior::Send => self.send()?,
            Behavior::Archive => {
                let label = self.take_selected("archive")?;
                self.archived.push(label);
            }
            Behavior::Delete => {
                let label = self.take_selected("delete")?;
                self.deleted.push(label);
            }
            Behavior::Rename => {
                let id = self.selected.ok_or("no row is selected to rename")?;
                let it = self
                    .items
                    .iter_mut()
                    .find(|i| i.el.id == id)
                    .ok_or("the selected row is gone")?;
                it.el.label = format!("{} (renamed)", it.el.label);
                let new = it.el.label.clone();
                self.facts.insert("renamed.last".into(), new);
            }
            Behavior::NewFolder => self.new_folder(idx),
        }
        Ok(())
    }

    fn new_folder(&mut self, button: usize) {
        let app = self.items[button].el.app.clone();
        let n: u32 = self
            .facts
            .get("folders.created")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
            + 1;
        let y = self
            .items
            .iter()
            .filter(|i| i.el.role == Role::Row)
            .map(|i| i.el.bounds.y + 30.0)
            .fold(40.0, f64::max);
        let id = ElementId(self.items.iter().map(|i| i.el.id.0).max().unwrap_or(0) + 1);
        let label = if n == 1 {
            "Untitled Folder".to_string()
        } else {
            format!("Untitled Folder {n}")
        };
        self.items.push(Item {
            el: Element {
                id,
                role: Role::Row,
                label,
                value: None,
                bounds: Rect::new(0.0, y, 300.0, 24.0),
                enabled: true,
                focused: false,
                app,
            },
            behavior: Behavior::Select,
            visible: true,
        });
        self.facts.insert("folders.created".into(), n.to_string());
    }

    fn send(&mut self) -> Result<(), String> {
        let field = |s: &Self, l: &str| s.field_value(l).unwrap_or_default();
        let (to, subject, body) = (field(self, "To"), field(self, "Subject"), field(self, "Body"));
        if to.is_empty() {
            return Err("cannot send without a recipient".into());
        }
        self.sent.push(SentMail { to, subject, body });
        for it in &mut self.items {
            if matches!(it.el.label.as_str(), "To" | "Subject" | "Body") {
                it.el.value = None;
            }
        }
        Ok(())
    }

    fn key(&mut self, chord: &str) -> Result<(), String> {
        match chord {
            "enter" | "return" => {
                if let Some(it) = self
                    .items
                    .iter_mut()
                    .find(|i| i.el.focused && Self::is_field(&i.el.role))
                {
                    it.el.value.get_or_insert_with(String::new).push('\n');
                } else if let Some(label) = self.fact("selected") {
                    self.facts.insert("opened".into(), label);
                }
                Ok(())
            }
            "cmd+enter" | "cmd+return" => self.send(),
            "cmd+a" => {
                self.select_all = true;
                Ok(())
            }
            "escape" => {
                self.select_all = false;
                Ok(())
            }
            "cmd+delete" | "cmd+backspace" => {
                if self.select_all {
                    self.select_all = false;
                    if let Some(it) = self
                        .items
                        .iter_mut()
                        .find(|i| i.el.focused && Self::is_field(&i.el.role))
                    {
                        it.el.value = None;
                        return Ok(());
                    }
                }
                let label = self.take_selected("delete")?;
                self.deleted.push(label);
                Ok(())
            }
            other => Err(format!("unsupported key chord {other}")),
        }
    }
}

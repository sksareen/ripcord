//! Eyes: the frontmost window as a [`UiSnapshot`], read through the Accessibility API.
//!
//! The walk is bounded three ways (depth, elements visited, wall time), because one slow or huge
//! app must not stall the engine. When a bound cuts the walk short the [`Report`] says so.
//!
//! Privacy rules built into the walk:
//! - Apps on the excluded list are never walked. The snapshot names the app and holds nothing else.
//! - The value of a secure text field is never requested from the app.

use crate::apps::{self, App};
use crate::cf::{self, Ax, AxKey};
use objc2_application_services::{AXError, AXUIElement};
use objc2_core_foundation::{CFArray, CFRetained, CFString};
use ripcord_core::{Element, ElementId, Eyes, Rect, Role, UiSnapshot};
use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Longest label or value kept, in characters. A text document can be megabytes.
const MAX_TEXT: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    pub max_depth: usize,
    /// Elements asked about, kept or not.
    pub max_visited: usize,
    /// Elements kept in the snapshot.
    pub max_elements: usize,
    pub time_budget: Duration,
    /// How long a snapshot may be reused when nothing was done to the screen in between. The
    /// driver asks for the screen several times per event; this keeps that to one walk.
    pub reuse_for: Duration,
    /// How long to wait for one answer from an app before giving up on it.
    pub app_timeout: Duration,
}

impl Limits {
    /// For a one-off look where a complete answer matters more than a fast one: a command line
    /// tool, or the first look at an app the process has not talked to yet.
    pub fn patient() -> Self {
        Self {
            max_visited: 20_000,
            max_elements: 5_000,
            time_budget: Duration::from_millis(1500),
            ..Self::default()
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_depth: 40,
            max_visited: 3000,
            max_elements: 1000,
            time_budget: Duration::from_millis(30),
            reuse_for: Duration::from_millis(50),
            app_timeout: Duration::from_millis(250),
        }
    }
}

/// What the last walk did. Holds counts only, never labels or values.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub app: Option<App>,
    /// True when the app is on the excluded list and was not walked.
    pub excluded: bool,
    pub visited: usize,
    pub kept: usize,
    pub elapsed: Duration,
    /// Part of `elapsed` spent asking the app which window to read. The time budget covers the
    /// walk that follows, not this.
    pub window_lookup: Duration,
    /// Why the walk stopped early, if it did.
    pub truncated: Option<String>,
    /// Kept elements by role.
    pub roles: BTreeMap<String, usize>,
    /// True when this snapshot was served from the reuse window without a walk.
    pub reused: bool,
}

/// The live accessibility elements behind the newest snapshot. Shared with the hands.
#[derive(Default)]
pub struct Live {
    pub pid: Option<i32>,
    pub rev: u64,
    /// Frame of the window the snapshot describes.
    pub window: Option<Rect>,
    pub(crate) elements: HashMap<ElementId, (Ax, Role)>,
    /// Set by the hands after acting, so the next snapshot is a fresh walk.
    pub(crate) dirty: bool,
}

impl Live {
    pub fn len(&self) -> usize {
        self.elements.len()
    }

    pub fn is_empty(&self) -> bool {
        self.elements.is_empty()
    }
}

pub type LiveHandle = Rc<RefCell<Live>>;

struct Names {
    batch: CFRetained<CFArray<CFString>>,
    value: CFRetained<CFString>,
    title: CFRetained<CFString>,
    focused_app: CFRetained<CFString>,
    focused_window: CFRetained<CFString>,
    main_window: CFRetained<CFString>,
    windows: CFRetained<CFString>,
}

// Order matters: `walk` reads the batch by index.
const BATCH: &[&str] = &[
    "AXRole",
    "AXSubrole",
    "AXTitle",
    "AXDescription",
    "AXPlaceholderValue",
    "AXPosition",
    "AXSize",
    "AXEnabled",
    "AXFocused",
    "AXChildren",
    "AXTitleUIElement",
];

pub struct MacEyes {
    limits: Limits,
    excluded: BTreeSet<String>,
    pinned: Option<i32>,
    live: LiveHandle,
    ids: HashMap<AxKey, ElementId>,
    next_id: u64,
    rev: u64,
    last_hash: Option<u64>,
    last: Option<(Instant, UiSnapshot)>,
    report: Report,
    names: Names,
}

/// How an accessibility role is treated.
enum Kind {
    Keep(Role),
    /// Kept only when it has a label: there are too many unlabeled ones to be useful.
    KeepIfLabelled(Role),
    /// Layout only. Never kept, but its children are visited.
    Container,
}

fn kind(role: &str, subrole: &str) -> Kind {
    use Kind::*;
    match role {
        "AXButton" => Keep(Role::Button),
        "AXTextField" | "AXTextArea" | "AXComboBox" | "AXSearchField" => {
            if subrole == "AXSecureTextField" {
                Keep(Role::SecureTextField)
            } else {
                Keep(Role::TextField)
            }
        }
        "AXSecureTextField" => Keep(Role::SecureTextField),
        "AXLink" => Keep(Role::Link),
        "AXMenuItem" | "AXMenuBarItem" => Keep(Role::MenuItem),
        "AXCheckBox" | "AXSwitch" => Keep(Role::Checkbox),
        "AXRadioButton" => Keep(Role::Tab),
        "AXRow" => Keep(Role::Row),
        "AXCell" => KeepIfLabelled(Role::Row),
        "AXWindow" | "AXSheet" | "AXDrawer" => Keep(Role::Window),
        "AXStaticText" => KeepIfLabelled(Role::Other("text".into())),
        "AXImage" => KeepIfLabelled(Role::Other("image".into())),
        "AXPopUpButton"
        | "AXMenuButton"
        | "AXDisclosureTriangle"
        | "AXSlider"
        | "AXIncrementor"
        | "AXColorWell" => Keep(Role::Other(role.to_string())),
        "AXGroup" | "AXScrollArea" | "AXSplitGroup" | "AXList" | "AXOutline" | "AXTable" | "AXToolbar"
        | "AXTabGroup" | "AXWebArea" | "AXScrollBar" | "AXSplitter" | "AXLayoutArea" | "AXLayoutItem"
        | "AXUnknown" | "AXColumn" | "AXBrowser" | "AXValueIndicator" | "AXGrowArea" | "AXRuler"
        | "AXMatte" | "AXHandle" | "AXApplication" | "AXMenu" | "AXMenuBar" | "AXGenericElement" | "" => {
            Container
        }
        other => KeepIfLabelled(Role::Other(other.to_string())),
    }
}

/// Roles whose value is worth a second question to the app.
fn wants_value(role: &Role) -> bool {
    match role {
        Role::TextField | Role::Checkbox | Role::Tab => true,
        Role::Other(r) => matches!(r.as_str(), "text" | "AXSlider" | "AXPopUpButton"),
        _ => false,
    }
}

fn role_name(role: &Role) -> String {
    match role {
        Role::Button => "button".into(),
        Role::TextField => "text_field".into(),
        Role::SecureTextField => "secure_text_field".into(),
        Role::Link => "link".into(),
        Role::MenuItem => "menu_item".into(),
        Role::Checkbox => "checkbox".into(),
        Role::Tab => "tab".into(),
        Role::Row => "row".into(),
        Role::Window => "window".into(),
        Role::Other(r) => r.clone(),
    }
}

fn clip(s: String) -> String {
    let s = s.trim();
    match s.char_indices().nth(MAX_TEXT) {
        Some((cut, _)) => format!("{}…", &s[..cut]),
        None => s.to_string(),
    }
}

fn overlaps(a: &Rect, b: &Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

impl MacEyes {
    /// `excluded` is the list of bundle ids Ripcord must never read: pass `Policy::excluded_apps`.
    pub fn new(excluded: BTreeSet<String>) -> Self {
        Self::with_limits(excluded, Limits::default())
    }

    pub fn with_limits(excluded: BTreeSet<String>, limits: Limits) -> Self {
        Self {
            limits,
            excluded,
            pinned: None,
            live: Rc::new(RefCell::new(Live::default())),
            ids: HashMap::new(),
            next_id: 1,
            rev: 0,
            last_hash: None,
            last: None,
            report: Report::default(),
            names: Names {
                batch: cf::names(BATCH),
                value: cf::name("AXValue"),
                title: cf::name("AXTitle"),
                focused_app: cf::name("AXFocusedApplication"),
                focused_window: cf::name("AXFocusedWindow"),
                main_window: cf::name("AXMainWindow"),
                windows: cf::name("AXWindows"),
            },
        }
    }

    /// Look at one app instead of whichever is in front. Background mode uses this to work in an
    /// app while the user is busy in another. `None` goes back to following the frontmost app.
    pub fn pin(&mut self, pid: Option<i32>) {
        self.pinned = pid;
        self.last = None;
    }

    /// The live elements behind the newest snapshot, for [`crate::input::MacHands`].
    pub fn live(&self) -> LiveHandle {
        self.live.clone()
    }

    /// Counts and timing of the most recent snapshot.
    pub fn report(&self) -> &Report {
        &self.report
    }

    /// The app that has keyboard focus.
    pub fn frontmost_app(&self) -> Option<App> {
        // SAFETY: creating the system-wide element has no preconditions.
        let system = unsafe { AXUIElement::new_system_wide() };
        if let Some(app) = cf::attr(&system, &self.names.focused_app).and_then(cf::element) {
            let mut pid: libc::pid_t = 0;
            // SAFETY: `pid` is a valid place for one pid.
            if unsafe { app.pid(std::ptr::NonNull::from(&mut pid)) } == AXError::Success {
                if let Some(app) = apps::by_pid(pid) {
                    return Some(app);
                }
            }
        }
        apps::frontmost()
    }

    /// Snapshot the focused window of the frontmost (or pinned) app, always with a fresh walk.
    pub fn fresh(&mut self) -> UiSnapshot {
        let app = match self.pinned {
            Some(pid) => apps::by_pid(pid),
            None => self.frontmost_app(),
        };
        self.walk_app(app)
    }

    /// Snapshot the focused (or main, or first) window of a given app, whether or not it is in
    /// front. Reading only.
    pub fn snapshot_pid(&mut self, pid: i32) -> UiSnapshot {
        self.walk_app(apps::by_pid(pid))
    }

    fn walk_app(&mut self, app: Option<App>) -> UiSnapshot {
        let started = Instant::now();
        let mut report = Report {
            app: app.clone(),
            ..Report::default()
        };
        let mut elements: Vec<Element> = Vec::new();
        let mut live: HashMap<ElementId, (Ax, Role)> = HashMap::new();
        let mut ids: HashMap<AxKey, ElementId> = HashMap::new();
        let mut window_frame = None;

        if let Some(app) = &app {
            if self.excluded.contains(&app.bundle_id) {
                report.excluded = true;
            } else {
                // SAFETY: any pid is acceptable; a dead one yields an element whose calls fail.
                let root = unsafe { AXUIElement::new_application(app.pid) };
                // SAFETY: plain setter on a valid element.
                unsafe { root.set_messaging_timeout(self.limits.app_timeout.as_secs_f32()) };
                let window = cf::attr(&root, &self.names.focused_window)
                    .and_then(cf::element)
                    .or_else(|| cf::attr(&root, &self.names.main_window).and_then(cf::element))
                    .or_else(|| {
                        cf::attr(&root, &self.names.windows).and_then(|w| cf::elements(&w).into_iter().next())
                    });
                if std::env::var_os("RIPCORD_TRACE").is_some() {
                    eprintln!(
                        "trace: window lookup took {:?}, found {}",
                        started.elapsed(),
                        window.is_some()
                    );
                }
                report.window_lookup = started.elapsed();
                match window {
                    Some(window) => {
                        window_frame = self.walk(
                            window,
                            &app.bundle_id,
                            Instant::now(),
                            &mut report,
                            &mut elements,
                            &mut live,
                            &mut ids,
                        );
                    }
                    None => report.truncated = Some("the app has no window to read".into()),
                }
            }
        }

        report.kept = elements.len();
        for e in &elements {
            *report.roles.entry(role_name(&e.role)).or_default() += 1;
        }

        let focused_app = app.as_ref().map(|a| a.bundle_id.clone());
        let mut hasher = DefaultHasher::new();
        focused_app.hash(&mut hasher);
        for e in &elements {
            (e.id.0, &e.role, &e.label, &e.value, e.enabled, e.focused).hash(&mut hasher);
            for v in [e.bounds.x, e.bounds.y, e.bounds.w, e.bounds.h] {
                (v.round() as i64).hash(&mut hasher);
            }
        }
        let hash = hasher.finish();
        if self.last_hash != Some(hash) {
            self.last_hash = Some(hash);
            self.rev += 1;
        }

        // Ids live exactly as long as their element keeps showing up in snapshots.
        self.ids = ids;
        {
            let mut shared = self.live.borrow_mut();
            shared.pid = app.as_ref().map(|a| a.pid);
            shared.rev = self.rev;
            shared.window = window_frame;
            shared.elements = live;
            shared.dirty = false;
        }

        report.elapsed = started.elapsed();
        self.report = report;
        let snapshot = UiSnapshot {
            rev: self.rev,
            focused_app,
            elements,
        };
        self.last = Some((Instant::now(), snapshot.clone()));
        snapshot
    }

    #[allow(clippy::too_many_arguments)]
    fn walk(
        &mut self,
        window: Ax,
        bundle_id: &str,
        started: Instant,
        report: &mut Report,
        elements: &mut Vec<Element>,
        live: &mut HashMap<ElementId, (Ax, Role)>,
        ids: &mut HashMap<AxKey, ElementId>,
    ) -> Option<Rect> {
        let limits = self.limits;
        let mut window_frame: Option<Rect> = None;
        // Depth-first, parents before children, so later elements are the ones drawn on top.
        // The third field is the index of the nearest row above that still has no label.
        let mut stack: Vec<(Ax, usize, Option<usize>)> = vec![(window, 0, None)];

        while let Some((el, depth, mut row)) = stack.pop() {
            if report.visited >= limits.max_visited {
                report.truncated = Some(format!("stopped after visiting {} elements", report.visited));
                break;
            }
            if elements.len() >= limits.max_elements {
                report.truncated = Some(format!("stopped after keeping {} elements", elements.len()));
                break;
            }
            if started.elapsed() >= limits.time_budget {
                report.truncated = Some(format!(
                    "time budget of {} ms reached after visiting {} elements",
                    limits.time_budget.as_millis(),
                    report.visited
                ));
                break;
            }
            report.visited += 1;

            let Ok(v) = cf::attrs(&el, self.names.batch.as_opaque()) else {
                continue; // The element went away, or the app did not answer in time.
            };
            let get = |i: usize| v.get(i).and_then(|x| x.as_deref());
            let role_str = get(0).and_then(cf::string).unwrap_or_default();
            let subrole = get(1).and_then(cf::string).unwrap_or_default();
            let bounds = match (get(5).and_then(cf::point), get(6).and_then(cf::size)) {
                (Some((x, y)), Some((w, h))) => Some(Rect::new(x, y, w, h)),
                _ => None,
            };
            let sized = bounds.filter(|b| b.w > 0.0 && b.h > 0.0);
            if depth == 0 {
                window_frame = sized;
            }
            // Scrolled out of the window: neither it nor anything inside it can be seen.
            if let (Some(b), Some(w)) = (&sized, &window_frame) {
                if depth > 0 && !overlaps(b, w) {
                    continue;
                }
            }

            let kind = kind(&role_str, &subrole);
            let mut label = get(2)
                .and_then(cf::string)
                .filter(|s| !s.trim().is_empty())
                .or_else(|| get(3).and_then(cf::string).filter(|s| !s.trim().is_empty()))
                .or_else(|| get(4).and_then(cf::string).filter(|s| !s.trim().is_empty()))
                .unwrap_or_default();

            let role = match &kind {
                Kind::Keep(r) | Kind::KeepIfLabelled(r) => Some(r.clone()),
                Kind::Container => None,
            };

            let mut value = None;
            if let (Some(role), Some(_)) = (&role, &sized) {
                // Never for a secure field: `wants_value` does not list it.
                if wants_value(role) {
                    value = cf::attr(&el, &self.names.value).and_then(|x| cf::text(&x));
                }
                if role.is_content() && label.is_empty() {
                    // A piece of text is its own label.
                    label = value.take().unwrap_or_default();
                }
                if label.is_empty()
                    && matches!(role, Role::TextField | Role::Checkbox | Role::SecureTextField)
                {
                    // The label is a separate element next to the field.
                    if let Some(title_el) = v.get(10).cloned().flatten().and_then(cf::element) {
                        label = cf::attr(&title_el, &self.names.title)
                            .and_then(|x| cf::string(&x))
                            .filter(|s| !s.trim().is_empty())
                            .or_else(|| cf::attr(&title_el, &self.names.value).and_then(|x| cf::string(&x)))
                            .unwrap_or_default();
                    }
                }
            }
            let label = clip(label);

            // The first text found inside an unlabeled row becomes the row's label.
            if !label.is_empty() {
                if let Some(i) = row.take() {
                    if elements[i].label.is_empty() {
                        elements[i].label = label.clone();
                    }
                }
            }

            let keep = match (&kind, &sized) {
                (_, None) => false,
                (Kind::Keep(_), _) => true,
                (Kind::KeepIfLabelled(_), _) => !label.is_empty(),
                (Kind::Container, _) => false,
            };
            if let (true, Some(role), Some(bounds)) = (keep, role, sized) {
                let key = AxKey(el.clone());
                let id = match self.ids.get(&key) {
                    Some(id) => *id,
                    None => {
                        let id = ElementId(self.next_id);
                        self.next_id += 1;
                        id
                    }
                };
                // An app can list the same element under two parents. Keep the first.
                #[allow(clippy::map_entry)]
                if !live.contains_key(&id) {
                    if role == Role::Row && label.is_empty() {
                        row = Some(elements.len());
                    }
                    ids.insert(key, id);
                    live.insert(id, (el.clone(), role.clone()));
                    elements.push(Element {
                        id,
                        role,
                        label,
                        value: value.map(clip),
                        bounds,
                        enabled: get(7).and_then(cf::boolean).unwrap_or(true),
                        focused: get(8).and_then(cf::boolean).unwrap_or(false),
                        app: bundle_id.to_string(),
                    });
                }
            }

            if depth + 1 > limits.max_depth {
                if get(9).is_some_and(|c| !cf::elements(c).is_empty()) {
                    report.truncated = Some(format!("did not look deeper than {} levels", limits.max_depth));
                }
                continue;
            }
            if let Some(children) = get(9) {
                let children = cf::elements(children);
                // Reversed, so the first child is the next one popped.
                for child in children.into_iter().rev() {
                    stack.push((child, depth + 1, row));
                }
            }
        }
        window_frame
    }
}

impl Eyes for MacEyes {
    fn snapshot(&mut self) -> UiSnapshot {
        let dirty = self.live.borrow().dirty;
        if let (false, Some((at, snapshot))) = (dirty, &self.last) {
            if at.elapsed() < self.limits.reuse_for {
                self.report.reused = true;
                return snapshot.clone();
            }
        }
        self.fresh()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_map_the_way_the_gate_expects() {
        assert!(matches!(kind("AXButton", ""), Kind::Keep(Role::Button)));
        assert!(matches!(kind("AXTextArea", ""), Kind::Keep(Role::TextField)));
        assert!(matches!(
            kind("AXTextField", "AXSecureTextField"),
            Kind::Keep(Role::SecureTextField)
        ));
        assert!(matches!(
            kind("AXRadioButton", "AXTabButton"),
            Kind::Keep(Role::Tab)
        ));
        assert!(matches!(kind("AXCell", ""), Kind::KeepIfLabelled(Role::Row)));
        assert!(matches!(kind("AXGroup", ""), Kind::Container));
        assert!(matches!(kind("AXStaticText", ""), Kind::KeepIfLabelled(r) if r.is_content()));
        assert!(matches!(kind("AXDockItem", ""), Kind::KeepIfLabelled(Role::Other(r)) if r == "AXDockItem"));
    }

    #[test]
    fn the_value_of_a_secure_field_is_never_asked_for() {
        assert!(!wants_value(&Role::SecureTextField));
        assert!(wants_value(&Role::TextField));
    }

    #[test]
    fn long_text_is_clipped_on_a_character_boundary() {
        let long = "é".repeat(MAX_TEXT + 50);
        let clipped = clip(long);
        assert_eq!(clipped.chars().count(), MAX_TEXT + 1);
        assert!(clipped.ends_with('…'));
        assert_eq!(clip("  short  ".into()), "short");
    }

    #[test]
    fn an_excluded_app_is_named_but_never_read() {
        // Whatever is in front right now, excluding it must yield an empty snapshot. This makes
        // no accessibility call into the app, so it runs without any permission.
        let probe = MacEyes::new(BTreeSet::new());
        let Some(front) = probe.frontmost_app() else {
            return;
        };
        let mut eyes = MacEyes::new(BTreeSet::from([front.bundle_id.clone()]));
        let snapshot = eyes.fresh();
        assert_eq!(snapshot.focused_app.as_deref(), Some(front.bundle_id.as_str()));
        assert!(snapshot.elements.is_empty());
        assert!(eyes.report().excluded);
        assert_eq!(eyes.report().visited, 0);
        assert!(eyes.live().borrow().is_empty());
    }
}

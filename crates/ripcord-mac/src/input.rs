//! Hands: synthetic input in drive mode, accessibility actions in background mode.
//!
//! Drive mode posts real mouse and keyboard events, so the pointer moves. Background mode acts
//! through the Accessibility API and through key events delivered straight to the target app, so
//! the pointer stays where the user left it. When an element cannot do what was asked in
//! background mode the action fails with the reason; it never falls back to the pointer.
//!
//! Every event posted here carries [`SYNTHETIC_TAG`] so the watcher can ignore it.

use crate::ax::LiveHandle;
use crate::cf::{self, Ax};
use crate::SYNTHETIC_TAG;
use objc2_application_services::{AXError, AXUIElement};
use objc2_core_foundation::{CFBoolean, CFNumber, CFRetained, CFString, CFType, CGPoint};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
    CGEventType, CGMouseButton, CGScrollEventUnit,
};
use ripcord_core::{Action, Button, ElementId, Hands, Mode, Outcome, PlannedAction, Rect, Role, Target};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// A parsed key chord: modifier flags and a virtual key code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    pub flags: u64,
    pub key: u16,
}

const SHIFT: u64 = 0x0002_0000;
const CONTROL: u64 = 0x0004_0000;
const OPTION: u64 = 0x0008_0000;
const COMMAND: u64 = 0x0010_0000;
const FUNCTION: u64 = 0x0080_0000;

const KEY_RETURN: u16 = 36;
const KEY_TAB: u16 = 48;

/// Virtual key codes of the US layout, which is what chord strings are written in.
fn key_code(name: &str) -> Option<u16> {
    Some(match name {
        "a" => 0,
        "s" => 1,
        "d" => 2,
        "f" => 3,
        "h" => 4,
        "g" => 5,
        "z" => 6,
        "x" => 7,
        "c" => 8,
        "v" => 9,
        "b" => 11,
        "q" => 12,
        "w" => 13,
        "e" => 14,
        "r" => 15,
        "y" => 16,
        "t" => 17,
        "1" => 18,
        "2" => 19,
        "3" => 20,
        "4" => 21,
        "6" => 22,
        "5" => 23,
        "=" => 24,
        "9" => 25,
        "7" => 26,
        "-" => 27,
        "8" => 28,
        "0" => 29,
        "]" => 30,
        "o" => 31,
        "u" => 32,
        "[" => 33,
        "i" => 34,
        "p" => 35,
        "enter" | "return" => KEY_RETURN,
        "l" => 37,
        "j" => 38,
        "'" => 39,
        "k" => 40,
        ";" => 41,
        "\\" => 42,
        "," => 43,
        "/" => 44,
        "n" => 45,
        "m" => 46,
        "." => 47,
        "tab" => KEY_TAB,
        "space" => 49,
        "`" => 50,
        "backspace" | "delete" => 51,
        "escape" | "esc" => 53,
        "f5" => 96,
        "f6" => 97,
        "f7" => 98,
        "f3" => 99,
        "f8" => 100,
        "f9" => 101,
        "f11" => 103,
        "f10" => 109,
        "f12" => 111,
        "home" => 115,
        "pageup" => 116,
        "forwarddelete" => 117,
        "f4" => 118,
        "end" => 119,
        "f2" => 120,
        "pagedown" => 121,
        "f1" => 122,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        _ => return None,
    })
}

/// Parse a chord such as `cmd+shift+t`, `enter` or `ctrl+tab`. Modifiers first, one key last.
pub fn parse_chord(chord: &str) -> Result<Chord, String> {
    let lower = chord.trim().to_lowercase();
    // "cmd++" means the plus key; nothing in the instant grammar needs it, so it is refused.
    let mut parts: Vec<&str> = lower.split('+').map(str::trim).collect();
    let Some(key_name) = parts.pop().filter(|k| !k.is_empty()) else {
        return Err(format!("\"{chord}\" names no key"));
    };
    let mut flags = 0;
    for m in parts {
        flags |= match m {
            "cmd" | "command" | "meta" | "super" => COMMAND,
            "shift" => SHIFT,
            "ctrl" | "control" => CONTROL,
            "alt" | "opt" | "option" => OPTION,
            "fn" => FUNCTION,
            other => return Err(format!("\"{other}\" in \"{chord}\" is not a modifier")),
        };
    }
    let key = key_code(key_name)
        .ok_or_else(|| format!("\"{key_name}\" in \"{chord}\" is not a key Ripcord knows"))?;
    Ok(Chord { flags, key })
}

fn failed(reason: impl Into<String>) -> Outcome {
    Outcome::Failed {
        reason: reason.into(),
    }
}

/// Where the pointer is, in global screen points.
pub fn pointer_position() -> Option<(f64, f64)> {
    let here = CGEvent::new(None)?;
    let at = CGEvent::location(Some(&here));
    Some((at.x, at.y))
}

/// Seconds since the user last touched the mouse or keyboard, according to the system.
pub fn seconds_since_user_input() -> f64 {
    // `!0` is "any input event type".
    CGEventSource::seconds_since_last_event_type(CGEventSourceStateID::HIDSystemState, CGEventType(!0))
}

pub struct MacHands {
    live: LiveHandle,
    source: Option<CFRetained<CGEventSource>>,
    /// Set by whoever watches for the user's own input. Checked before every event.
    halt: Arc<AtomicBool>,
    /// Whether the halt flag counts right now. It does in drive mode, where Ripcord and the user
    /// would fight over one pointer. In background mode the user is expected to keep working.
    obey_halt: bool,
}

impl MacHands {
    /// `live` comes from [`crate::ax::MacEyes::live`]: the hands act on the elements of the
    /// newest snapshot.
    pub fn new(live: LiveHandle) -> Self {
        let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState);
        CGEventSource::set_user_data(source.as_deref(), SYNTHETIC_TAG);
        Self {
            live,
            source,
            halt: Arc::new(AtomicBool::new(false)),
            obey_halt: true,
        }
    }

    /// A flag that stops the hands. Give it to the input watcher: once it is set, every further
    /// action fails without touching anything.
    pub fn halt_flag(&self) -> Arc<AtomicBool> {
        self.halt.clone()
    }

    /// Put the pointer somewhere without clicking. Used to hand the pointer back after a
    /// drive-mode run.
    pub fn move_pointer(&self, x: f64, y: f64) -> Result<(), String> {
        self.mouse(CGEventType::MouseMoved, CGPoint { x, y }, CGMouseButton::Left, 0)
    }

    /// Read one yes/no accessibility attribute (for example `AXSelected`) of an element in the
    /// newest snapshot. For checking that an action had its effect.
    pub fn flag(&self, id: ElementId, attribute: &'static str) -> Option<bool> {
        let (el, _) = self.lookup(id)?;
        // Some attributes, selection above all, live on the item that contains the element.
        cf::attr(&el, &cf::name(attribute))
            .or_else(|| {
                let parent = cf::attr(&el, &cf::name("AXParent")).and_then(cf::element)?;
                cf::attr(&parent, &cf::name(attribute))
            })
            .and_then(|v| cf::boolean(&v))
    }

    /// How far the scroll area around the focused element is scrolled, from 0 (top) to 1.
    pub fn vertical_scroll(&self) -> Option<f64> {
        let area = Self::scroll_area(self.focused_element().ok()?.0)?;
        let bar = cf::attr(&area, &cf::name("AXVerticalScrollBar")).and_then(cf::element)?;
        cf::attr(&bar, &cf::name("AXValue")).and_then(|v| cf::number(&v))
    }

    fn scroll_area(start: Ax) -> Option<Ax> {
        let mut at = Some(start);
        for _ in 0..16 {
            let el = at?;
            let role = cf::attr(&el, &cf::name("AXRole")).and_then(|r| cf::string(&r));
            if role.as_deref() == Some("AXScrollArea") {
                return Some(el);
            }
            at = cf::attr(&el, &cf::name("AXParent")).and_then(cf::element);
        }
        None
    }

    fn halted(&self) -> bool {
        self.obey_halt && self.halt.load(Ordering::SeqCst)
    }

    fn lookup(&self, id: ElementId) -> Option<(Ax, Role)> {
        self.live.borrow().elements.get(&id).cloned()
    }

    fn tag(&self, event: &CGEvent) {
        CGEvent::set_integer_value_field(Some(event), CGEventField::EventSourceUserData, SYNTHETIC_TAG);
    }

    fn post(&self, event: &CGEvent, to_pid: Option<i32>) -> Result<(), String> {
        if self.halted() {
            return Err("stopped: the user touched the mouse or keyboard".into());
        }
        self.tag(event);
        match to_pid {
            Some(pid) => CGEvent::post_to_pid(pid, Some(event)),
            None => CGEvent::post(CGEventTapLocation::HIDEventTap, Some(event)),
        }
        Ok(())
    }

    /// Where an element is right now, asked from the app rather than remembered.
    fn frame(el: &AXUIElement) -> Option<Rect> {
        let (x, y) = cf::point(&*cf::attr(el, &cf::name("AXPosition"))?)?;
        let (w, h) = cf::size(&*cf::attr(el, &cf::name("AXSize"))?)?;
        Some(Rect::new(x, y, w, h))
    }

    fn point_of(&self, target: &Target) -> Result<CGPoint, String> {
        match target {
            Target::Point { x, y } => Ok(CGPoint { x: *x, y: *y }),
            Target::Element { id, .. } => {
                let (el, _) = self.lookup(*id).ok_or("that element is no longer on screen")?;
                let frame = Self::frame(&el).ok_or("the element did not report where it is")?;
                let (x, y) = frame.center();
                Ok(CGPoint { x, y })
            }
        }
    }

    fn mouse(
        &self,
        kind: CGEventType,
        at: CGPoint,
        button: CGMouseButton,
        clicks: i64,
    ) -> Result<(), String> {
        let event = CGEvent::new_mouse_event(self.source.as_deref(), kind, at, button)
            .ok_or("could not create a mouse event")?;
        if clicks > 0 {
            CGEvent::set_integer_value_field(Some(&event), CGEventField::MouseEventClickState, clicks);
        }
        self.post(&event, None)
    }

    fn drive_click(&self, at: CGPoint, button: Button, count: u8) -> Result<(), String> {
        let (down, up, cg) = match button {
            Button::Left => (
                CGEventType::LeftMouseDown,
                CGEventType::LeftMouseUp,
                CGMouseButton::Left,
            ),
            Button::Right => (
                CGEventType::RightMouseDown,
                CGEventType::RightMouseUp,
                CGMouseButton::Right,
            ),
        };
        self.mouse(CGEventType::MouseMoved, at, CGMouseButton::Left, 0)?;
        for n in 1..=count.max(1) as i64 {
            self.mouse(down, at, cg, n)?;
            self.mouse(up, at, cg, n)?;
        }
        Ok(())
    }

    fn drive_drag(&self, from: CGPoint, to: CGPoint) -> Result<(), String> {
        const STEPS: i32 = 8;
        self.mouse(CGEventType::MouseMoved, from, CGMouseButton::Left, 0)?;
        self.mouse(CGEventType::LeftMouseDown, from, CGMouseButton::Left, 1)?;
        for i in 1..=STEPS {
            let t = i as f64 / STEPS as f64;
            let at = CGPoint {
                x: from.x + (to.x - from.x) * t,
                y: from.y + (to.y - from.y) * t,
            };
            self.mouse(CGEventType::LeftMouseDragged, at, CGMouseButton::Left, 1)?;
            // Apps decide a drag has begun from the time between events as well as the distance.
            std::thread::sleep(Duration::from_millis(8));
        }
        self.mouse(CGEventType::LeftMouseUp, to, CGMouseButton::Left, 1)
    }

    fn key(&self, chord: Chord, to_pid: Option<i32>) -> Result<(), String> {
        for down in [true, false] {
            let event = CGEvent::new_keyboard_event(self.source.as_deref(), chord.key, down)
                .ok_or("could not create a key event")?;
            CGEvent::set_flags(Some(&event), CGEventFlags(chord.flags));
            self.post(&event, to_pid)?;
        }
        Ok(())
    }

    /// Type text as Unicode, so it does not depend on the keyboard layout.
    fn type_text(&self, text: &str, to_pid: Option<i32>) -> Result<(), String> {
        let mut pending: Vec<u16> = Vec::new();
        let flush = |units: &mut Vec<u16>| -> Result<(), String> {
            // One event carries at most 20 UTF-16 units. Never split a surrogate pair.
            while !units.is_empty() {
                let mut n = units.len().min(20);
                if n < units.len() && (0xD800..0xDC00).contains(&units[n - 1]) {
                    n -= 1;
                }
                let chunk: Vec<u16> = units.drain(..n).collect();
                for down in [true, false] {
                    let event = CGEvent::new_keyboard_event(self.source.as_deref(), 0, down)
                        .ok_or("could not create a key event")?;
                    CGEvent::set_flags(Some(&event), CGEventFlags(0));
                    // SAFETY: the pointer and length describe `chunk`, which outlives the call.
                    unsafe {
                        CGEvent::keyboard_set_unicode_string(Some(&event), chunk.len() as _, chunk.as_ptr());
                    }
                    self.post(&event, to_pid)?;
                }
            }
            Ok(())
        };
        for c in text.chars() {
            match c {
                '\n' | '\r' | '\t' => {
                    flush(&mut pending)?;
                    let key = if c == '\t' { KEY_TAB } else { KEY_RETURN };
                    self.key(Chord { flags: 0, key }, to_pid)?;
                }
                c => {
                    let mut buf = [0u16; 2];
                    pending.extend_from_slice(c.encode_utf16(&mut buf));
                }
            }
        }
        flush(&mut pending)
    }

    fn drive_scroll(&self, at: Option<CGPoint>, dx: f64, dy: f64) -> Result<(), String> {
        let event = CGEvent::new_scroll_wheel_event2(
            self.source.as_deref(),
            CGScrollEventUnit::Pixel,
            2,
            dy.round() as i32,
            dx.round() as i32,
            0,
        )
        .ok_or("could not create a scroll event")?;
        if let Some(at) = at {
            CGEvent::set_location(Some(&event), at);
        }
        self.post(&event, None)
    }

    fn set(el: &AXUIElement, attribute: &'static str, value: &CFType) -> AXError {
        // SAFETY: both arguments are live CF objects for the duration of the call.
        unsafe { el.set_attribute_value(&cf::name(attribute), value) }
    }

    fn settable(el: &AXUIElement, attribute: &'static str) -> bool {
        let mut yes: u8 = 0;
        // SAFETY: `yes` is a valid place for one Boolean.
        let err =
            unsafe { el.is_attribute_settable(&cf::name(attribute), std::ptr::NonNull::from(&mut yes)) };
        err == AXError::Success && yes != 0
    }

    fn act(el: &AXUIElement, action: &'static str, what: &str) -> Result<(), String> {
        // SAFETY: plain call on a live element.
        match unsafe { el.perform_action(&cf::name(action)) } {
            AXError::Success => Ok(()),
            AXError::ActionUnsupported => Err(format!("this {what} does not support {action}")),
            AXError::InvalidUIElement => Err(format!("the {what} is no longer on screen")),
            other => Err(format!(
                "{action} on the {what} failed (accessibility error {})",
                other.0
            )),
        }
    }

    fn background_click(&self, target: &Target, button: Button, count: u8) -> Result<(), String> {
        if count > 1 {
            return Err("a double click has no accessibility equivalent; it needs drive mode".into());
        }
        let (el, role) = match target {
            Target::Element { id, .. } => self.lookup(*id).ok_or("that element is no longer on screen")?,
            Target::Point { x, y } => {
                // SAFETY: creating the system-wide element has no preconditions.
                let system = unsafe { AXUIElement::new_system_wide() };
                let mut out: *const AXUIElement = std::ptr::null();
                // SAFETY: `out` is a valid place for one pointer; on success it holds a +1 element.
                let err = unsafe {
                    system.copy_element_at_position(*x as f32, *y as f32, std::ptr::NonNull::from(&mut out))
                };
                let found = std::ptr::NonNull::new(out.cast_mut())
                    .filter(|_| err == AXError::Success)
                    // SAFETY: ownership of the element was handed to us.
                    .map(|p| unsafe { CFRetained::from_raw(p) })
                    .ok_or("there is no accessible element at that point; it needs drive mode")?;
                (found, Role::Other("point".into()))
            }
        };
        if self.halted() {
            return Err("stopped: the user touched the mouse or keyboard".into());
        }
        let what = match &role {
            Role::Other(r) => r.trim_start_matches("AX").to_lowercase(),
            other => format!("{other:?}").to_lowercase(),
        };
        if button == Button::Right {
            return Self::act(&el, "AXShowMenu", &what);
        }
        let yes: &CFType = CFBoolean::new(true).as_ref();
        match role {
            // A name under an icon (Finder's icon view): clicking it selects the item it names.
            Role::TextField
                if cf::attr(&el, &cf::name("AXParent"))
                    .and_then(cf::element)
                    .is_some_and(|parent| {
                        Self::settable(&parent, "AXSelected")
                            && Self::set(&parent, "AXSelected", yes) == AXError::Success
                    }) =>
            {
                Ok(())
            }
            Role::TextField | Role::SecureTextField => match Self::set(&el, "AXFocused", yes) {
                AXError::Success => Ok(()),
                e => Err(format!(
                    "this {what} cannot be focused through accessibility (error {})",
                    e.0
                )),
            },
            Role::Row => match Self::set(&el, "AXSelected", yes) {
                AXError::Success => Ok(()),
                _ => Self::act(&el, "AXPress", &what),
            },
            _ => Self::act(&el, "AXPress", &what),
        }
    }

    fn focused_element(&self) -> Result<(Ax, i32), String> {
        let pid = self.live.borrow().pid.ok_or("no app is in front")?;
        // SAFETY: any pid is acceptable; a dead one yields an element whose calls fail.
        let app = unsafe { AXUIElement::new_application(pid) };
        let el = cf::attr(&app, &cf::name("AXFocusedUIElement"))
            .and_then(cf::element)
            .ok_or("nothing in the app has keyboard focus")?;
        Ok((el, pid))
    }

    fn background_type(&self, text: &str) -> Result<(), String> {
        let (el, _) = self.focused_element()?;
        if self.halted() {
            return Err("stopped: the user touched the mouse or keyboard".into());
        }
        if !Self::settable(&el, "AXSelectedText") {
            return Err(
                "the focused element does not take text through accessibility; it needs drive mode".into(),
            );
        }
        // Replacing the (possibly empty) selection inserts at the caret, like typing does.
        let value = CFString::from_str(text);
        match Self::set(&el, "AXSelectedText", value.as_ref()) {
            AXError::Success => Ok(()),
            e => Err(format!(
                "the focused element refused the text (accessibility error {})",
                e.0
            )),
        }
    }

    /// Scroll by moving the scroll bar of the nearest scroll area.
    fn background_scroll(&self, target: Option<&Target>, dx: f64, dy: f64) -> Result<(), String> {
        let start = match target {
            Some(Target::Element { id, .. }) => {
                self.lookup(*id).ok_or("that element is no longer on screen")?.0
            }
            Some(Target::Point { .. }) => return Err("scrolling at a raw point needs drive mode".into()),
            None => self.focused_element()?.0,
        };
        let area = Self::scroll_area(start).ok_or("nothing scrollable is in focus; it needs drive mode")?;
        if self.halted() {
            return Err("stopped: the user touched the mouse or keyboard".into());
        }
        let mut moved = false;
        for (delta, bar_name, vertical) in [
            (dy, "AXVerticalScrollBar", true),
            (dx, "AXHorizontalScrollBar", false),
        ] {
            if delta == 0.0 {
                continue;
            }
            let Some(bar) = cf::attr(&area, &cf::name(bar_name)).and_then(cf::element) else {
                continue;
            };
            let Some(now) = cf::attr(&bar, &cf::name("AXValue")).and_then(|v| cf::number(&v)) else {
                continue;
            };
            // The thumb covers the same share of the bar as the view covers of the content.
            let len = |el: &AXUIElement| Self::frame(el).map(|f| if vertical { f.h } else { f.w });
            let view = len(&area).unwrap_or(600.0);
            let thumb_share = cf::attr(&bar, &cf::name("AXChildren"))
                .map(|c| cf::elements(&c))
                .unwrap_or_default()
                .iter()
                .find(|c| {
                    cf::attr(c, &cf::name("AXRole"))
                        .and_then(|r| cf::string(&r))
                        .as_deref()
                        == Some("AXValueIndicator")
                })
                .and_then(|thumb| Some(len(thumb)? / len(&bar)?))
                .filter(|s| *s > 0.0 && *s < 1.0)
                .unwrap_or(0.25);
            let hidden = view / thumb_share - view;
            // A negative delta scrolls down, which is a larger scroll bar value.
            let next = (now - delta / hidden.max(1.0)).clamp(0.0, 1.0);
            let value = CFNumber::new_f64(next);
            if Self::set(&bar, "AXValue", value.as_ref()) == AXError::Success {
                moved = true;
            }
        }
        if moved {
            Ok(())
        } else {
            Err("the scroll area has no scroll bar that can be set; it needs drive mode".into())
        }
    }

    fn open_app(bundle_id: &str) -> Result<(), String> {
        let status = std::process::Command::new("/usr/bin/open")
            .args(["-b", bundle_id])
            .status()
            .map_err(|e| format!("could not run open: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("no app with the bundle id {bundle_id} could be opened"))
        }
    }

    fn run(&self, action: &Action, mode: Mode) -> Result<(), String> {
        let background = mode == Mode::Background;
        let pid = self.live.borrow().pid;
        match action {
            Action::Annotate { .. } | Action::Done { .. } => Ok(()),
            Action::Wait { ms } => {
                std::thread::sleep(Duration::from_millis(u64::from(*ms)));
                Ok(())
            }
            Action::OpenApp { app } => Self::open_app(app),
            Action::Click {
                target,
                button,
                count,
            } => {
                if background {
                    self.background_click(target, *button, *count)
                } else {
                    self.drive_click(self.point_of(target)?, *button, *count)
                }
            }
            Action::TypeText { text } => {
                if background {
                    self.background_type(text)
                } else {
                    self.type_text(text, None)
                }
            }
            Action::Key { chord } => {
                let chord = parse_chord(chord)?;
                if background {
                    // Delivered to the app directly. The pointer and the other apps are not involved.
                    self.key(chord, Some(pid.ok_or("no app is in front")?))
                } else {
                    self.key(chord, None)
                }
            }
            Action::Scroll { target, dx, dy } => {
                if background {
                    self.background_scroll(target.as_ref(), *dx, *dy)
                } else {
                    let at = match target {
                        Some(t) => Some(self.point_of(t)?),
                        // With no target, aim at the middle of the window the snapshot describes.
                        None => self.live.borrow().window.map(|w| {
                            let (x, y) = w.center();
                            CGPoint { x, y }
                        }),
                    };
                    self.drive_scroll(at, *dx, *dy)
                }
            }
            Action::Drag { from, to } => {
                if background {
                    Err("a drag needs the pointer; it cannot be done in background mode".into())
                } else {
                    self.drive_drag(self.point_of(from)?, self.point_of(to)?)
                }
            }
        }
    }
}

impl Hands for MacHands {
    fn perform(&mut self, action: &PlannedAction, mode: Mode) -> Outcome {
        if matches!(mode, Mode::DryRun | Mode::Guide) && !action.action.is_passive() {
            return failed("hands were asked to act in a mode that never acts");
        }
        self.obey_halt = mode == Mode::Drive;
        let result = self.run(&action.action, mode);
        // Whatever happened, the screen may have changed.
        self.live.borrow_mut().dirty = true;
        match result {
            Ok(()) => Outcome::Ok,
            Err(reason) => failed(reason),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_parse_modifiers_then_one_key() {
        assert_eq!(
            parse_chord("cmd+shift+t"),
            Ok(Chord {
                flags: COMMAND | SHIFT,
                key: 17
            })
        );
        assert_eq!(parse_chord("enter"), Ok(Chord { flags: 0, key: 36 }));
        assert_eq!(
            parse_chord("Ctrl+Tab"),
            Ok(Chord {
                flags: CONTROL,
                key: 48
            })
        );
        assert_eq!(
            parse_chord("cmd+["),
            Ok(Chord {
                flags: COMMAND,
                key: 33
            })
        );
        assert_eq!(
            parse_chord("alt+left"),
            Ok(Chord {
                flags: OPTION,
                key: 123
            })
        );
        assert_eq!(parse_chord("pagedown"), Ok(Chord { flags: 0, key: 121 }));
    }

    #[test]
    fn bad_chords_are_refused_with_a_reason() {
        assert!(parse_chord("").unwrap_err().contains("names no key"));
        assert!(parse_chord("cmd+").unwrap_err().contains("names no key"));
        assert!(parse_chord("hyper+a").unwrap_err().contains("not a modifier"));
        assert!(parse_chord("cmd+banana").unwrap_err().contains("not a key"));
    }

    #[test]
    fn every_chord_the_instant_grammar_emits_is_understood() {
        let k = ripcord_core::Keymap::mac();
        for chord in [
            k.next_tab,
            k.previous_tab,
            k.back,
            k.forward,
            k.select_all,
            k.copy,
            k.paste,
            k.undo,
            k.redo,
            "pageup",
            "pagedown",
            "enter",
            "escape",
            "tab",
            "space",
            "up",
            "down",
            "left",
            "right",
        ] {
            assert!(parse_chord(chord).is_ok(), "{chord}");
        }
    }
}

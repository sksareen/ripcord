//! The plan language: what a model writes to drive the computer.
//!
//! One command per line, so a plan can be acted on while it is still streaming:
//!
//! ```text
//! click 12
//! type "bob@example.com" in 7
//! key cmd+enter
//! done "Sent it"
//! ```
//!
//! This module is syntax only. A parsed [`Cmd`] still refers to elements by the number or label
//! the model used; [`crate::listing::Listing::resolve`] turns it into actions against the screen
//! the model was shown.
//!
//! The parser forgives harmless decoration (bullets, code fences, comments) and nothing else. A
//! line it cannot read is reported, never guessed at and never skipped, because skipping one step
//! of a plan and running the rest is worse than stopping.

use ripcord_core::instant::SCROLL_STEP;
use ripcord_core::Button;

/// The longest pause one `wait` may ask for.
pub const MAX_WAIT_MS: u32 = 10_000;
/// The most steps one `scroll` may ask for.
pub const MAX_SCROLL_STEPS: u32 = 20;

/// How a command points at something on screen.
#[derive(Debug, Clone, PartialEq)]
pub enum Ref {
    /// A number from the screen listing, starting at 1.
    Number(usize),
    /// An accessible label, to be matched against the listing.
    Label(String),
    /// Raw screen coordinates, for planners that see pixels.
    Point { x: f64, y: f64 },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Click {
        target: Ref,
        button: Button,
        count: u8,
    },
    /// Type text, first clicking `into` when given.
    Type {
        into: Option<Ref>,
        text: String,
    },
    Key {
        chord: String,
    },
    Scroll {
        dx: f64,
        dy: f64,
        target: Option<Ref>,
    },
    Drag {
        from: Ref,
        to: Ref,
    },
    Open {
        app: String,
    },
    /// Point something out on the overlay without touching the app.
    Note {
        target: Option<Ref>,
        note: String,
    },
    Wait {
        ms: u32,
    },
    /// Stop here and show me the screen again.
    Look,
    Done {
        summary: String,
    },
    GiveUp {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    Cmd(Cmd),
    /// Nothing to do: an empty line, a comment or a code fence.
    Blank,
    /// Not a command. The message says why and quotes the line.
    Bad(String),
}

/// Parse one line of a plan.
pub fn parse_line(raw: &str) -> Line {
    let line = strip_decoration(raw);
    if line.is_empty() || line.starts_with('#') || line.starts_with("//") || line.starts_with("```") {
        return Line::Blank;
    }
    let parsed = tokens(line).and_then(|toks| {
        let mut cur = Cursor { toks: &toks, at: 0 };
        let cmd = command(&mut cur)?;
        match cur.next() {
            None => Ok(cmd),
            Some(extra) => Err(format!("unexpected `{}` at the end", extra.show())),
        }
    });
    match parsed {
        Ok(cmd) => Line::Cmd(cmd),
        Err(why) => Line::Bad(format!("{why}: `{}`", raw.trim())),
    }
}

/// Collects streamed text and hands back whole lines. A command is never read before its line
/// is complete: `click 1` may be the start of `click 12`.
///
/// Local reasoning models write their thinking into the reply between `<think>` and `</think>`.
/// Those lines are dropped here, so thinking aloud is never mistaken for a plan.
#[derive(Debug, Default, Clone)]
pub struct LineBuffer {
    buf: String,
    thinking: bool,
}

impl LineBuffer {
    pub fn push(&mut self, delta: &str) {
        self.buf.push_str(delta);
    }

    /// The next complete line, without its line ending.
    pub fn next_line(&mut self) -> Option<String> {
        loop {
            let end = self.buf.find('\n')?;
            let line = self.buf[..end].trim_end_matches('\r').to_string();
            self.buf.drain(..=end);
            if let Some(line) = self.outside_thinking(line) {
                return Some(line);
            }
        }
    }

    /// The stream is over: whatever is left is the last line.
    pub fn finish(&mut self) -> Option<String> {
        let rest = std::mem::take(&mut self.buf);
        self.outside_thinking(rest).filter(|l| !l.trim().is_empty())
    }

    /// The part of a line that is not inside a thinking block, if any.
    fn outside_thinking(&mut self, line: String) -> Option<String> {
        let mut rest = line.as_str();
        let mut kept = String::new();
        loop {
            if self.thinking {
                let (_, after) = rest.split_once("</think>")?;
                self.thinking = false;
                rest = after;
            } else {
                match rest.split_once("<think>") {
                    Some((before, after)) => {
                        kept.push_str(before);
                        self.thinking = true;
                        rest = after;
                    }
                    None => {
                        kept.push_str(rest);
                        break;
                    }
                }
            }
        }
        // A line that was nothing but thinking is not an empty command line.
        (kept.len() == line.len() || !kept.trim().is_empty()).then_some(kept)
    }
}

/// Drop a leading bullet or list number: `- click 3`, `2. click 3`, `2) click 3`.
fn strip_decoration(raw: &str) -> &str {
    let line = raw.trim();
    let line = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .unwrap_or(line)
        .trim_start();
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 {
        let rest = &line[digits..];
        if let Some(after) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            let after = after.trim_start();
            if after.starts_with(char::is_alphabetic) {
                return after;
            }
        }
    }
    line
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Word(String),
    Str(String),
}

impl Tok {
    fn show(&self) -> String {
        match self {
            Tok::Word(w) => w.clone(),
            Tok::Str(s) => format!("{s:?}"),
        }
    }
}

/// Split a line into bare words and double-quoted strings. Strings use JSON escapes.
fn tokens(line: &str) -> Result<Vec<Tok>, String> {
    let mut out = Vec::new();
    let mut rest = line.trim_start();
    while !rest.is_empty() {
        if rest.starts_with('"') {
            let end = closing_quote(rest).ok_or("a quoted string is never closed")?;
            let text: String = serde_json::from_str(&rest[..=end])
                .map_err(|e| format!("a quoted string is malformed ({e})"))?;
            out.push(Tok::Str(text));
            rest = rest[end + 1..].trim_start();
        } else {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            out.push(Tok::Word(rest[..end].to_string()));
            rest = rest[end..].trim_start();
        }
    }
    Ok(out)
}

/// Byte index of the quote that closes the string starting at index 0.
fn closing_quote(s: &str) -> Option<usize> {
    let mut escaped = false;
    for (i, c) in s.char_indices().skip(1) {
        match c {
            '\\' if !escaped => escaped = true,
            '"' if !escaped => return Some(i),
            _ => escaped = false,
        }
    }
    None
}

struct Cursor<'a> {
    toks: &'a [Tok],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn peek(&self) -> Option<&'a Tok> {
        self.toks.get(self.at)
    }

    fn next(&mut self) -> Option<&'a Tok> {
        let tok = self.toks.get(self.at);
        if tok.is_some() {
            self.at += 1;
        }
        tok
    }

    fn peek_word(&self) -> Option<String> {
        match self.peek() {
            Some(Tok::Word(w)) => Some(w.to_lowercase()),
            _ => None,
        }
    }

    /// Consume the next token if it is this bare word.
    fn eat(&mut self, word: &str) -> bool {
        let hit = self.peek_word().as_deref() == Some(word);
        if hit {
            self.at += 1;
        }
        hit
    }

    fn string(&mut self) -> Option<String> {
        match self.peek() {
            Some(Tok::Str(s)) => {
                self.at += 1;
                Some(s.clone())
            }
            _ => None,
        }
    }

    fn number<T: std::str::FromStr>(&mut self) -> Option<T> {
        let Some(Tok::Word(w)) = self.peek() else {
            return None;
        };
        let n = w.parse().ok()?;
        self.at += 1;
        Some(n)
    }

    /// A quoted string, or failing that every remaining bare word joined by spaces.
    fn text_or_rest(&mut self) -> String {
        if let Some(s) = self.string() {
            return s;
        }
        let mut words = Vec::new();
        while let Some(Tok::Word(w)) = self.peek() {
            words.push(w.as_str());
            self.at += 1;
        }
        words.join(" ")
    }

    fn reference(&mut self) -> Result<Ref, String> {
        self.try_reference()?
            .ok_or_else(|| "expected an element number, a quoted label or `at x y`".to_string())
    }

    /// A reference if the next token starts one. Consumes nothing otherwise.
    fn try_reference(&mut self) -> Result<Option<Ref>, String> {
        match self.peek() {
            Some(Tok::Str(label)) => {
                self.at += 1;
                Ok(Some(Ref::Label(label.clone())))
            }
            Some(Tok::Word(w)) if w.eq_ignore_ascii_case("at") => {
                self.at += 1;
                match (self.number::<f64>(), self.number::<f64>()) {
                    (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Ok(Some(Ref::Point { x, y })),
                    _ => Err("`at` needs two coordinates".into()),
                }
            }
            Some(Tok::Word(w)) => {
                // Models sometimes decorate the number the way the listing might: `#12`, `[12]`.
                let digits = w.trim_start_matches(['#', '[']).trim_end_matches(']');
                match digits.parse::<usize>() {
                    Ok(0) => Err("element numbers start at 1".into()),
                    Ok(n) => {
                        self.at += 1;
                        Ok(Some(Ref::Number(n)))
                    }
                    Err(_) => Ok(None),
                }
            }
            None => Ok(None),
        }
    }
}

fn command(cur: &mut Cursor) -> Result<Cmd, String> {
    let Some(verb) = cur.peek_word() else {
        return Err("a line must start with a command".into());
    };
    cur.at += 1;
    Ok(match verb.as_str() {
        "click" => {
            let target = cur.reference()?;
            let (mut button, mut count) = (Button::Left, 1);
            loop {
                if cur.eat("right") {
                    button = Button::Right;
                } else if cur.eat("left") {
                    button = Button::Left;
                } else if cur.eat("double") || cur.eat("twice") {
                    count = 2;
                } else if cur.eat("triple") {
                    count = 3;
                } else {
                    break;
                }
            }
            Cmd::Click {
                target,
                button,
                count,
            }
        }
        "type" => {
            // `type "text"`, `type "text" in 7`, and the forms models reach for unprompted:
            // `type 7 "text"` and `type "Label" "text"`.
            let first = cur.try_reference()?;
            match (first, cur.string()) {
                (Some(into), Some(text)) => Cmd::Type {
                    into: Some(into),
                    text,
                },
                (Some(Ref::Label(text)), None) => {
                    let into = if cur.eat("in") || cur.eat("into") {
                        Some(cur.reference()?)
                    } else {
                        None
                    };
                    Cmd::Type { into, text }
                }
                _ => return Err("`type` needs the text in double quotes".into()),
            }
        }
        "key" | "press" => {
            let Some(Tok::Word(chord)) = cur.next() else {
                return Err("`key` needs a key or chord such as `enter` or `cmd+t`".into());
            };
            let chord = chord.to_lowercase();
            // `cmd++` and a lone `+` are real chords; `cmd+` and `+t` are slips.
            let plus_key = chord == "+" || chord.ends_with("++");
            if !plus_key && chord.split('+').any(str::is_empty) {
                return Err("a chord is keys joined by `+`, without spaces".into());
            }
            Cmd::Key { chord }
        }
        "scroll" => {
            let Some(direction) = cur.peek_word() else {
                return Err("`scroll` needs a direction".into());
            };
            // Same signs as the instant grammar: scrolling down moves the content up.
            let (dx, dy) = match direction.as_str() {
                "down" => (0.0, -1.0),
                "up" => (0.0, 1.0),
                "right" => (-1.0, 0.0),
                "left" => (1.0, 0.0),
                _ => return Err("`scroll` goes down, up, left or right".into()),
            };
            cur.at += 1;
            let steps = f64::from(cur.number::<u32>().unwrap_or(1).clamp(1, MAX_SCROLL_STEPS));
            let target = if cur.eat("in") {
                Some(cur.reference()?)
            } else {
                None
            };
            Cmd::Scroll {
                dx: dx * steps * SCROLL_STEP,
                dy: dy * steps * SCROLL_STEP,
                target,
            }
        }
        "drag" => {
            let from = cur.reference()?;
            if !cur.eat("to") {
                return Err("`drag` is written `drag 4 to 9`".into());
            }
            Cmd::Drag {
                from,
                to: cur.reference()?,
            }
        }
        "open" => {
            let app = cur.text_or_rest();
            if app.trim().is_empty() {
                return Err("`open` needs an app name".into());
            }
            Cmd::Open { app }
        }
        "note" => {
            let first = cur.try_reference()?;
            match (first, cur.string()) {
                (target @ Some(_), Some(note)) => Cmd::Note { target, note },
                (Some(Ref::Label(note)), None) => Cmd::Note { target: None, note },
                _ => return Err("`note` needs its text in double quotes".into()),
            }
        }
        "wait" => match cur.number::<u32>() {
            Some(ms) => Cmd::Wait {
                ms: ms.min(MAX_WAIT_MS),
            },
            None => return Err("`wait` needs a number of milliseconds".into()),
        },
        "look" => Cmd::Look,
        "done" => Cmd::Done {
            summary: cur.text_or_rest(),
        },
        "giveup" => Cmd::GiveUp {
            reason: cur.text_or_rest(),
        },
        other => return Err(format!("`{other}` is not a command")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(line: &str) -> Cmd {
        match parse_line(line) {
            Line::Cmd(c) => c,
            other => panic!("{line:?} parsed as {other:?}"),
        }
    }

    fn bad(line: &str) -> String {
        match parse_line(line) {
            Line::Bad(why) => why,
            other => panic!("{line:?} should be rejected, got {other:?}"),
        }
    }

    fn left(target: Ref) -> Cmd {
        Cmd::Click {
            target,
            button: Button::Left,
            count: 1,
        }
    }

    #[test]
    fn clicks_by_number_label_and_point() {
        assert_eq!(cmd("click 12"), left(Ref::Number(12)));
        assert_eq!(cmd("click \"Save As…\""), left(Ref::Label("Save As…".into())));
        assert_eq!(cmd("click at 410.5 88"), left(Ref::Point { x: 410.5, y: 88.0 }));
        assert_eq!(cmd("CLICK [3]"), left(Ref::Number(3)));
        assert_eq!(
            cmd("click 4 right"),
            Cmd::Click {
                target: Ref::Number(4),
                button: Button::Right,
                count: 1
            }
        );
        assert_eq!(
            cmd("click 4 double"),
            Cmd::Click {
                target: Ref::Number(4),
                button: Button::Left,
                count: 2
            }
        );
    }

    #[test]
    fn type_takes_json_strings_and_an_optional_field() {
        assert_eq!(
            cmd(r#"type "He said \"hi\"\nBye""#),
            Cmd::Type {
                into: None,
                text: "He said \"hi\"\nBye".into()
            }
        );
        let into_seven = Cmd::Type {
            into: Some(Ref::Number(7)),
            text: "bob@example.com".into(),
        };
        assert_eq!(cmd(r#"type "bob@example.com" in 7"#), into_seven);
        assert_eq!(cmd(r#"type 7 "bob@example.com""#), into_seven);
        assert_eq!(
            cmd(r#"type "Subject" "Lunch""#),
            Cmd::Type {
                into: Some(Ref::Label("Subject".into())),
                text: "Lunch".into()
            }
        );
    }

    #[test]
    fn keys_scrolls_and_the_rest() {
        assert_eq!(
            cmd("key Cmd+Shift+T"),
            Cmd::Key {
                chord: "cmd+shift+t".into()
            }
        );
        assert_eq!(
            cmd("scroll down 3"),
            Cmd::Scroll {
                dx: 0.0,
                dy: -3.0 * SCROLL_STEP,
                target: None
            }
        );
        assert_eq!(
            cmd("scroll up in 5"),
            Cmd::Scroll {
                dx: 0.0,
                dy: SCROLL_STEP,
                target: Some(Ref::Number(5))
            }
        );
        assert_eq!(
            cmd("drag 4 to \"Trash\""),
            Cmd::Drag {
                from: Ref::Number(4),
                to: Ref::Label("Trash".into())
            }
        );
        assert_eq!(
            cmd("open Google Chrome"),
            Cmd::Open {
                app: "Google Chrome".into()
            }
        );
        assert_eq!(cmd("open \"Safari\""), Cmd::Open { app: "Safari".into() });
        assert_eq!(
            cmd("note 12 \"Click here\""),
            Cmd::Note {
                target: Some(Ref::Number(12)),
                note: "Click here".into()
            }
        );
        assert_eq!(
            cmd("note \"Nothing to do\""),
            Cmd::Note {
                target: None,
                note: "Nothing to do".into()
            }
        );
        assert_eq!(cmd("wait 999999"), Cmd::Wait { ms: MAX_WAIT_MS });
        assert_eq!(cmd("look"), Cmd::Look);
        assert_eq!(
            cmd("done \"Archived it\""),
            Cmd::Done {
                summary: "Archived it".into()
            }
        );
        assert_eq!(
            cmd("done"),
            Cmd::Done {
                summary: String::new()
            }
        );
        assert_eq!(
            cmd("giveup no such button"),
            Cmd::GiveUp {
                reason: "no such button".into()
            }
        );
    }

    #[test]
    fn harmless_decoration_is_forgiven() {
        assert_eq!(parse_line(""), Line::Blank);
        assert_eq!(parse_line("```"), Line::Blank);
        assert_eq!(parse_line("```text"), Line::Blank);
        assert_eq!(parse_line("# first select the message"), Line::Blank);
        assert_eq!(cmd("- click 3"), left(Ref::Number(3)));
        assert_eq!(cmd("2. click 3"), left(Ref::Number(3)));
        assert_eq!(cmd("  click 3  \r"), left(Ref::Number(3)));
    }

    #[test]
    fn anything_else_is_rejected_with_the_line_quoted() {
        assert!(bad("Sure! I'll archive that for you.").contains("is not a command"));
        assert!(bad("click").contains("expected an element number"));
        assert!(bad("click 0").contains("start at 1"));
        assert!(bad("click the send button").contains("expected an element number"));
        assert!(bad("click 3 then click 4").contains("unexpected `then`"));
        assert!(bad("type hello").contains("double quotes"));
        assert!(bad("type \"unterminated").contains("never closed"));
        assert!(bad("key cmd + t").contains("unexpected"));
        assert!(bad("scroll sideways").contains("down, up, left or right"));
        assert!(bad("drag 4 9").contains("drag 4 to 9"));
        assert!(bad("click 3 then click 4").ends_with("`click 3 then click 4`"));
    }

    #[test]
    fn a_line_is_not_read_until_it_is_complete() {
        let mut buf = LineBuffer::default();
        buf.push("click 1");
        assert_eq!(buf.next_line(), None);
        buf.push("2\ntype \"a");
        assert_eq!(buf.next_line().as_deref(), Some("click 12"));
        assert_eq!(buf.next_line(), None);
        buf.push("b\"\r\ndone");
        assert_eq!(buf.next_line().as_deref(), Some("type \"ab\""));
        assert_eq!(buf.next_line(), None);
        assert_eq!(buf.finish().as_deref(), Some("done"));
        assert_eq!(buf.finish(), None);
    }

    #[test]
    fn thinking_aloud_is_not_part_of_the_plan() {
        let mut buf = LineBuffer::default();
        buf.push("<think>\nThe user wants to click 3.\nclick 99\n</think>\n\nclick 3\n");
        buf.push("<think>hmm</think>key enter\n<think>unfinished");
        let mut lines = Vec::new();
        while let Some(line) = buf.next_line() {
            lines.push(line);
        }
        lines.extend(buf.finish());
        assert_eq!(lines, ["", "click 3", "key enter"]);
    }
}

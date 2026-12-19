//! The Ripcord engine as a service.
//!
//! An [`Engine`] is one session with eyes, hands and a planner, spoken to in the wire protocol:
//! client messages in, server messages out. [`serve`] runs one over a pair of byte streams, one
//! JSON message per line. The menu bar app starts the engine as a child process and talks to it
//! over its standard input and output, so there is no port to open and nothing for another
//! program or a web page to connect to.
//!
//! Speech reaches the engine through [`Ears`]: the microphone pipeline hands over words as it
//! hears them, and they take the same path as typed text.
//!
//! The engine never blocks on the user. A risky action produces a `confirm_request` and the
//! session waits, doing nothing, until the client answers with `confirm`.

use ripcord_core::instant;
use ripcord_core::protocol::{ClientMsg, Envelope, ServerMsg, PROTOCOL_VERSION};
use ripcord_core::{
    Clock, Confirmer, Driver, Event, Eyes, Hands, LogEntry, Mode, Phase, PlannedAction, Planner, Policy,
    RiskClass, Session, Source, UiSnapshot, UtteranceId,
};
use std::io::{self, BufRead, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

/// How long [`serve`] waits for the client before giving the planner another turn.
const TICK: Duration = Duration::from_millis(5);

/// How long after a message typed or clicked by the user the tail of that gesture is let through.
/// See [`Touch::settle`].
pub const SETTLE: Duration = Duration::from_millis(500);

/// A confirmer that never answers on the spot. The answer comes from the client.
struct AskTheClient;

impl Confirmer for AskTheClient {
    fn ask(&mut self, _: &PlannedAction, _: RiskClass, _: bool, _: &str) -> bool {
        false
    }

    fn ask_later(&mut self, _: &PlannedAction, _: RiskClass, _: bool, _: &str) -> Option<bool> {
        None
    }
}

type LogSink = Box<dyn FnMut(&LogEntry)>;

/// Something the microphone pipeline has to say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Speech {
    /// Words heard so far in one utterance. Drafts of an utterance share its number and each
    /// replaces the one before; the final one closes it. The numbers are the pipeline's own.
    Words {
        utterance: u64,
        text: String,
        is_final: bool,
    },
    /// The utterance turned out to be noise. Forget its drafts.
    Nothing { utterance: u64 },
    /// The microphone stopped on its own. The text is for the user.
    Lost(String),
}

/// The microphone and the speech pipeline behind it.
pub trait Ears {
    /// Open or close the microphone. An error is for the user: no models, no permission.
    fn listen(&mut self, on: bool) -> Result<(), String>;
    /// The microphone is open.
    fn is_on(&self) -> bool;
    /// What was heard since the last call. Must not block.
    fn poll(&mut self) -> Vec<Speech>;
}

/// For engines with no microphone.
pub struct NoEars;

impl Ears for NoEars {
    fn listen(&mut self, on: bool) -> Result<(), String> {
        if on {
            Err("this engine was built without voice".into())
        } else {
            Ok(())
        }
    }

    fn is_on(&self) -> bool {
        false
    }

    fn poll(&mut self) -> Vec<Speech> {
        Vec::new()
    }
}

pub struct Engine<E, H, P, K> {
    driver: Driver<E, H, P, AskTheClient, K>,
    greeted: bool,
    next_utterance: u64,
    /// Where finished pieces of the session log go, if anyone wants them.
    log_sink: Option<LogSink>,
    /// The newest screen in the log, for describing what actions are aimed at.
    screen: UiSnapshot,
    ears: Box<dyn Ears>,
    /// The utterance being spoken: the pipeline's number for it, and ours.
    spoken: Option<(u64, UtteranceId)>,
}

impl<E: Eyes, H: Hands, P: Planner, K: Clock> Engine<E, H, P, K> {
    pub fn new(mode: Mode, policy: Policy, eyes: E, hands: H, planner: P, clock: K) -> Self {
        Self {
            driver: Driver::new(
                Session::new(mode, policy),
                eyes,
                hands,
                planner,
                AskTheClient,
                clock,
            ),
            greeted: false,
            next_utterance: 1,
            log_sink: None,
            screen: UiSnapshot::default(),
            ears: Box::new(NoEars),
            spoken: None,
        }
    }

    /// Give the engine a microphone.
    pub fn with_ears(mut self, ears: impl Ears + 'static) -> Self {
        self.ears = Box::new(ears);
        self
    }

    /// Receive every session log entry as it is produced, for writing a replayable log.
    pub fn log_to(mut self, sink: impl FnMut(&LogEntry) + 'static) -> Self {
        self.log_sink = Some(Box::new(sink));
        self
    }

    /// A request is active: planning, acting, waiting for an answer, or frozen.
    pub fn is_busy(&self) -> bool {
        self.driver.session.active().is_some()
    }

    /// The planner or the microphone could have something new. Only then is [`Engine::tick`]
    /// worth calling.
    pub fn wants_tick(&self) -> bool {
        self.driver.session.wants_step() || self.is_listening() || self.spoken.is_some()
    }

    /// The microphone is open.
    pub fn is_listening(&self) -> bool {
        self.ears.is_on()
    }

    pub fn is_frozen(&self) -> bool {
        self.driver.session.is_frozen()
    }

    /// The session is doing nothing until the client answers a `confirm_request`.
    pub fn awaits_answer(&self) -> bool {
        self.driver.session.phase() == Phase::AwaitingConfirm
    }

    pub fn mode(&self) -> Mode {
        self.driver.session.mode()
    }

    pub fn planner(&self) -> &P {
        &self.driver.planner
    }

    /// Handle one line from the client.
    pub fn handle_line(&mut self, line: &str) -> Vec<ServerMsg> {
        match serde_json::from_str::<Envelope<ClientMsg>>(line) {
            Ok(envelope) if envelope.v != PROTOCOL_VERSION => error(format!(
                "this engine speaks protocol version {PROTOCOL_VERSION}, and the message is version {}",
                envelope.v
            )),
            Ok(envelope) => self.handle(envelope.msg),
            Err(why) => error(format!("could not read that message: {why}")),
        }
    }

    pub fn handle(&mut self, msg: ClientMsg) -> Vec<ServerMsg> {
        let event = match msg {
            ClientMsg::Hello { .. } => {
                self.greeted = true;
                return vec![self.welcome()];
            }
            _ if !self.greeted => return error("say hello first".into()),
            ClientMsg::SetMode { mode } => {
                self.driver.feed(Event::SetMode { mode });
                let mut out = self.told();
                out.push(self.welcome());
                return out;
            }
            ClientMsg::Text { text } if text.trim().is_empty() => {
                return error("there is nothing to do: the text is empty".into())
            }
            // Typed "stop" and "resume" steer the session, exactly as when they are spoken.
            ClientMsg::Text { text } => instant::event_for(self.new_utterance(), &text, true, Source::Text),
            ClientMsg::Listen { on } => {
                return match self.ears.listen(on) {
                    Ok(()) => vec![ServerMsg::Listening {
                        on: self.ears.is_on(),
                    }],
                    Err(why) => vec![
                        ServerMsg::Listening { on: false },
                        ServerMsg::Error { message: why },
                    ],
                }
            }
            ClientMsg::Confirm { id, allow } => Event::Confirmed { id, allow },
            ClientMsg::Resume => Event::Resume,
            ClientMsg::Stop => Event::Stop,
        };
        self.feed(event)
    }

    /// Take in what the microphone heard, then give the planner a turn.
    pub fn tick(&mut self) -> Vec<ServerMsg> {
        let mut out = Vec::new();
        for speech in self.ears.poll() {
            match speech {
                Speech::Words {
                    utterance,
                    text,
                    is_final,
                } => {
                    let id = match self.spoken {
                        Some((theirs, ours)) if theirs == utterance => ours,
                        _ => self.new_utterance(),
                    };
                    self.spoken = (!is_final).then_some((utterance, id));
                    // "Stop" is obeyed the moment it is heard, as when it is typed.
                    out.extend(self.feed(instant::event_for(id, &text, is_final, Source::Voice)));
                }
                Speech::Nothing { utterance } => {
                    if let Some((_, id)) = self.spoken.take_if(|(theirs, _)| *theirs == utterance) {
                        out.extend(self.feed(Event::Unheard { id }));
                    }
                }
                Speech::Lost(why) => {
                    out.push(ServerMsg::Listening { on: false });
                    out.push(ServerMsg::Error { message: why });
                }
            }
        }
        if self.driver.session.wants_step() {
            self.driver.tick();
            out.extend(self.told());
        }
        out
    }

    /// The user touched the mouse or keyboard.
    pub fn physical_input(&mut self) -> Vec<ServerMsg> {
        self.feed(Event::PhysicalInput)
    }

    /// Words from the microphone pipeline. Partials of one utterance share its id.
    pub fn heard(&mut self, id: UtteranceId, text: &str, is_final: bool) -> Vec<ServerMsg> {
        self.next_utterance = self.next_utterance.max(id.0 + 1);
        self.feed(instant::event_for(id, text, is_final, Source::Voice))
    }

    /// An id for a new request.
    pub fn new_utterance(&mut self) -> UtteranceId {
        let id = UtteranceId(self.next_utterance);
        self.next_utterance += 1;
        id
    }

    /// Stop whatever is running. Used when the client goes away.
    pub fn stop(&mut self) -> Vec<ServerMsg> {
        self.feed(Event::Stop)
    }

    fn feed(&mut self, event: Event) -> Vec<ServerMsg> {
        self.driver.feed(event);
        self.told()
    }

    fn welcome(&self) -> ServerMsg {
        ServerMsg::Welcome {
            engine: format!("ripcord {}", env!("CARGO_PKG_VERSION")),
            mode: self.mode(),
        }
    }

    /// Everything that happened since the last call, as messages for the client.
    fn told(&mut self) -> Vec<ServerMsg> {
        let entries = self.driver.take_log();
        if let Some(sink) = self.log_sink.as_mut() {
            entries.iter().for_each(sink);
        }
        let mut out = Vec::new();
        for entry in &entries {
            if let LogEntry::Snapshot { snapshot } = entry {
                self.screen = snapshot.clone();
            }
            out.extend(ServerMsg::from_log(entry, &self.screen));
        }
        out
    }
}

fn error(message: String) -> Vec<ServerMsg> {
    vec![ServerMsg::Error { message }]
}

/// The user's own mouse and keyboard, as far as the engine needs to know.
pub trait Touch {
    /// True if the user has touched the mouse or keyboard since the last call, in a way that
    /// matters in this mode. Modes that leave the user's pointer alone need not report anything.
    fn touched(&mut self, mode: Mode) -> bool;
    /// Nothing is frozen any more: the hands may move again.
    fn lifted(&mut self) {}
    /// The client just passed on something the user did by hand: Return in a text box, a click
    /// on Allow. The rest of that gesture follows it (the key comes back up, the pointer drifts),
    /// and it is not the user taking the controls back. Let that tail through for `tail`; a new
    /// key press or click must still count.
    fn settle(&mut self, _tail: Duration) {}
}

/// For engines with no way to notice physical input, such as tests.
pub struct NoTouch;

impl Touch for NoTouch {
    fn touched(&mut self, _: Mode) -> bool {
        false
    }
}

/// Run an engine against a client: one JSON message per line each way, until the client closes
/// its end. Whatever is running then is stopped, because nothing may keep acting for a client
/// that has gone.
pub fn serve<E: Eyes, H: Hands, P: Planner, K: Clock>(
    engine: &mut Engine<E, H, P, K>,
    input: impl BufRead + Send + 'static,
    mut output: impl Write,
    mut touch: impl Touch,
) -> io::Result<()> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("ripcord-client".into())
        .spawn(move || {
            for line in input.lines() {
                if tx.send(line).is_err() {
                    break;
                }
            }
        })?;

    loop {
        // While the planner is at work, look in on it every few milliseconds. Otherwise only the
        // client can make something happen, so sleep until it speaks.
        let line = if engine.wants_tick() {
            match rx.recv_timeout(TICK) {
                Ok(line) => Some(line?),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(line) => Some(line?),
                Err(_) => break,
            }
        };

        // The user's hands come first: a freeze must land before anything else is released.
        if touch.touched(engine.mode()) {
            if engine.is_busy() && !engine.awaits_answer() {
                send(&mut output, engine.physical_input())?;
            } else {
                // Nothing was running, so there is nothing to freeze. That includes a request
                // waiting for an answer: the user needs their hands to give one.
                touch.lifted();
            }
        }
        if let Some(line) = line.filter(|l| !l.trim().is_empty()) {
            if by_hand(&line) {
                touch.settle(SETTLE);
            }
            let was_frozen = engine.is_frozen();
            send(&mut output, engine.handle_line(&line))?;
            if was_frozen && !engine.is_frozen() {
                touch.lifted();
            }
        }
        if engine.wants_tick() {
            send(&mut output, engine.tick())?;
        }
    }
    send(&mut output, engine.stop())
}

/// True for the messages a client sends because the user typed or clicked something that starts
/// or releases work.
fn by_hand(line: &str) -> bool {
    matches!(
        serde_json::from_str::<Envelope<ClientMsg>>(line).map(|envelope| envelope.msg),
        Ok(ClientMsg::Text { .. } | ClientMsg::Confirm { .. } | ClientMsg::Resume)
    )
}

fn send(output: &mut impl Write, messages: Vec<ServerMsg>) -> io::Result<()> {
    if messages.is_empty() {
        return Ok(());
    }
    for msg in messages {
        serde_json::to_writer(&mut *output, &Envelope::new(msg))?;
        output.write_all(b"\n")?;
    }
    output.flush()
}

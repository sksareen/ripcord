//! Listening on a thread of its own.
//!
//! [`Live`] owns a worker that keeps the speech models loaded, opens the microphone only while
//! listening is on, and hands back what the pipeline hears. Turning listening off closes the
//! microphone, so the system's microphone indicator goes out, and whatever was being said is
//! finished from the audio already captured.
//!
//! Nothing here knows about a real microphone or a real model: the worker is generic over a
//! [`Capture`] and a [`Pipeline`], so it is tested with fakes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ripcord_core::Event;

use crate::pipeline::{Pipeline, Recognizer, Vad};

/// How long the worker waits for audio before looking at its switches again.
const BLOCK: Duration = Duration::from_millis(50);

/// An open source of 16 kHz mono audio. Dropping it stops capture.
pub trait Capture {
    /// Everything captured since the last call, waiting up to `timeout` for some. Empty when
    /// nothing arrived in time, `None` once the source has died.
    fn take(&mut self, timeout: Duration) -> Option<Vec<f32>>;
}

/// What the worker has to report.
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    /// A `Heard` or `Unheard` event from the pipeline.
    Event(Event),
    /// Listening stopped on its own: the microphone could not be opened, or it died. The text
    /// is for the user.
    Lost(String),
}

pub struct Live {
    on: Arc<AtomicBool>,
    quit: Arc<AtomicBool>,
    heard: Receiver<Heard>,
    worker: Option<JoinHandle<()>>,
}

impl Live {
    /// Start the worker and wait until the models are loaded.
    ///
    /// `prepare` runs once on the worker and builds the pipeline; its error is returned from
    /// here. `open` runs on the worker each time listening is turned on.
    pub fn start<V, R, C>(
        prepare: impl FnOnce() -> Result<Pipeline<V, R>, String> + Send + 'static,
        mut open: impl FnMut() -> Result<C, String> + Send + 'static,
    ) -> Result<Self, String>
    where
        V: Vad + 'static,
        R: Recognizer + 'static,
        C: Capture,
    {
        let on = Arc::new(AtomicBool::new(false));
        let quit = Arc::new(AtomicBool::new(false));
        let (tx, heard) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (on_in, quit_in) = (on.clone(), quit.clone());

        let worker = std::thread::Builder::new()
            .name("ripcord-ears".into())
            .spawn(move || {
                let mut pipeline = match prepare() {
                    Ok(pipeline) => {
                        let _ = ready_tx.send(Ok(()));
                        pipeline
                    }
                    Err(why) => {
                        let _ = ready_tx.send(Err(why));
                        return;
                    }
                };
                let started = Instant::now();
                let now = || started.elapsed().as_millis() as u64;
                loop {
                    while !on_in.load(Ordering::SeqCst) {
                        if quit_in.load(Ordering::SeqCst) {
                            return;
                        }
                        std::thread::park_timeout(Duration::from_millis(200));
                    }
                    let mut source = match open() {
                        Ok(source) => source,
                        Err(why) => {
                            on_in.store(false, Ordering::SeqCst);
                            if tx.send(Heard::Lost(why)).is_err() {
                                return;
                            }
                            continue;
                        }
                    };
                    while on_in.load(Ordering::SeqCst) && !quit_in.load(Ordering::SeqCst) {
                        match source.take(BLOCK) {
                            Some(samples) if samples.is_empty() => {}
                            Some(samples) => {
                                for event in pipeline.push(&samples, now()) {
                                    if tx.send(Heard::Event(event)).is_err() {
                                        return;
                                    }
                                }
                            }
                            None => {
                                on_in.store(false, Ordering::SeqCst);
                                let _ = tx.send(Heard::Lost("the microphone stopped".into()));
                            }
                        }
                    }
                    // Close the microphone first, then finish what was being said.
                    drop(source);
                    for event in pipeline.finish(now()) {
                        if tx.send(Heard::Event(event)).is_err() {
                            return;
                        }
                    }
                }
            })
            .map_err(|e| format!("could not start the listening thread: {e}"))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                on,
                quit,
                heard,
                worker: Some(worker),
            }),
            Ok(Err(why)) => Err(why),
            Err(_) => Err("the speech models stopped loading part way".into()),
        }
    }

    /// Open or close the microphone. Returns at once; the worker follows within a moment.
    pub fn listen(&self, on: bool) {
        self.on.store(on, Ordering::SeqCst);
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
    }

    pub fn is_on(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }

    /// Everything heard since the last call. Never blocks.
    pub fn poll(&mut self) -> Vec<Heard> {
        let mut out = Vec::new();
        loop {
            match self.heard.try_recv() {
                Ok(heard) => out.push(heard),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if self.on.swap(false, Ordering::SeqCst) {
                        out.push(Heard::Lost("the listening thread stopped".into()));
                    }
                    break;
                }
            }
        }
        out
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.quit.store(true, Ordering::SeqCst);
        self.on.store(false, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::{PipelineConfig, Segment, VadUpdate};
    use crate::{UtteranceIds, SAMPLE_RATE};
    use std::sync::atomic::AtomicUsize;

    /// Speech is anything loud. A third of a second of quiet closes a segment.
    #[derive(Default)]
    struct LoudVad {
        pos: u64,
        start: Option<u64>,
        quiet: u64,
    }

    impl Vad for LoudVad {
        fn accept(&mut self, chunk: &[f32]) -> VadUpdate {
            let mut update = VadUpdate::default();
            if chunk.iter().any(|s| s.abs() > 0.1) {
                self.start.get_or_insert(self.pos);
                self.quiet = 0;
            } else if self.start.is_some() {
                self.quiet += chunk.len() as u64;
            }
            self.pos += chunk.len() as u64;
            if self.quiet >= SAMPLE_RATE as u64 / 3 {
                update.segments.extend(self.start.take().map(|start| Segment {
                    start,
                    end: self.pos - self.quiet,
                }));
                self.quiet = 0;
            }
            update.in_speech = self.start.is_some();
            update
        }

        fn flush(&mut self) -> VadUpdate {
            VadUpdate {
                in_speech: false,
                segments: self
                    .start
                    .take()
                    .map(|start| Segment { start, end: self.pos })
                    .into_iter()
                    .collect(),
            }
        }
    }

    /// Hears the same words in any loud audio.
    struct Says(&'static str);

    impl Recognizer for Says {
        fn transcribe(&mut self, samples: &[f32]) -> String {
            if samples.iter().any(|s| s.abs() > 0.1) {
                self.0.into()
            } else {
                String::new()
            }
        }
    }

    /// Plays its blocks once, then goes quiet or dies.
    struct Tape {
        blocks: Vec<Vec<f32>>,
        dies: bool,
    }

    impl Capture for Tape {
        fn take(&mut self, timeout: Duration) -> Option<Vec<f32>> {
            if self.blocks.is_empty() {
                if self.dies {
                    return None;
                }
                std::thread::sleep(timeout.min(Duration::from_millis(2)));
                return Some(Vec::new());
            }
            Some(self.blocks.remove(0))
        }
    }

    fn speech(secs: f32) -> Vec<Vec<f32>> {
        let samples: Vec<f32> = (0..(secs * SAMPLE_RATE as f32) as usize)
            .map(|i| 0.5 * (i as f32 * 0.3).sin())
            .collect();
        samples.chunks(800).map(<[f32]>::to_vec).collect()
    }

    fn silence(secs: f32) -> Vec<Vec<f32>> {
        vec![vec![0.0; 800]; (secs * SAMPLE_RATE as f32) as usize / 800]
    }

    fn pipeline() -> Result<Pipeline<LoudVad, Says>, String> {
        Ok(Pipeline::new(
            LoudVad::default(),
            Says("scroll down"),
            UtteranceIds::new(),
            PipelineConfig::default(),
        ))
    }

    /// Poll until `done` says the events so far are enough.
    fn wait_for(live: &mut Live, done: impl Fn(&[Heard]) -> bool) -> Vec<Heard> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut got = Vec::new();
        while !done(&got) {
            assert!(Instant::now() < deadline, "timed out with {got:?}");
            got.extend(live.poll());
            std::thread::sleep(Duration::from_millis(1));
        }
        got
    }

    fn finals(heard: &[Heard]) -> Vec<String> {
        heard
            .iter()
            .filter_map(|h| match h {
                Heard::Event(Event::Heard {
                    text, is_final: true, ..
                }) => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn nothing_is_captured_until_listening_is_turned_on() {
        let opens = Arc::new(AtomicUsize::new(0));
        let counted = opens.clone();
        let mut live = Live::start(pipeline, move || {
            counted.fetch_add(1, Ordering::SeqCst);
            let mut blocks = speech(1.0);
            blocks.extend(silence(0.6));
            Ok(Tape { blocks, dies: false })
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(opens.load(Ordering::SeqCst), 0);
        assert!(live.poll().is_empty());

        live.listen(true);
        assert!(live.is_on());
        let got = wait_for(&mut live, |got| !finals(got).is_empty());
        assert_eq!(finals(&got), ["scroll down"]);
        assert_eq!(opens.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn turning_off_closes_the_microphone_and_finishes_the_sentence() {
        let open_now = Arc::new(AtomicUsize::new(0));
        let opens = Arc::new(AtomicUsize::new(0));

        struct Counted(Tape, Arc<AtomicUsize>);
        impl Capture for Counted {
            fn take(&mut self, timeout: Duration) -> Option<Vec<f32>> {
                self.0.take(timeout)
            }
        }
        impl Drop for Counted {
            fn drop(&mut self) {
                self.1.fetch_sub(1, Ordering::SeqCst);
            }
        }

        let (now_in, opens_in) = (open_now.clone(), opens.clone());
        let mut live = Live::start(pipeline, move || {
            now_in.fetch_add(1, Ordering::SeqCst);
            opens_in.fetch_add(1, Ordering::SeqCst);
            // Speech with no pause after it: only turning off can end the sentence.
            let tape = Tape {
                blocks: speech(1.0),
                dies: false,
            };
            Ok(Counted(tape, now_in.clone()))
        })
        .unwrap();

        live.listen(true);
        wait_for(&mut live, |got| !got.is_empty());
        assert_eq!(open_now.load(Ordering::SeqCst), 1);
        live.listen(false);
        let got = wait_for(&mut live, |got| !finals(got).is_empty());
        assert_eq!(finals(&got), ["scroll down"]);
        assert_eq!(open_now.load(Ordering::SeqCst), 0, "the microphone is closed");

        // And it opens again for the next press.
        live.listen(true);
        let got = wait_for(&mut live, |got| !got.is_empty());
        assert!(matches!(got[0], Heard::Event(Event::Heard { .. })));
        assert_eq!(opens.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_microphone_that_dies_or_will_not_open_is_reported() {
        let mut dying = Live::start(pipeline, || {
            Ok(Tape {
                blocks: silence(0.1),
                dies: true,
            })
        })
        .unwrap();
        dying.listen(true);
        let got = wait_for(&mut dying, |got| !got.is_empty());
        assert_eq!(got, [Heard::Lost("the microphone stopped".into())]);
        assert!(!dying.is_on());

        let mut denied = Live::start(pipeline, || -> Result<Tape, String> {
            Err("no microphone permission".into())
        })
        .unwrap();
        denied.listen(true);
        let got = wait_for(&mut denied, |got| !got.is_empty());
        assert_eq!(got, [Heard::Lost("no microphone permission".into())]);
        assert!(!denied.is_on());
    }

    #[test]
    fn models_that_will_not_load_fail_the_start() {
        let failed = Live::start(
            || -> Result<Pipeline<LoudVad, Says>, String> { Err("missing model file".into()) },
            || -> Result<Tape, String> { unreachable!() },
        );
        assert_eq!(failed.err().as_deref(), Some("missing model file"));
    }
}

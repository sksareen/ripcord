//! VAD -> recognizer -> session events.
//!
//! The pipeline owns a rolling audio buffer. When the [`Vad`] reports speech it starts an
//! utterance (with a little lead-in audio), re-decodes the audio so far every
//! `draft_interval_ms` to produce partial transcripts, and when the VAD closes the segment it
//! emits the final transcript. The recognizer is offline (whole-clip), so a "partial" is a fresh
//! decode of the utterance so far; see [`PipelineConfig::stable_partials`].

use ripcord_core::{Event, Source, UtteranceId};

use crate::ids::UtteranceIds;
use crate::SAMPLE_RATE;

/// A finished speech segment, in absolute sample indices since the pipeline started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub start: u64,
    pub end: u64,
}

/// What the VAD saw after a block of audio.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VadUpdate {
    /// Speech is currently in progress (true until the closing silence has been seen).
    pub in_speech: bool,
    /// Segments that closed during this block.
    pub segments: Vec<Segment>,
}

/// Voice activity detector. Fed 16 kHz mono audio in order, never reset mid-stream.
pub trait Vad {
    fn accept(&mut self, chunk: &[f32]) -> VadUpdate;
    /// End of stream: close any open segment.
    fn flush(&mut self) -> VadUpdate {
        VadUpdate::default()
    }
}

/// Offline speech recognizer: whole clip in, text out. Empty string means no speech recognized.
pub trait Recognizer {
    fn transcribe(&mut self, samples: &[f32]) -> String;
}

impl<T: Recognizer + ?Sized> Recognizer for &mut T {
    fn transcribe(&mut self, samples: &[f32]) -> String {
        (**self).transcribe(samples)
    }
}

#[derive(Debug, Clone)]
pub struct PipelineConfig {
    /// Audio kept before the VAD fired (the VAD needs a moment to be sure).
    pub lead_in_ms: u32,
    /// Audio kept after the segment end when decoding the final.
    pub tail_ms: u32,
    /// Re-decode the growing utterance this often.
    pub draft_interval_ms: u32,
    /// Do not decode less audio than this.
    pub min_draft_ms: u32,
    /// Emit a partial only when it extends the previous partial (the first partial always goes
    /// out; a changed prefix is held back until the next decode confirms it). The session
    /// cancels speculative plans whenever a partial changes, so churn is expensive.
    pub stable_partials: bool,
    /// Reuse the last draft as the final when it already covered the segment end plus this much.
    pub reuse_draft_margin_ms: u32,
    /// Abandon an utterance whose VAD segment never closed after speech stopped this long.
    pub stale_ms: u32,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            lead_in_ms: 300,
            tail_ms: 150,
            draft_interval_ms: 200,
            min_draft_ms: 250,
            stable_partials: true,
            reuse_draft_margin_ms: 100,
            stale_ms: 1500,
        }
    }
}

fn ms(ms: u32) -> u64 {
    ms as u64 * SAMPLE_RATE as u64 / 1000
}

struct Utt {
    id: UtteranceId,
    /// Absolute sample index where the utterance audio starts.
    start: u64,
    /// Absolute index the last draft decoded up to.
    decoded_to: u64,
    last_decode: String,
    last_emitted: String,
    started_at_ms: u64,
    /// Absolute index at which speech was last seen in progress.
    last_speech: u64,
}

pub struct Pipeline<V, R> {
    vad: V,
    rec: R,
    ids: UtteranceIds,
    cfg: PipelineConfig,
    buf: Vec<f32>,
    /// Absolute index of `buf[0]`.
    buf_start: u64,
    utt: Option<Utt>,
    /// Smoothed seconds per draft decode, used to back off when decoding is slow.
    draft_cost_s: f32,
    last_at_ms: u64,
}

impl<V: Vad, R: Recognizer> Pipeline<V, R> {
    pub fn new(vad: V, rec: R, ids: UtteranceIds, cfg: PipelineConfig) -> Self {
        Self {
            vad,
            rec,
            ids,
            cfg,
            buf: Vec::new(),
            buf_start: 0,
            utt: None,
            draft_cost_s: 0.0,
            last_at_ms: 0,
        }
    }

    /// Samples fed so far.
    pub fn position(&self) -> u64 {
        self.buf_start + self.buf.len() as u64
    }

    /// The utterance currently being heard and the capture time (ms) it started at.
    pub fn current(&self) -> Option<(UtteranceId, u64)> {
        self.utt.as_ref().map(|u| (u.id, u.started_at_ms))
    }

    /// Feeds 16 kHz mono audio. `at_ms` is the capture time of the end of `samples` on any
    /// monotonic clock the caller likes; it is only used to timestamp utterance starts.
    pub fn push(&mut self, samples: &[f32], at_ms: u64) -> Vec<Event> {
        let mut out = Vec::new();
        self.last_at_ms = at_ms;
        // Feed the VAD 50 ms at a time so a closing segment and the speech after it are seen in order.
        for chunk in samples.chunks((SAMPLE_RATE / 20) as usize) {
            self.buf.extend_from_slice(chunk);
            let update = self.vad.accept(chunk);
            self.handle(update, &mut out);
        }
        self.trim();
        self.draft(&mut out);
        out
    }

    /// End of stream: flushes the VAD and finalizes anything still open.
    pub fn finish(&mut self, at_ms: u64) -> Vec<Event> {
        self.last_at_ms = at_ms;
        let mut out = Vec::new();
        let update = self.vad.flush();
        self.handle(update, &mut out);
        if let Some(u) = self.utt.take() {
            let end = self.position();
            self.finalize(u, end, &mut out);
        }
        out
    }

    fn handle(&mut self, update: VadUpdate, out: &mut Vec<Event>) {
        let now = self.position();
        if update.in_speech {
            if let Some(u) = self.utt.as_mut() {
                u.last_speech = now;
            }
        }
        for seg in &update.segments {
            if self.utt.is_none() {
                self.start_utt(seg.start.saturating_sub(ms(self.cfg.lead_in_ms)), seg.end);
            }
            let u = self.utt.take().expect("utterance started above");
            self.finalize(u, seg.end, out);
        }
        if update.in_speech && self.utt.is_none() {
            // Speech began (or resumed straight after a forced split).
            let start = match update.segments.last() {
                Some(seg) => seg.end,
                None => now.saturating_sub(ms(self.cfg.lead_in_ms) + ms(200)),
            };
            self.start_utt(start, now);
        }
        // The VAD stopped reporting speech but never closed a segment: give up on it.
        if !update.in_speech && update.segments.is_empty() {
            if let Some(u) = &self.utt {
                if now.saturating_sub(u.last_speech) > ms(self.cfg.stale_ms) {
                    let u = self.utt.take().expect("checked");
                    if !u.last_emitted.is_empty() {
                        out.push(Event::Unheard { id: u.id });
                    }
                }
            }
        }
    }

    fn start_utt(&mut self, start: u64, now: u64) {
        let start = start.max(self.buf_start);
        self.utt = Some(Utt {
            id: self.ids.next(),
            start,
            decoded_to: start,
            last_decode: String::new(),
            last_emitted: String::new(),
            started_at_ms: self.last_at_ms,
            last_speech: now,
        });
    }

    fn slice(&self, from: u64, to: u64) -> &[f32] {
        let to = to.min(self.position());
        let from = from.max(self.buf_start).min(to);
        &self.buf[(from - self.buf_start) as usize..(to - self.buf_start) as usize]
    }

    fn finalize(&mut self, u: Utt, seg_end: u64, out: &mut Vec<Event>) {
        let covered = !u.last_decode.is_empty()
            && u.decoded_to >= seg_end.saturating_add(ms(self.cfg.reuse_draft_margin_ms));
        let text = if covered {
            u.last_decode.clone()
        } else {
            let to = seg_end + ms(self.cfg.tail_ms);
            let audio = self.slice(u.start, to).to_vec();
            self.rec.transcribe(&audio).trim().to_string()
        };
        if text.is_empty() {
            if !u.last_emitted.is_empty() {
                out.push(Event::Unheard { id: u.id });
            }
            return;
        }
        out.push(Event::Heard {
            id: u.id,
            text,
            is_final: true,
            source: Source::Voice,
        });
    }

    fn draft(&mut self, out: &mut Vec<Event>) {
        let now = self.position();
        let Some(u) = self.utt.as_ref() else { return };
        let every = ms(self.cfg.draft_interval_ms).max((2.0 * self.draft_cost_s * SAMPLE_RATE as f32) as u64);
        // The first draft is what people feel as latency: never back it off.
        let wait = if u.last_decode.is_empty() {
            ms(self.cfg.draft_interval_ms)
        } else {
            every
        };
        if now.saturating_sub(u.decoded_to) < wait || now.saturating_sub(u.start) < ms(self.cfg.min_draft_ms)
        {
            return;
        }
        let audio = self.slice(u.start, now).to_vec();
        let t0 = std::time::Instant::now();
        let text = self.rec.transcribe(&audio).trim().to_string();
        let cost = t0.elapsed().as_secs_f32();
        self.draft_cost_s = if self.draft_cost_s == 0.0 {
            cost
        } else {
            0.7 * self.draft_cost_s + 0.3 * cost
        };
        let stable = self.cfg.stable_partials;
        let u = self.utt.as_mut().expect("checked");
        u.decoded_to = now;
        let prev_decode = std::mem::replace(&mut u.last_decode, text.clone());
        if text.is_empty() || text == u.last_emitted {
            return;
        }
        let emit = if !stable || u.last_emitted.is_empty() {
            true
        } else {
            // Extends what the consumer already has, or the previous decode already agreed with it.
            text.starts_with(&u.last_emitted) || (text == prev_decode && prev_decode != u.last_emitted)
        };
        if emit {
            u.last_emitted = text.clone();
            out.push(Event::Heard {
                id: u.id,
                text,
                is_final: false,
                source: Source::Voice,
            });
        }
    }

    /// Keep enough history for the open utterance, otherwise only the lead-in window.
    fn trim(&mut self) {
        let keep_from = match &self.utt {
            Some(u) => u.start,
            None => self.position().saturating_sub(ms(self.cfg.lead_in_ms) * 3),
        };
        if keep_from > self.buf_start {
            let n = (keep_from - self.buf_start) as usize;
            if n > SAMPLE_RATE as usize {
                self.buf.drain(..n);
                self.buf_start = keep_from;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Energy VAD: speech while a 50 ms block is loud; a segment closes after `hang` samples of quiet.
    struct FakeVad {
        pos: u64,
        start: Option<u64>,
        last_loud: u64,
        hang: u64,
        min_speech: u64,
    }

    impl FakeVad {
        fn new() -> Self {
            Self {
                pos: 0,
                start: None,
                last_loud: 0,
                hang: ms(300),
                min_speech: ms(100),
            }
        }
    }

    impl Vad for FakeVad {
        fn accept(&mut self, chunk: &[f32]) -> VadUpdate {
            let loud = chunk.iter().any(|s| s.abs() > 0.1);
            self.pos += chunk.len() as u64;
            let mut u = VadUpdate::default();
            if loud {
                self.last_loud = self.pos;
                self.start.get_or_insert(self.pos - chunk.len() as u64);
            }
            if let Some(s) = self.start {
                if !loud && self.pos - self.last_loud >= self.hang {
                    self.start = None;
                    if self.last_loud - s >= self.min_speech {
                        u.segments.push(Segment {
                            start: s,
                            end: self.last_loud,
                        });
                    }
                } else {
                    u.in_speech = self.last_loud - s >= self.min_speech || loud;
                }
            }
            u
        }
        fn flush(&mut self) -> VadUpdate {
            let mut u = VadUpdate::default();
            if let Some(s) = self.start.take() {
                u.segments.push(Segment {
                    start: s,
                    end: self.pos,
                });
            }
            u
        }
    }

    /// Says one scripted word per 250 ms of loud audio, ignores silence.
    struct FakeRec {
        words: Vec<&'static str>,
        calls: usize,
        noise: bool,
    }

    impl Recognizer for FakeRec {
        fn transcribe(&mut self, samples: &[f32]) -> String {
            self.calls += 1;
            if self.noise {
                return String::new();
            }
            let loud = samples.iter().filter(|s| s.abs() > 0.1).count();
            let n = (loud * 1000 / SAMPLE_RATE as usize / 250).min(self.words.len());
            self.words[..n].join(" ")
        }
    }

    fn speech(secs: f32) -> Vec<f32> {
        (0..(secs * SAMPLE_RATE as f32) as usize)
            .map(|i| 0.5 * (i as f32 * 0.3).sin())
            .collect()
    }

    fn silence(secs: f32) -> Vec<f32> {
        vec![0.0; (secs * SAMPLE_RATE as f32) as usize]
    }

    fn run(p: &mut Pipeline<FakeVad, FakeRec>, audio: &[f32]) -> Vec<Event> {
        let mut ev = Vec::new();
        for (i, c) in audio.chunks(320).enumerate() {
            ev.extend(p.push(c, i as u64 * 20));
        }
        ev
    }

    fn pipeline(noise: bool) -> Pipeline<FakeVad, FakeRec> {
        let rec = FakeRec {
            words: vec!["scroll", "down", "a", "bit"],
            calls: 0,
            noise,
        };
        Pipeline::new(
            FakeVad::new(),
            rec,
            UtteranceIds::new(),
            PipelineConfig::default(),
        )
    }

    fn heard(ev: &[Event]) -> Vec<(u64, String, bool)> {
        ev.iter()
            .filter_map(|e| match e {
                Event::Heard {
                    id,
                    text,
                    is_final,
                    source,
                } => {
                    assert_eq!(*source, Source::Voice);
                    Some((id.0, text.clone(), *is_final))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn partials_share_an_id_and_grow_then_a_final_closes() {
        let mut p = pipeline(false);
        let mut audio = silence(0.5);
        audio.extend(speech(1.3));
        audio.extend(silence(1.0));
        let ev = run(&mut p, &audio);
        let h = heard(&ev);
        assert!(h.len() >= 3, "{h:?}");
        assert!(h.iter().all(|(id, _, _)| *id == 1));
        let (last, rest) = h.split_last().unwrap();
        assert!(last.2 && last.1 == "scroll down a bit");
        assert!(rest.iter().all(|(_, _, fin)| !fin));
        for w in rest.windows(2) {
            assert!(w[1].1.starts_with(&w[0].1), "partials must extend: {rest:?}");
        }
    }

    #[test]
    fn second_utterance_gets_a_new_id() {
        let mut p = pipeline(false);
        let mut audio = silence(0.3);
        audio.extend(speech(0.6));
        audio.extend(silence(1.0));
        audio.extend(speech(0.6));
        audio.extend(silence(1.0));
        let ev = run(&mut p, &audio);
        let finals: Vec<_> = heard(&ev).into_iter().filter(|h| h.2).collect();
        assert_eq!(finals.len(), 2);
        assert_eq!((finals[0].0, finals[1].0), (1, 2));
    }

    #[test]
    fn noise_that_never_transcribes_is_silent_without_partials() {
        let mut p = pipeline(true);
        let mut audio = silence(0.3);
        audio.extend(speech(0.5));
        audio.extend(silence(1.0));
        let ev = run(&mut p, &audio);
        assert!(ev.is_empty(), "{ev:?}");
    }

    #[test]
    fn unheard_when_partials_were_sent_but_the_final_is_empty() {
        let mut p = pipeline(false);
        let mut audio = silence(0.3);
        audio.extend(speech(0.6));
        let mut ev = run(&mut p, &audio);
        assert!(!heard(&ev).is_empty());
        p.rec.noise = true;
        ev.extend(run(&mut p, &silence(1.0)));
        assert!(
            matches!(ev.last(), Some(Event::Unheard { id }) if id.0 == 1),
            "{ev:?}"
        );
    }

    #[test]
    fn unstable_partial_is_held_until_confirmed() {
        let mut p = pipeline(false);
        let mut audio = silence(0.3);
        audio.extend(speech(0.6));
        let _ = run(&mut p, &audio);
        let u = p.utt.as_mut().expect("utterance open");
        u.last_emitted = "scroll down".into();
        u.last_decode = String::new();
        let mut out = Vec::new();
        // A decode that disagrees with what was emitted is not sent...
        p.rec.words = vec!["scrawl", "dawn", "a", "bit"];
        p.utt.as_mut().unwrap().decoded_to = 0;
        p.draft(&mut out);
        assert!(heard(&out).is_empty(), "{out:?}");
        // ...but is once the next decode repeats it.
        p.utt.as_mut().unwrap().decoded_to = 0;
        p.draft(&mut out);
        assert_eq!(heard(&out).len(), 1, "{out:?}");
    }

    #[test]
    fn finish_closes_an_open_utterance() {
        let mut p = pipeline(false);
        let mut audio = silence(0.3);
        audio.extend(speech(0.8));
        let mut ev = run(&mut p, &audio);
        ev.extend(p.finish(9999));
        let h = heard(&ev);
        assert!(h.last().unwrap().2);
    }

    #[test]
    fn idle_audio_does_not_grow_the_buffer() {
        let mut p = pipeline(false);
        let _ = run(&mut p, &silence(20.0));
        assert!(p.buf.len() < 3 * SAMPLE_RATE as usize);
        assert_eq!(p.position(), 20 * SAMPLE_RATE as u64);
    }
}

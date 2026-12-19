//! The microphone for `ripcord serve`.
//!
//! [`LiveEars`] is the engine's [`Ears`] on top of the listening worker in `ripcord-ears`. It
//! starts the worker, which loads the speech models, the first time listening is turned on, so
//! an engine that is never spoken to pays nothing for voice.

use ripcord_core::Event;
use ripcord_ears::{Heard, Live};
use ripcord_engine::{Ears, Speech};

pub struct LiveEars<F> {
    start: F,
    live: Option<Live>,
}

impl<F: FnMut() -> Result<Live, String>> LiveEars<F> {
    /// `start` loads the models and returns the worker. It runs on first use, and again after a
    /// failure, so fixing what was missing does not need a restart.
    pub fn new(start: F) -> Self {
        Self { start, live: None }
    }
}

impl<F: FnMut() -> Result<Live, String>> Ears for LiveEars<F> {
    fn listen(&mut self, on: bool) -> Result<(), String> {
        if on && self.live.is_none() {
            self.live = Some((self.start)()?);
        }
        if let Some(live) = &self.live {
            live.listen(on);
        }
        Ok(())
    }

    fn is_on(&self) -> bool {
        self.live.as_ref().is_some_and(Live::is_on)
    }

    fn poll(&mut self) -> Vec<Speech> {
        let Some(live) = self.live.as_mut() else {
            return Vec::new();
        };
        live.poll()
            .into_iter()
            .filter_map(|heard| match heard {
                Heard::Event(Event::Heard {
                    id, text, is_final, ..
                }) => Some(Speech::Words {
                    utterance: id.0,
                    text,
                    is_final,
                }),
                Heard::Event(Event::Unheard { id }) => Some(Speech::Nothing { utterance: id.0 }),
                Heard::Event(_) => None,
                Heard::Lost(why) => Some(Speech::Lost(why)),
            })
            .collect()
    }
}

/// Where the speech models are looked for: `RIPCORD_MODELS_DIR`, then `~/.ripcord/models`, then
/// the folder Subtext downloads the same models to.
pub fn models_dir(
    explicit: Option<std::path::PathBuf>,
    home: Option<std::path::PathBuf>,
    has_models: impl Fn(&std::path::Path) -> bool,
) -> Result<std::path::PathBuf, String> {
    if let Some(dir) = explicit {
        return Ok(dir);
    }
    let home = home.ok_or("could not find your home folder to look for the speech models in")?;
    let ours = home.join(".ripcord/models");
    let subtext = home.join(".subtext/models");
    if has_models(&ours) {
        Ok(ours)
    } else if has_models(&subtext) {
        Ok(subtext)
    } else {
        Err(format!(
            "the speech models are not installed. Put silero_vad.onnx and the Parakeet v3 folder in {}, or set RIPCORD_MODELS_DIR",
            ours.display()
        ))
    }
}

/// The real microphone and the real models.
#[cfg(feature = "voice")]
pub fn microphone() -> LiveEars<impl FnMut() -> Result<Live, String>> {
    use ripcord_ears::mic::Mic;
    use ripcord_ears::sherpa::{load_pipeline, SherpaConfig, MODELS_ENV, PARAKEET_DIR, SILERO_FILE};
    use ripcord_ears::{PipelineConfig, UtteranceIds};

    LiveEars::new(|| {
        let dir = models_dir(
            std::env::var_os(MODELS_ENV).map(Into::into),
            std::env::var_os("HOME").map(Into::into),
            |dir| dir.join(SILERO_FILE).is_file() && dir.join(PARAKEET_DIR).is_dir(),
        )?;
        let config = SherpaConfig::new(dir);
        Live::start(
            move || {
                load_pipeline(&config, UtteranceIds::new(), PipelineConfig::default())
                    .map_err(|e| e.to_string())
            },
            || Mic::open().map_err(|e| e.to_string()),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ripcord_ears::{
        Capture, Pipeline, PipelineConfig, Recognizer, Segment, UtteranceIds, Vad, VadUpdate,
    };
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    /// The whole tape is one sentence.
    #[derive(Default)]
    struct OneSentence {
        pos: u64,
    }

    impl Vad for OneSentence {
        fn accept(&mut self, chunk: &[f32]) -> VadUpdate {
            self.pos += chunk.len() as u64;
            VadUpdate {
                in_speech: true,
                segments: Vec::new(),
            }
        }

        fn flush(&mut self) -> VadUpdate {
            VadUpdate {
                in_speech: false,
                segments: vec![Segment {
                    start: 0,
                    end: self.pos,
                }],
            }
        }
    }

    struct Says(&'static str);

    impl Recognizer for Says {
        fn transcribe(&mut self, _: &[f32]) -> String {
            self.0.into()
        }
    }

    struct Hum;

    impl Capture for Hum {
        fn take(&mut self, _: Duration) -> Option<Vec<f32>> {
            std::thread::sleep(Duration::from_millis(1));
            Some(vec![0.5; 1600])
        }
    }

    fn worker() -> Result<Live, String> {
        Live::start(
            || {
                Ok(Pipeline::new(
                    OneSentence::default(),
                    Says("scroll down"),
                    UtteranceIds::new(),
                    PipelineConfig::default(),
                ))
            },
            || Ok(Hum),
        )
    }

    #[test]
    fn the_worker_starts_on_first_use_and_speech_reaches_the_engine_in_its_words() {
        let mut starts = 0;
        let mut ears = LiveEars::new(|| {
            starts += 1;
            worker()
        });
        assert!(!ears.is_on());
        assert!(ears.poll().is_empty());
        ears.listen(false).unwrap();

        ears.listen(true).unwrap();
        assert!(ears.is_on());
        std::thread::sleep(Duration::from_millis(30));
        ears.listen(false).unwrap();
        assert!(!ears.is_on());

        // Turning off ends the sentence: the final words arrive after it.
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut got = Vec::new();
        while !got
            .iter()
            .any(|s| matches!(s, Speech::Words { is_final: true, .. }))
        {
            assert!(Instant::now() < deadline, "timed out with {got:?}");
            got.extend(ears.poll());
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            got.last(),
            Some(&Speech::Words {
                utterance: 1,
                text: "scroll down".into(),
                is_final: true
            })
        );

        ears.listen(true).unwrap();
        drop(ears);
        assert_eq!(starts, 1, "the models are loaded once");
    }

    #[test]
    fn a_failed_start_is_an_error_and_is_tried_again_next_time() {
        let mut tries = 0;
        let mut ears = LiveEars::new(|| {
            tries += 1;
            if tries == 1 {
                Err("the speech models are not installed".to_string())
            } else {
                worker()
            }
        });
        assert_eq!(
            ears.listen(true).unwrap_err(),
            "the speech models are not installed"
        );
        assert!(!ears.is_on());
        ears.listen(true).unwrap();
        assert!(ears.is_on());
    }

    #[test]
    fn models_are_found_where_they_were_put() {
        let home = Some(PathBuf::from("/Users/someone"));
        let nowhere = |_: &Path| false;
        assert_eq!(
            models_dir(Some("/tmp/models".into()), home.clone(), nowhere).unwrap(),
            PathBuf::from("/tmp/models")
        );
        let subtext_only = |dir: &Path| dir.ends_with(".subtext/models");
        assert_eq!(
            models_dir(None, home.clone(), subtext_only).unwrap(),
            PathBuf::from("/Users/someone/.subtext/models")
        );
        assert_eq!(
            models_dir(None, home.clone(), |_| true).unwrap(),
            PathBuf::from("/Users/someone/.ripcord/models")
        );
        let missing = models_dir(None, home, nowhere).unwrap_err();
        assert!(missing.contains("/Users/someone/.ripcord/models"), "{missing}");
        assert!(models_dir(None, None, nowhere).is_err());
    }
}

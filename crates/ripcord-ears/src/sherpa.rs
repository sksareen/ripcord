// Adapted from the Subtext repo (github.com/sksareen/subtext, local checkout
// the Subtext repository), branch claude/project-thread-yhnnf3, commit
// ca9b321e1d052fb22a7161f8f849a5b586152dc9, file crates/subtext-live/src/models.rs
// (`vad()` and `Parakeet::load()` model configs). Wrapped in the Ripcord `Vad` / `Recognizer` traits.
//
//! Silero VAD and Parakeet TDT 0.6B v3 (int8, NeMo transducer) on sherpa-onnx.
//!
//! Do not link whisper.cpp or llama.cpp into the same binary: duplicate ggml symbols crash.

use std::fmt;
use std::path::{Path, PathBuf};

use sherpa_onnx::{
    OfflineRecognizer, OfflineRecognizerConfig, SileroVadModelConfig, VadModelConfig, VoiceActivityDetector,
};

use crate::pipeline::{Recognizer, Segment, Vad, VadUpdate};
use crate::SAMPLE_RATE;

/// Directory name of the Parakeet v3 int8 export inside the models dir.
pub const PARAKEET_DIR: &str = "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8";
/// File name of the Silero VAD model inside the models dir.
pub const SILERO_FILE: &str = "silero_vad.onnx";
/// Environment variable naming the models directory.
pub const MODELS_ENV: &str = "RIPCORD_MODELS_DIR";

#[derive(Debug)]
pub struct SherpaError(pub String);

impl fmt::Display for SherpaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SherpaError {}

#[derive(Debug, Clone)]
pub struct SherpaConfig {
    /// Holds `silero_vad.onnx` and the `sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/` directory.
    pub models_dir: PathBuf,
    /// Silero speech probability threshold.
    pub vad_threshold: f32,
    /// Silence that closes a segment. This is most of the end-of-speech latency.
    pub min_silence_s: f32,
    /// Speech needed before the VAD reports it. This is part of the first-partial latency.
    pub min_speech_s: f32,
    /// Longer speech is split into segments of this length.
    pub max_speech_s: f32,
    /// ONNX threads for Parakeet.
    pub threads: usize,
}

impl SherpaConfig {
    pub fn new(models_dir: impl Into<PathBuf>) -> Self {
        Self {
            models_dir: models_dir.into(),
            vad_threshold: 0.5,
            min_silence_s: 0.3,
            min_speech_s: 0.1,
            max_speech_s: 15.0,
            threads: 4,
        }
    }

    /// Reads the models directory from `RIPCORD_MODELS_DIR`.
    pub fn from_env() -> Result<Self, SherpaError> {
        match std::env::var_os(MODELS_ENV) {
            Some(dir) => Ok(Self::new(dir)),
            None => Err(SherpaError(format!(
                "set {MODELS_ENV} to a directory containing {SILERO_FILE} and {PARAKEET_DIR}/"
            ))),
        }
    }
}

fn existing(p: &Path) -> Result<Option<String>, SherpaError> {
    if p.exists() {
        Ok(Some(p.to_string_lossy().into_owned()))
    } else {
        Err(SherpaError(format!("missing model file {}", p.display())))
    }
}

pub struct SileroVad(VoiceActivityDetector);

impl SileroVad {
    pub fn load(cfg: &SherpaConfig) -> Result<Self, SherpaError> {
        let config = VadModelConfig {
            silero_vad: SileroVadModelConfig {
                model: existing(&cfg.models_dir.join(SILERO_FILE))?,
                threshold: cfg.vad_threshold,
                min_silence_duration: cfg.min_silence_s,
                min_speech_duration: cfg.min_speech_s,
                window_size: 512,
                max_speech_duration: cfg.max_speech_s,
            },
            sample_rate: SAMPLE_RATE as i32,
            num_threads: 1,
            provider: Some("cpu".into()),
            ..Default::default()
        };
        VoiceActivityDetector::create(&config, 60.0)
            .map(Self)
            .ok_or_else(|| SherpaError("could not load Silero VAD".into()))
    }

    fn drain(&mut self, in_speech_after: bool) -> VadUpdate {
        let mut update = VadUpdate {
            in_speech: in_speech_after,
            segments: Vec::new(),
        };
        while let Some(seg) = self.0.front() {
            let start = seg.start().max(0) as u64;
            update.segments.push(Segment {
                start,
                end: start + seg.samples().len() as u64,
            });
            self.0.pop();
        }
        update
    }
}

impl Vad for SileroVad {
    fn accept(&mut self, chunk: &[f32]) -> VadUpdate {
        self.0.accept_waveform(chunk);
        let detected = self.0.detected();
        self.drain(detected)
    }

    fn flush(&mut self) -> VadUpdate {
        self.0.flush();
        self.drain(false)
    }
}

pub struct Parakeet(OfflineRecognizer);

impl Parakeet {
    pub fn load(cfg: &SherpaConfig) -> Result<Self, SherpaError> {
        let dir = cfg.models_dir.join(PARAKEET_DIR);
        let mut config = OfflineRecognizerConfig::default();
        let m = &mut config.model_config;
        m.transducer.encoder = existing(&dir.join("encoder.int8.onnx"))?;
        m.transducer.decoder = existing(&dir.join("decoder.int8.onnx"))?;
        m.transducer.joiner = existing(&dir.join("joiner.int8.onnx"))?;
        m.tokens = existing(&dir.join("tokens.txt"))?;
        m.model_type = Some("nemo_transducer".into());
        m.num_threads = cfg.threads as i32;
        m.provider = Some("cpu".into());
        OfflineRecognizer::create(&config)
            .map(Self)
            .ok_or_else(|| SherpaError(format!("could not load Parakeet from {}", dir.display())))
    }
}

impl Recognizer for Parakeet {
    fn transcribe(&mut self, samples: &[f32]) -> String {
        if samples.len() < SAMPLE_RATE as usize / 10 {
            return String::new();
        }
        let stream = self.0.create_stream();
        stream.accept_waveform(SAMPLE_RATE as i32, samples);
        self.0.decode(&stream);
        stream.get_result().map(|r| r.text).unwrap_or_default()
    }
}

/// Loads both models and returns a ready pipeline.
pub fn load_pipeline(
    cfg: &SherpaConfig,
    ids: crate::UtteranceIds,
    pcfg: crate::PipelineConfig,
) -> Result<crate::Pipeline<SileroVad, Parakeet>, SherpaError> {
    Ok(crate::Pipeline::new(
        SileroVad::load(cfg)?,
        Parakeet::load(cfg)?,
        ids,
        pcfg,
    ))
}

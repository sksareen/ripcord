//! Speech front end for Ripcord.
//!
//! Audio (16 kHz mono f32) goes into a [`Pipeline`]; [`ripcord_core::Event::Heard`] and
//! [`ripcord_core::Event::Unheard`] come out. The pipeline is generic over a [`Vad`] and a
//! [`Recognizer`], so everything here except the engines themselves is platform independent and
//! testable with fakes.
//!
//! Features:
//! - none: pipeline, ids, WAV reader, resampler, and [`Live`], which runs a pipeline on its own
//!   thread and opens the microphone only while listening is on.
//! - `sherpa`: Silero VAD and Parakeet v3 on sherpa-onnx ([`sherpa`]).
//! - `mic`: cpal microphone capture ([`mic`]).

pub mod ids;
pub mod live;
pub mod pipeline;
pub mod resample;
pub mod wav;

#[cfg(feature = "sherpa")]
pub mod sherpa;

#[cfg(feature = "mic")]
pub mod mic;

pub use ids::UtteranceIds;
pub use live::{Capture, Heard, Live};
pub use pipeline::{Pipeline, PipelineConfig, Recognizer, Segment, Vad, VadUpdate};
pub use resample::Resampler;
pub use wav::{read_wav_16k, Wav, WavError};

/// Sample rate every engine in this crate runs at.
pub const SAMPLE_RATE: u32 = 16_000;

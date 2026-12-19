//! Microphone capture: cpal default input device, converted to 16 kHz mono f32.
//!
//! Opening the stream triggers the macOS microphone permission prompt for the host app. Nothing
//! in the automated tests or benchmarks calls this; run `examples/listen.rs` yourself.

use std::fmt;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

use crate::resample::Resampler;

#[derive(Debug)]
pub struct MicError(pub String);

impl fmt::Display for MicError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MicError {}

/// A block of 16 kHz mono samples and the time it reached us.
pub type Block = (Vec<f32>, Instant);

/// An open microphone. Dropping it stops capture. Keep it on the thread that created it
/// (cpal streams are not `Send` on every platform).
pub struct Mic {
    _stream: cpal::Stream,
    rx: Receiver<Block>,
    pub device_name: String,
    pub native_rate: u32,
    pub native_channels: u16,
}

impl Mic {
    /// Opens the default input device and starts capturing.
    pub fn open() -> Result<Self, MicError> {
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or_else(|| MicError("no default input device".into()))?;
        let device_name = device.name().unwrap_or_else(|_| "unknown".into());
        let supported = device
            .default_input_config()
            .map_err(|e| MicError(format!("input config: {e}")))?;
        let (rate, channels) = (supported.sample_rate().0, supported.channels());
        let (tx, rx) = mpsc::channel::<Block>();
        let err_fn = |e| eprintln!("microphone stream error: {e}");
        let config: cpal::StreamConfig = supported.clone().into();
        let stream = match supported.sample_format() {
            SampleFormat::F32 => build::<f32>(&device, &config, rate, channels, tx, err_fn),
            SampleFormat::I16 => build::<i16>(&device, &config, rate, channels, tx, err_fn),
            SampleFormat::U16 => build::<u16>(&device, &config, rate, channels, tx, err_fn),
            SampleFormat::I32 => build::<i32>(&device, &config, rate, channels, tx, err_fn),
            other => return Err(MicError(format!("unsupported sample format {other:?}"))),
        }?;
        stream
            .play()
            .map_err(|e| MicError(format!("start capture: {e}")))?;
        Ok(Self {
            _stream: stream,
            rx,
            device_name,
            native_rate: rate,
            native_channels: channels,
        })
    }

    /// Everything captured since the last call, waiting up to `timeout` for the first block.
    /// `None` once the stream has died.
    pub fn take(&self, timeout: Duration) -> Option<Vec<f32>> {
        let mut out = match self.rx.recv_timeout(timeout) {
            Ok((s, _)) => s,
            Err(RecvTimeoutError::Timeout) => return Some(Vec::new()),
            Err(RecvTimeoutError::Disconnected) => return None,
        };
        while let Ok((s, _)) = self.rx.try_recv() {
            out.extend_from_slice(&s);
        }
        Some(out)
    }
}

impl crate::live::Capture for Mic {
    fn take(&mut self, timeout: Duration) -> Option<Vec<f32>> {
        Mic::take(self, timeout)
    }
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    rate: u32,
    channels: u16,
    tx: mpsc::Sender<Block>,
    err_fn: impl FnMut(cpal::StreamError) + Send + 'static,
) -> Result<cpal::Stream, MicError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let mut resampler = Resampler::new(rate, channels as usize);
    let mut scratch: Vec<f32> = Vec::new();
    device
        .build_input_stream(
            config,
            move |data: &[T], _| {
                scratch.clear();
                scratch.extend(data.iter().map(|s| s.to_sample::<f32>()));
                let out = resampler.process(&scratch);
                if !out.is_empty() {
                    let _ = tx.send((out, Instant::now()));
                }
            },
            err_fn,
            None,
        )
        .map_err(|e| MicError(format!("build input stream: {e}")))
}

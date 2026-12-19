//! Minimal WAV reader: PCM 8/16/24/32-bit and float32, any channel count, down-mixed to mono and
//! resampled to 16 kHz on request. Also a tiny 16-bit encoder used by tests and tools.

use std::fmt;
use std::path::Path;

use crate::resample::to_16k_mono;

#[derive(Debug)]
pub enum WavError {
    Io(std::io::Error),
    Format(String),
}

impl fmt::Display for WavError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WavError::Io(e) => write!(f, "io: {e}"),
            WavError::Format(m) => write!(f, "wav: {m}"),
        }
    }
}

impl std::error::Error for WavError {}

impl From<std::io::Error> for WavError {
    fn from(e: std::io::Error) -> Self {
        WavError::Io(e)
    }
}

/// Decoded audio: mono f32 at the file's own sample rate.
#[derive(Debug, Clone, PartialEq)]
pub struct Wav {
    pub sample_rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

impl Wav {
    pub fn duration_secs(&self) -> f64 {
        self.samples.len() as f64 / self.sample_rate.max(1) as f64
    }

    /// Resampled to 16 kHz (a copy when already there).
    pub fn to_16k(&self) -> Vec<f32> {
        to_16k_mono(&self.samples, self.sample_rate, 1)
    }
}

fn u16le(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32le(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Parses a WAV file held in memory.
pub fn parse_wav(bytes: &[u8]) -> Result<Wav, WavError> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(WavError::Format("not a RIFF/WAVE file".into()));
    }
    let mut pos = 12;
    let mut fmt: Option<(u16, u16, u32, u16)> = None; // tag, channels, rate, bits
    let mut data: Option<&[u8]> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32le(bytes, pos + 4) as usize;
        let body = pos + 8;
        // Streaming writers leave 0xFFFFFFFF in the data size: take the rest of the file.
        let end = body.saturating_add(size).min(bytes.len());
        match id {
            b"fmt " if end - body >= 16 => {
                let mut tag = u16le(bytes, body);
                let channels = u16le(bytes, body + 2);
                let rate = u32le(bytes, body + 4);
                let bits = u16le(bytes, body + 14);
                if tag == 0xFFFE && end - body >= 26 {
                    tag = u16le(bytes, body + 24); // extensible: sub-format GUID starts with the tag
                }
                fmt = Some((tag, channels, rate, bits));
            }
            b"data" => {
                data = Some(&bytes[body..end]);
                break;
            }
            _ => {}
        }
        pos = end + (size & 1);
    }
    let (tag, channels, rate, bits) = fmt.ok_or_else(|| WavError::Format("no fmt chunk".into()))?;
    let data = data.ok_or_else(|| WavError::Format("no data chunk".into()))?;
    if channels == 0 || rate == 0 {
        return Err(WavError::Format("zero channels or sample rate".into()));
    }
    let ch = channels as usize;
    let width = (bits as usize / 8).max(1);
    let all: Vec<f32> = match (tag, bits) {
        (1, 8) => data.iter().map(|&b| (b as f32 - 128.0) / 128.0).collect(),
        (1, 16) => data
            .chunks_exact(width)
            .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
            .collect(),
        (1, 24) => data
            .chunks_exact(width)
            .map(|b| (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0)
            .collect(),
        (1, 32) => data
            .chunks_exact(width)
            .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0)
            .collect(),
        (3, 32) => data
            .chunks_exact(width)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect(),
        _ => {
            return Err(WavError::Format(format!(
                "unsupported format tag {tag} with {bits} bits"
            )))
        }
    };
    let samples = all
        .chunks_exact(ch)
        .map(|f| {
            if ch == 1 {
                f[0]
            } else {
                f.iter().sum::<f32>() / ch as f32
            }
        })
        .collect();
    Ok(Wav {
        sample_rate: rate,
        channels,
        samples,
    })
}

pub fn read_wav(path: impl AsRef<Path>) -> Result<Wav, WavError> {
    parse_wav(&std::fs::read(path)?)
}

/// Reads a WAV file as 16 kHz mono f32, whatever it was recorded as.
pub fn read_wav_16k(path: impl AsRef<Path>) -> Result<Vec<f32>, WavError> {
    Ok(read_wav(path)?.to_16k())
}

/// Encodes mono f32 as a 16-bit PCM WAV.
pub fn encode_wav_i16(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_16_bit_mono() {
        let x: Vec<f32> = (0..1600).map(|i| ((i as f32) * 0.01).sin() * 0.4).collect();
        let w = parse_wav(&encode_wav_i16(&x, 16_000)).unwrap();
        assert_eq!((w.sample_rate, w.channels), (16_000, 1));
        assert_eq!(w.samples.len(), x.len());
        assert!(w.samples.iter().zip(&x).all(|(a, b)| (a - b).abs() < 1e-3));
    }

    fn stereo_float_wav(rate: u32) -> Vec<u8> {
        let frames = 4800usize;
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + frames as u32 * 8).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&3u16.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * 8).to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(b"LIST");
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&[1, 2, 3, 0]); // odd-sized chunk plus pad byte
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(frames as u32 * 8).to_le_bytes());
        for _ in 0..frames {
            out.extend_from_slice(&0.5f32.to_le_bytes());
            out.extend_from_slice(&0.1f32.to_le_bytes());
        }
        out
    }

    #[test]
    fn reads_stereo_float_and_skips_unknown_chunks() {
        let w = parse_wav(&stereo_float_wav(48_000)).unwrap();
        assert_eq!((w.sample_rate, w.channels, w.samples.len()), (48_000, 2, 4800));
        assert!((w.samples[0] - 0.3).abs() < 1e-6);
        let y = w.to_16k();
        assert_eq!(y.len(), 1600);
        assert!((y[800] - 0.3).abs() < 0.02);
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_wav(b"hello").is_err());
        let mut w = encode_wav_i16(&[0.0; 10], 16_000);
        w[20] = 99; // unknown format tag
        assert!(parse_wav(&w).is_err());
    }
}

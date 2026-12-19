//! Streaming windowed-sinc resampler to 16 kHz mono. Small and dependency free; good enough for
//! speech (48 kHz or 44.1 kHz microphones and WAV files down to 16 kHz).

use std::f64::consts::PI;

use crate::SAMPLE_RATE;

/// Zero crossings of the low-pass kernel on each side. 8 gives a clean speech band.
const ZERO_CROSSINGS: f64 = 8.0;

/// Converts interleaved audio at any rate to 16 kHz mono, a block at a time.
pub struct Resampler {
    channels: usize,
    /// Input samples per output sample.
    step: f64,
    /// Low-pass cutoff relative to the input Nyquist (1.0 when upsampling).
    cutoff: f64,
    /// Kernel half width in input samples.
    radius: usize,
    passthrough: bool,
    /// Mono input history. The first `radius` entries are leading zeros.
    buf: Vec<f32>,
    /// Position of the next output sample in `buf`.
    pos: f64,
}

impl Resampler {
    pub fn new(in_rate: u32, channels: usize) -> Self {
        Self::to_rate(in_rate, channels, SAMPLE_RATE)
    }

    pub fn to_rate(in_rate: u32, channels: usize, out_rate: u32) -> Self {
        let channels = channels.max(1);
        let passthrough = in_rate == out_rate;
        let step = in_rate.max(1) as f64 / out_rate.max(1) as f64;
        let cutoff = (1.0 / step).min(1.0) * 0.95;
        let radius = (ZERO_CROSSINGS / cutoff).ceil() as usize;
        Self {
            channels,
            step,
            cutoff,
            radius,
            passthrough,
            buf: vec![0.0; radius],
            pos: radius as f64,
        }
    }

    /// Feeds interleaved samples, returns whatever 16 kHz mono output is ready.
    pub fn process(&mut self, interleaved: &[f32]) -> Vec<f32> {
        let ch = self.channels;
        let mono = interleaved.chunks_exact(ch).map(|f| {
            if ch == 1 {
                f[0]
            } else {
                f.iter().sum::<f32>() / ch as f32
            }
        });
        if self.passthrough {
            return mono.collect();
        }
        self.buf.extend(mono);
        let r = self.radius as f64;
        let mut out = Vec::new();
        while self.pos + r < self.buf.len() as f64 {
            let centre = self.pos;
            let lo = (centre - r).ceil() as usize;
            let hi = (centre + r).floor() as usize;
            let mut acc = 0.0f64;
            let mut norm = 0.0f64;
            for (i, &x) in self.buf[lo..=hi].iter().enumerate() {
                let d = (lo + i) as f64 - centre;
                let t = self.cutoff * d;
                let sinc = if t.abs() < 1e-9 {
                    1.0
                } else {
                    (PI * t).sin() / (PI * t)
                };
                let hann = 0.5 * (1.0 + (PI * d / r).cos());
                let w = sinc * hann;
                acc += w * x as f64;
                norm += w;
            }
            out.push(if norm.abs() > 1e-12 {
                (acc / norm) as f32
            } else {
                0.0
            });
            self.pos += self.step;
        }
        // Drop input that no later output can reach.
        let keep_from = ((self.pos - r).floor().max(0.0)) as usize;
        if keep_from > 0 {
            self.buf.drain(..keep_from);
            self.pos -= keep_from as f64;
        }
        out
    }
}

/// One-shot conversion of interleaved audio to 16 kHz mono.
pub fn to_16k_mono(interleaved: &[f32], in_rate: u32, channels: usize) -> Vec<f32> {
    let mut r = Resampler::new(in_rate, channels);
    let mut out = r.process(interleaved);
    // Flush the filter tail with silence so short clips keep their last samples.
    out.extend(r.process(&vec![0.0; r.radius * 2 * channels.max(1)]));
    let want = (interleaved.len() / channels.max(1)) as f64 / (in_rate as f64 / SAMPLE_RATE as f64);
    out.truncate(want.round() as usize);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, secs: f32, hz: f32) -> Vec<f32> {
        (0..(rate as f32 * secs) as usize)
            .map(|i| (2.0 * std::f32::consts::PI * hz * i as f32 / rate as f32).sin() * 0.5)
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn same_rate_is_identity() {
        let x = tone(16_000, 0.1, 440.0);
        assert_eq!(to_16k_mono(&x, 16_000, 1), x);
    }

    #[test]
    fn downsamples_48k_with_the_right_length_and_level() {
        let x = tone(48_000, 1.0, 440.0);
        let y = to_16k_mono(&x, 48_000, 1);
        assert_eq!(y.len(), 16_000);
        let mid = &y[2_000..14_000];
        assert!(
            (rms(mid) - rms(&x)).abs() < 0.02,
            "rms {} vs {}",
            rms(mid),
            rms(&x)
        );
    }

    #[test]
    fn rejects_content_above_the_new_nyquist() {
        let x = tone(48_000, 1.0, 12_000.0);
        let y = to_16k_mono(&x, 48_000, 1);
        assert!(rms(&y[2_000..14_000]) < 0.02);
    }

    #[test]
    fn stereo_is_averaged() {
        let x: Vec<f32> = (0..4_800).flat_map(|_| [0.5, -0.5]).collect();
        let y = to_16k_mono(&x, 48_000, 2);
        assert!(y.iter().all(|v| v.abs() < 1e-3));
    }

    #[test]
    fn streaming_matches_one_shot() {
        let x = tone(44_100, 0.5, 300.0);
        let whole = to_16k_mono(&x, 44_100, 1);
        let mut r = Resampler::new(44_100, 1);
        let mut parts = Vec::new();
        for c in x.chunks(441) {
            parts.extend(r.process(c));
        }
        let n = parts.len().min(whole.len());
        for i in 0..n {
            assert!((parts[i] - whole[i]).abs() < 1e-4, "sample {i}");
        }
        assert!(n > 7_000);
    }
}

//! Feeds WAV files through the speech pipeline and reports latency as JSON on stdout.
//!
//!   RIPCORD_MODELS_DIR=~/.subtext/models \
//!   cargo run --release -p ripcord-ears --features sherpa --example bench_wav -- \
//!       [--fast] [--runs N] [--min-silence S] a.wav b.wav ...
//!
//! Paced mode (default) delivers 20 ms chunks at real-time speed, each at the moment its last
//! sample would exist, so latencies are what a live speaker would see. `--fast` feeds as quickly
//! as the pipeline will take it and reports only compute figures. The microphone is never opened.
//!
//! Expected text for accuracy is taken from the file name: `scroll_down.wav` -> "scroll down".
//! Speech start/end are found from frame energy (20 ms RMS above 5% of the loudest frame).

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ripcord_core::Event;
use ripcord_ears::sherpa::{Parakeet, SherpaConfig, SileroVad};
use ripcord_ears::{read_wav_16k, Pipeline, PipelineConfig, UtteranceIds, SAMPLE_RATE};
use serde_json::{json, Value};

const CHUNK: usize = SAMPLE_RATE as usize / 50; // 20 ms

struct Run {
    first_partial_ms: Option<f64>,
    final_ms: Option<f64>,
    final_text: String,
    partials: Vec<(f64, String)>,
    compute_s: f64,
    wall_s: f64,
}

fn normalize(s: &str) -> String {
    let kept: String = s
        .chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// (start, end) seconds of the voiced part, from 20 ms frame energy.
fn speech_bounds(x: &[f32]) -> (f64, f64) {
    let rms: Vec<f32> = x
        .chunks(CHUNK)
        .map(|c| (c.iter().map(|s| s * s).sum::<f32>() / c.len() as f32).sqrt())
        .collect();
    let peak = rms.iter().cloned().fold(0.0, f32::max);
    let thr = (0.05 * peak).max(0.002);
    let first = rms.iter().position(|&r| r > thr).unwrap_or(0);
    let last = rms.iter().rposition(|&r| r > thr).unwrap_or(0);
    (first as f64 * 0.02, (last + 1) as f64 * 0.02)
}

fn run_once(
    audio: &[f32],
    rec: &mut Parakeet,
    scfg: &SherpaConfig,
    pcfg: &PipelineConfig,
    paced: bool,
    bounds: (f64, f64),
) -> Result<Run, Box<dyn std::error::Error>> {
    let vad = SileroVad::load(scfg)?;
    let mut pipeline = Pipeline::new(vad, &mut *rec, UtteranceIds::new(), pcfg.clone());
    let (tx, rx) = mpsc::channel::<Vec<f32>>();
    let owned = audio.to_vec();
    let t0 = Instant::now();
    let feeder = std::thread::spawn(move || {
        for (i, c) in owned.chunks(CHUNK).enumerate() {
            if paced {
                let due = t0 + Duration::from_secs_f64(((i + 1) * CHUNK) as f64 / SAMPLE_RATE as f64);
                if let Some(wait) = due.checked_duration_since(Instant::now()) {
                    std::thread::sleep(wait);
                }
            }
            if tx.send(c.to_vec()).is_err() {
                return;
            }
        }
    });

    let speech_start = t0 + Duration::from_secs_f64(bounds.0);
    let speech_end = t0 + Duration::from_secs_f64(bounds.1);
    let mut compute = Duration::ZERO;
    let mut stamped: Vec<(Instant, Event)> = Vec::new();
    while let Ok(mut block) = rx.recv() {
        while let Ok(more) = rx.try_recv() {
            block.extend_from_slice(&more);
        }
        let c0 = Instant::now();
        let events = pipeline.push(&block, t0.elapsed().as_millis() as u64);
        let now = Instant::now();
        compute += now - c0;
        stamped.extend(events.into_iter().map(|e| (now, e)));
    }
    let c0 = Instant::now();
    let events = pipeline.finish(t0.elapsed().as_millis() as u64);
    let now = Instant::now();
    compute += now - c0;
    stamped.extend(events.into_iter().map(|e| (now, e)));
    feeder.join().ok();
    let wall = t0.elapsed();

    let mut run = Run {
        first_partial_ms: None,
        final_ms: None,
        final_text: String::new(),
        partials: Vec::new(),
        compute_s: compute.as_secs_f64(),
        wall_s: wall.as_secs_f64(),
    };
    for (at, e) in stamped {
        match e {
            Event::Heard {
                text,
                is_final: false,
                ..
            } => {
                let ms = at.saturating_duration_since(speech_start).as_secs_f64() * 1000.0;
                run.partials.push((ms, text));
                if run.first_partial_ms.is_none() {
                    run.first_partial_ms = Some(ms);
                }
            }
            Event::Heard {
                text, is_final: true, ..
            } if run.final_ms.is_none() => {
                run.final_ms = Some(at.saturating_duration_since(speech_end).as_secs_f64() * 1000.0);
                run.final_text = text;
            }
            _ => {}
        }
    }
    Ok(run)
}

fn pctl(mut v: Vec<f64>, q: f64, scale: f64) -> Value {
    if v.is_empty() {
        return Value::Null;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let i = ((v.len() - 1) as f64 * q).round() as usize;
    json!((v[i] * scale).round() / scale)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut paced = true;
    let mut runs = 1usize;
    let mut min_silence: Option<f32> = None;
    let mut files: Vec<PathBuf> = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--fast" => paced = false,
            "--min-silence" => min_silence = Some(args.next().ok_or("--min-silence needs seconds")?.parse()?),
            "--runs" => runs = args.next().ok_or("--runs needs a number")?.parse()?,
            _ => files.push(a.into()),
        }
    }
    if files.is_empty() {
        return Err("usage: bench_wav [--fast] [--runs N] [--min-silence S] file.wav ...".into());
    }
    let mut scfg = SherpaConfig::from_env()?;
    if let Some(m) = min_silence {
        scfg.min_silence_s = m;
    }
    let pcfg = PipelineConfig::default();

    let t = Instant::now();
    let mut rec = Parakeet::load(&scfg)?;
    drop(SileroVad::load(&scfg)?);
    let model_load_ms = t.elapsed().as_secs_f64() * 1000.0;

    let mut out_files = Vec::new();
    for path in &files {
        let audio = read_wav_16k(path)?;
        let duration = audio.len() as f64 / SAMPLE_RATE as f64;
        let bounds = speech_bounds(&audio);
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let expected = normalize(&stem);
        let mut results = Vec::new();
        for _ in 0..runs {
            results.push(run_once(&audio, &mut rec, &scfg, &pcfg, paced, bounds)?);
        }
        let ok = results
            .iter()
            .filter(|r| normalize(&r.final_text) == expected)
            .count();
        let fp: Vec<f64> = results.iter().filter_map(|r| r.first_partial_ms).collect();
        let fin: Vec<f64> = results.iter().filter_map(|r| r.final_ms).collect();
        let rtf: Vec<f64> = results.iter().map(|r| r.compute_s / duration).collect();
        out_files.push(json!({
            "file": path.file_name().map(|s| s.to_string_lossy().into_owned()),
            "audio_duration_s": duration,
            "speech_start_s": bounds.0,
            "speech_end_s": bounds.1,
            "expected": expected,
            "summary": {
                "runs": results.len(),
                "exact_match": ok,
                "first_partial_ms": { "p50": pctl(fp.clone(), 0.5, 10.0), "worst": pctl(fp, 1.0, 10.0) },
                "end_to_final_ms": { "p50": pctl(fin.clone(), 0.5, 10.0), "worst": pctl(fin, 1.0, 10.0) },
                "rtf_compute": { "p50": pctl(rtf.clone(), 0.5, 10000.0), "worst": pctl(rtf, 1.0, 10000.0) },
            },
            "runs": results.iter().map(|r| json!({
                "first_partial_ms": r.first_partial_ms.map(|v| (v * 10.0).round() / 10.0),
                "end_to_final_ms": r.final_ms.map(|v| (v * 10.0).round() / 10.0),
                "final_text": r.final_text,
                "partials": r.partials.iter().map(|(ms, t)| json!([(ms * 10.0).round() / 10.0, t])).collect::<Vec<_>>(),
                "compute_s": r.compute_s,
                "wall_s": r.wall_s,
                "rtf": r.compute_s / duration,
            })).collect::<Vec<_>>(),
        }));
    }
    let report = json!({
        "mode": if paced { "paced_realtime" } else { "fast_unpaced" },
        "runs_per_file": runs,
        "model_load_ms": (model_load_ms * 10.0).round() / 10.0,
        "models_dir": scfg.models_dir,
        "vad": { "threshold": scfg.vad_threshold, "min_silence_s": scfg.min_silence_s, "min_speech_s": scfg.min_speech_s },
        "pipeline": {
            "lead_in_ms": pcfg.lead_in_ms, "draft_interval_ms": pcfg.draft_interval_ms,
            "min_draft_ms": pcfg.min_draft_ms, "stable_partials": pcfg.stable_partials,
        },
        "definitions": {
            "first_partial_ms": "first Heard{is_final:false} wall time minus wall time the first voiced 20 ms frame finished arriving (paced mode only meaningful)",
            "end_to_final_ms": "Heard{is_final:true} wall time minus wall time the last voiced frame finished arriving",
            "rtf_compute": "time spent inside Pipeline::push/finish divided by audio duration",
        },
        "files": out_files,
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

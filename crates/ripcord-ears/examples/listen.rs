//! Live microphone -> events. Run it yourself (it opens the microphone):
//!
//!   RIPCORD_MODELS_DIR=~/.subtext/models \
//!   cargo run --release -p ripcord-ears --features sherpa,mic --example listen
//!
//! Prints one JSON event per line (the same shape the session consumes). Ctrl-C to stop.

use std::time::{Duration, Instant};

use ripcord_ears::mic::Mic;
use ripcord_ears::sherpa::{load_pipeline, SherpaConfig};
use ripcord_ears::{PipelineConfig, UtteranceIds};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = SherpaConfig::from_env()?;
    eprintln!("loading models from {}", cfg.models_dir.display());
    let mut pipeline = load_pipeline(&cfg, UtteranceIds::new(), PipelineConfig::default())?;
    let mic = Mic::open()?;
    eprintln!(
        "listening on {:?} ({} Hz, {} ch)",
        mic.device_name, mic.native_rate, mic.native_channels
    );
    let t0 = Instant::now();
    while let Some(samples) = mic.take(Duration::from_millis(50)) {
        if samples.is_empty() {
            continue;
        }
        for event in pipeline.push(&samples, t0.elapsed().as_millis() as u64) {
            println!("{}", serde_json::to_string(&event)?);
        }
    }
    eprintln!("microphone stream ended");
    Ok(())
}

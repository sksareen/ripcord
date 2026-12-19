//! A stand-in engine for building clients: `cargo run -p ripcord-engine --example demo`.
//!
//! It speaks the real protocol on standard input and output, against an in-memory mail app and a
//! scripted model. Nothing on this computer is read or touched. Try:
//!
//! ```text
//! {"v":1,"type":"hello","client":"me"}
//! {"v":1,"type":"text","text":"archive the first message"}
//! {"v":1,"type":"text","text":"send bob an email about lunch"}
//! ```
//!
//! `--mode guide` (or `dry-run`, `background`, `drive`) sets the starting mode.

#[path = "../demo_support.rs"]
mod demo_support;

use ripcord_core::Mode;
use ripcord_engine::{serve, NoTouch};
use std::io::BufReader;

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = match args
        .iter()
        .position(|a| a == "--mode")
        .and_then(|i| args.get(i + 1))
    {
        None => Mode::Drive,
        Some(name) => match name.as_str() {
            "dry-run" => Mode::DryRun,
            "guide" => Mode::Guide,
            "background" => Mode::Background,
            "drive" => Mode::Drive,
            other => {
                eprintln!("\"{other}\" is not a mode. Use dry-run, guide, background or drive.");
                return std::process::ExitCode::from(2);
            }
        },
    };
    let (mut engine, _desktop) = demo_support::engine(mode);
    match serve(
        &mut engine,
        BufReader::new(std::io::stdin()),
        std::io::stdout().lock(),
        NoTouch,
    ) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("the connection to the client broke: {why}");
            std::process::ExitCode::FAILURE
        }
    }
}

//! The `ripcord` command.

#[cfg(target_os = "macos")]
mod bench;
#[cfg(target_os = "macos")]
mod mac;
// The parts below do not need a Mac, so they are built and tested everywhere.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod models;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod run;
// Used only when the `voice` feature links the microphone in. Always built, so it is always
// tested.
#[cfg_attr(not(all(target_os = "macos", feature = "voice")), allow(dead_code))]
mod voice;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod words;

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    mac::main()
}

#[cfg(not(target_os = "macos"))]
fn main() -> std::process::ExitCode {
    eprintln!("ripcord can only look at and control macOS for now. Windows support is planned.");
    std::process::ExitCode::from(2)
}

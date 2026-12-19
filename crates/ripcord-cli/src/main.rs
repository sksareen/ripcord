//! The `ripcord` command.

#[cfg(target_os = "macos")]
mod bench;
#[cfg(target_os = "macos")]
mod mac;

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    mac::main()
}

#[cfg(not(target_os = "macos"))]
fn main() -> std::process::ExitCode {
    eprintln!("ripcord can only look at and control macOS for now. Windows support is planned.");
    std::process::ExitCode::from(2)
}

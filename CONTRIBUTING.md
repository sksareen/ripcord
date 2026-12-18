# Contributing to Ripcord

## Build and test

You need a stable Rust toolchain with `rustfmt` and `clippy`.

```sh
cargo test --workspace
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p ripcord-bench -- gate
```

## What CI runs

CI runs three checks on every push and pull request:

1. `cargo fmt --all --check` on Ubuntu and macOS.
2. `cargo clippy --workspace --all-targets -- -D warnings` on Ubuntu and macOS.
3. `cargo test --workspace` on Ubuntu and macOS.

A fourth job, the merge gate, runs the bench gate on Ubuntu after the checks pass, and uploads
`bench/results/latest.json` as an artifact.

## Ground rules

- Tests are the spec. Add a session test for any behaviour change in `crates/ripcord-core`.
- Safety-gate changes need a test that shows the stricter behaviour. A change that loosens a
  rule must say so in the pull request and needs a test for the new case.
- Keep the engine free of operating-system calls in `ripcord-core`. Platform code belongs
  behind the traits in `driver.rs`.

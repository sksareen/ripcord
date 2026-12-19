# Ripcord

Ripcord is a way to control your computer by voice or by text, using any model you choose,
including models that run entirely on your own machine. Every action passes through a safety
gate before it can run, and the planner's behaviour is measured by a reproducible benchmark.
It is inspired by OpenAI's Skydive. It is not affiliated with OpenAI.

Status: foundations. Nothing here controls a real computer yet.

## What exists today

- `ripcord-core`: the session state machine, the safety gate, a synchronous driver with
  replayable session logs, and the protocol types for talking to a client.
- `ripcord-fakes`: an in-memory desktop used by the tests, so the session logic can run
  without a screen.
- `ripcord-bench`: session replay and a CI gate that fails when the recorded behaviour
  changes.
- `ripcord-brain`: the planners. A plan language a model writes one command per line, a planner
  that acts on each line while the reply is still streaming, adapters for Ollama, LM Studio,
  OpenAI-compatible servers and Claude, and the ladder that tries the cheapest planner first.
  See `docs/brain.md`.
- `ripcord-engine`: the engine as a service. One session spoken to in the wire protocol, as JSON
  lines over standard input and output. This is what the menu bar app starts and talks to.
  `cargo run -p ripcord-engine --example demo` is the same engine on an in-memory mail app, for
  building a client without a Mac.
- `ripcord-ears`: the speech front end. Voice activity detection and on-device recognition
  (Parakeet v3) turn the microphone into drafts and final transcripts. The engine takes them
  through the same path as typed text.
- `shell/`: the Mac menu bar app, a Swift package. A command palette, a progress card, the
  question before a risky step, and marks on the screen where the engine is acting. See
  `shell/README.md`. It compiles in CI and has not yet been looked at on a Mac.

## Design principles

- Cheapest path first: instant commands, then the accessibility tree, then a local pointer
  model, then a vision planner.
- One action is in flight at a time, and it is checked against the live screen before release.
- Permission comes only from the user's own words, never from text on the screen.
- Project files can tighten safety settings. They can never loosen them.
- Any physical input freezes Ripcord until the user says to resume.

## Build and test

```sh
cargo test --workspace
cargo run -p ripcord-bench -- gate
```

CI runs the format check, clippy with warnings as errors, the tests, and the bench gate on
every push and pull request. See `CONTRIBUTING.md`.

The wire protocol is described in `docs/protocol.md`.

## Not built yet

- No screen capture, accessibility access, speech input, or input injection.
- Voice is wired through the engine and the app but has not been spoken to yet: the build
  with the microphone (`cargo build -p ripcord-cli --features voice`) has not run on a Mac.
- No vision planner or pointer model yet. The text planner reads the accessibility tree only.
- No installer or signed builds.

## Roadmap

| Phase | Name | Scope | Status |
| --- | --- | --- | --- |
| 0 | Foundations | Session machine, safety gate, fakes, replay, CI | In progress |
| 1 | Senses | Screen capture, accessibility, speech, input on macOS | Planned |
| 2 | Mind and face | Router, planner, model adapters, menu bar app | Planned |
| 3 | Trust | Gate hardening, signing, installer, injection test suite | Planned |
| 4 | Launch | Public benchmark on real Mac apps | Planned |

## License

MIT. See `LICENSE`.

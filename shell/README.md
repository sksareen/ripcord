# The Ripcord menu bar app

A thin Mac shell around the engine. The engine (`ripcord serve`) does the looking, planning,
checking and acting. This app starts it as a child process, sends it what you type, and draws
what it reports: a command palette, a progress card, the question before a risky step, and
marks on the screen where it is acting.

```
shell/
  Sources/RipcordKit/   protocol types, the engine process, app state. No screen needed.
  Sources/Ripcord/      the AppKit and SwiftUI shell. macOS 13 or later.
  Tests/RipcordKitTests/
```

## Run it

```
cargo install --path crates/ripcord-cli     # the engine, to ~/.cargo/bin/ripcord
cd shell && swift run Ripcord
```

Press Control-Option-Space anywhere, or use the menu bar item. A new install starts in guide
mode, which shows where to click and touches nothing. Switch modes from the menu.

The engine needs the Accessibility permission. If it is missing, the palette says so and
offers to try again.

To use a model for requests that are more than an instant command:

```
defaults write app.ripcord.Ripcord model claude   # or ollama:NAME, lmstudio:NAME, openai:NAME
```

or start the app with `RIPCORD_MODEL` set. `RIPCORD_ENGINE=/path/to/ripcord` points the app at
a particular engine binary.

## Talk to it

Build the engine with the microphone, and put the speech models where it looks for them:

```
cargo install --path crates/ripcord-cli --features voice
# models: silero_vad.onnx and sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/ in ~/.ripcord/models
# (if Subtext is installed, its models in ~/.subtext/models are used)
```

Press Control-Option-M, or the microphone in the palette, and speak. Your words appear as they
are heard. The microphone closes when the request ends, and "stop" stops at once. Speech is
recognized on your Mac and never leaves it.

## Work on it without a Mac

RipcordKit builds and is tested on Linux. The tests use two things from the Rust side:

- `Tests/RipcordKitTests/Fixtures/session.jsonl`, a conversation recorded from the real engine.
  When the wire format changes, regenerate it with
  `RIPCORD_UPDATE_GOLDEN=1 cargo test -p ripcord-engine --test golden`.
- The demo engine, the whole engine on an in-memory mail app with a scripted model:
  `cargo build -p ripcord-engine --example demo`. You can talk to it by hand too:
  `cargo run -p ripcord-engine --example demo`, then type JSON lines.

```
cd shell && swift test
```

## Not checked yet

The AppKit shell compiles in CI but has not been looked at on a Mac. To check there: the
palette takes typing without activating the app, the window you were in gets the keyboard back
before the engine types, Allow and Don't work on the first click, the overlay lines up with
controls on a second display, and the shortcut does not clash with another app. Voice has
not been spoken to at all: the engine has only heard scripted microphones.

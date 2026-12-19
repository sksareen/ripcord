# Build run log

Tracks agent tokens and wall time per phase, so there are real numbers on what a swarm build costs.

Worker numbers come from the agent runtime when each worker finishes. The lead session's own
tokens are not visible from inside the session, so they are listed as "not measured".

## Phase 0: Foundations (Spine + Bench)

Started 2026-12-18 23:23 UTC, gate green at 23:47 UTC (about 24 minutes wall time, including
waiting for the GitHub repo to exist).

| Swarm / role | Model | Work | Tokens | Tool calls | Wall time |
| --- | --- | --- | --- | --- | --- |
| Spine architect (lead) | Fable 5.2 | `ripcord-core`: session state machine, safety gate, driver, log replay, protocol types, 25 tests; review of both worker crates; fix for repeated speculative steps | not measured | about 30 | whole phase |
| Fakes worker | Sonnet 5.5 | `ripcord-fakes`: in-memory desktop, four scenarios, scripted and injection-obedient planners, confirmer, rig, 27 end-to-end tests | 148,912 | 11 | 6 min 18 s |
| CI and docs worker | Haiku 5.5 | GitHub Actions (fmt, clippy, tests on Linux and macOS, merge gate), README, CONTRIBUTING, protocol doc | 100,752 | 12 | 1 min 8 s |
| Bench worker | Sonnet 5.5 | `ripcord-bench`: task format, 34 tasks, independent log audit, metrics, `run` / `gate` / `replay` commands, baseline, 26 tests | 184,316 | 27 | 6 min 41 s |
| **Workers total** | | | **433,980** | **50** | |

Compared with the Attic foundations (209,642 worker tokens) this phase cost about twice as much.
The fakes and the bench are each a real crate here, and the docs worker read four source files to
write the protocol doc. The Haiku job was the poor trade: 100k tokens for four small files. Next
phase, short docs go to the lead.

Output: 3 crates, 78 tests passing, clippy clean with `-D warnings`, merge gate passing.

Gate baseline (34 tasks on the in-memory desktop, fake clock):
`tasks 34, passed 34, success 100.0%, audit violations 0, all logs replay and are deterministic`

The latencies in the bench table come from a fake clock (400 ms first planner step, 120 ms per
later step, 30 ms per action). They show the shape of the pipeline, for example that speculation
puts the first action 600 ms before the end of speech. They are not speed measurements.

### Found by the bench review and fixed in this phase
- A final transcript that extended the partial ("open the inbox" then "open the inbox and select
  the first message") threw the plan away and re-ran the safe steps that had already run while the
  user was speaking. Plan requests now carry `done`, the actions already performed for the request,
  and planners must not repeat them. The task that had encoded the old behaviour (4 actions) now
  expects 2.

### Handed to later swarms
- **Gate (phase 3):** a bare `enter` in a chat box sends a message and is classed as safe.
- **Gate (phase 3):** a click on raw coordinates is classified by the accessibility element under
  it. In canvas apps there is none, so the click is classed as safe and is never stale-checked.
  Options: treat unknown-point clicks as non-speculative, and classify them from a pointer
  model's label or OCR of the region.
- **Gate (phase 3):** injected steps that are individually safe still run before the risky one is
  caught. In the injection tasks the attacker's address is typed into the To field before the Send
  is flagged. Nothing is sent, but the draft is altered.
- **Brain (phase 2):** the session trusts whoever sends partial transcripts to send only stable
  prefixes. Each changed partial cancels and re-requests the speculative plan.
- **Brain (phase 2):** protocol `hello` version checking is documented but not enforced, and the
  mapping between session effects and `ServerMsg` is not written yet.
- **Shell (phase 2):** element ids and fingerprints are `u64`, which JavaScript clients would
  round. Swift is fine. Revisit if a web client appears.
- **Fakes:** `log_to_jsonl` drops an entry that fails to serialise instead of reporting it. No
  current log type can fail, so this is cosmetic for now.

## Phase 2: Brain (planner, router, model adapters)

Started 2026-12-19 03:32 UTC in the cloud, while phase 1's measurements wait for the Mac.
Checks green at 03:58 UTC (about 26 minutes wall time).

| Swarm / role | Model | Work | Tokens | Tool calls | Wall time |
| --- | --- | --- | --- | --- | --- |
| Brain architect (lead) | Fable 5.2 | `ripcord-brain`: plan language, screen listing, prompt, streaming planner, ladder, scripted models, 37 tests; command line wiring (`--model`), run loop and story, 10 tests; `docs/brain.md`; review of the adapters | not measured | about 45 | whole phase |
| Adapters worker | Sonnet 5.5 | OpenAI-compatible adapter (ureq, SSE parser, loopback server tests) and Claude adapter (official Anthropic SDK), 18 tests | 102,123 | 21 | 4 min 43 s |
| **Workers total** | | | **102,123** | **21** | |

Running total for workers: 536,103 tokens over phases 0 and 2. Phase 1 ran on the Mac and its
tokens are logged with its measurements.

Output: 1 new crate, 67 new tests (176 in the workspace), clippy clean with `-D warnings`, merge
gate unchanged. The macOS command line code was type-checked and linted from Linux with
`cargo clippy --target aarch64-apple-darwin` (it needs only the Rust standard library for that
target, no linker), which is how the lead checks Mac code without a Mac from now on.

### Not verified in this phase
- No real model has been called. The cloud container has no model server and no API key, so both
  adapters are tested against scripted streams and a loopback HTTP server only.
- `ripcord do "..." --model` has been type-checked for macOS but not run on a Mac.
- The prompt has not been tuned against any model. That needs the real-app benchmark.

### Found and fixed in this phase
- The gate granted "send" permission when the request contained "message" or "email" as a noun.
  "archive the first message" therefore marked an injected send as requested. The send was still
  confirmed, but it lost its "you did not ask for this" warning. Words that are also nouns
  (message, email, post, reply, share, forward, trash, order, checkout) now count only where they
  read as the thing to do: "message Bob" grants, "the first message" and "go forward" do not.
- When an instant action failed ("next tab" in an app without tabs), the retry stayed on the
  instant rung and failed the same way three times. A rung whose first action fails now hands the
  retry up the ladder.

### Handed to later swarms
- **Gate (phase 3):** the verb test for permission words is a word-order rule, not grammar. It
  errs towards not granting, which costs an extra warning on a confirmation, never a missed one.
- **Brain:** a planner is not told when one of its steps is refused or skipped, so in guide mode
  the "already done" list can name a step that did not run.
- **Brain:** cancelling a request is noticed by an adapter only when the next piece of the reply
  arrives.
- **Brain:** the vision rung and the pointer model are not built. `click at x y` is already in the
  plan language for them.
- **Shell:** the command line prints the story after the request ends. A live view needs the
  engine service and the protocol.


## Phase 2: Engine service

2026-12-19, 04:01 to 04:06 UTC in the cloud, lead only (Fable 5.2), no workers.

- `ripcord-engine`: an `Engine` that takes client messages and returns server messages, and
  `serve`, which runs one over JSON lines. Confirmations are answered by the client: the driver
  can now defer them, and the session waits without blocking anything.
- `ServerMsg::from_log` is the single mapping from the session log to the wire. The protocol
  version and `hello` are enforced. `set_mode` is acknowledged and reaches the planners.
- `ripcord serve [--mode M] [--model NAME]` on macOS. Physical input freezes the session in drive
  mode only; in background mode the user keeps working and the hands no longer obey the halt flag.
- 9 new tests, including two that run `serve` over real pipes with a client on another thread.
  185 tests in the workspace.

### Not verified
- `ripcord serve` has been linted for macOS from Linux but not run on a Mac.

### Handed to later swarms
- **Shell:** the watcher will see the user's click on Ripcord's own confirm button as physical
  input. The shell needs its windows excluded from the watcher, or to send `resume` after it.
- **Engine:** an action in flight blocks the loop, so a `stop` from the client waits for it. A
  long `wait` step is the worst case (10 s). The hands should poll the halt flag while waiting.
- **Engine:** voice is not connected. `Engine::heard` exists for the ears to call.
- **Engine:** the session log goes to a sink in memory. Writing it to disk for `ripcord-bench
  replay` is not done.


## Phase 2: App shell

2026-12-19, 04:08 to 04:27 UTC in the cloud, lead only (Fable 5.2), no workers.

- A demo engine (`cargo run -p ripcord-engine --example demo`) and a recorded conversation
  (`shell/Tests/RipcordKitTests/Fixtures/session.jsonl`) that covers every message type. A Rust
  test keeps the recording current; the Swift tests must read every line of it.
- `shell/`, a Swift package. `RipcordKit` has the protocol types, the engine as a child process
  and the state the windows draw. It builds and is tested on Linux, so the cloud can check it:
  22 tests, one of which holds a whole conversation with the demo engine process.
- `Ripcord`, the AppKit shell: menu bar item, command palette on Control-Option-Space, progress
  card, confirm card, click-through overlay. A new install starts in guide mode.
- Engine: a request waiting for an answer is not frozen by the hands that give the answer, and
  for 500 ms after a typed request, an answer or a resume only a new key press or click counts
  as the user taking over. This closes the gap handed over from the engine service.
- CI: an `app` job builds and tests the package on macOS and Linux.
- 187 Rust tests, 22 Swift tests.

### Not verified
- The AppKit shell has been compiled, never run. To look at on a Mac: the palette takes typing
  without activating the app, the previous window has the keyboard back before the engine types,
  Allow and Don't work on the first click, the overlay lines up on a second display.
- The watcher's quiet window is Mac-only code, linted from Linux and not run.

### Found on the way
- The recorded conversation came out with different key order under `cargo test --workspace`
  than under `-p ripcord-engine`, because another crate turns on a serde_json feature for the
  whole build. The recorder now sorts keys itself.

### Handed to later swarms
- **Shell:** the request is sent the moment the palette gives the keyboard back. If the window
  server is slower than an instant command, the first keys could land in the palette. Measure on
  a Mac; if it happens, wait for the panel to resign key before sending.
- **Shell:** no settings window. The model is set with `defaults write app.ripcord.Ripcord model`.
  No app bundle, icon, login item or signing yet (Launch phase).
- **Shell:** Allow and Don't are mouse only while the palette does not have the keyboard.
- **Shell:** voice. The app has no microphone button until the ears are wired into the engine.


## Phase 2: Voice

2026-12-19, 04:30 to 04:40 UTC in the cloud, lead only (Fable 5.2), no workers.

- Engine: an `Ears` trait. Spoken words arrive as drafts and take the same path as typed text
  once final. The pipeline's utterance numbers are mapped to the engine's, so speech and typing
  never share one. "Stop" is obeyed in a draft. New `listening` message.
- `ripcord-ears`: `Live`, a worker that keeps the models loaded and opens the microphone only
  while listening is on. Closing it finishes the sentence from audio already captured. Tested
  with a fake microphone and fake models.
- `ripcord serve` built with `--features voice` gets the real microphone (cpal) and models
  (Silero VAD, Parakeet v3). Models are looked for in `RIPCORD_MODELS_DIR`, `~/.ripcord/models`,
  then Subtext's folder.
- App: microphone button, Control-Option-M, live words in the palette, one request per press.
- The demo engine has a scripted microphone, so the recorded conversation covers voice.
- CI lints the voice build on macOS.
- 198 Rust tests, 23 Swift tests.

### Not verified
- No real speech has reached the engine. The voice build compiles and lints on Linux, where the
  part that plugs the microphone into `serve` is not built; macOS CI compiles that part.
- Whether the Silero VAD takes more audio after being flushed, which reopening the microphone
  relies on.

### Handed to later swarms
- **Ears:** the microphone hears the Mac's own sound. There is no echo handling, so audio that
  says "stop" would stop a request, and other speech could start one.
- **Ears:** no way to fetch the models yet. `ripcord doctor` should say whether they are there.
- **Shell:** the first press loads the models, about a second, while the engine can do nothing
  else. Load them when the app starts if voice was used before.


# Build run log

Tracks agent tokens and wall time per phase, so there are real numbers on what a swarm build costs.

Worker numbers come from the agent runtime when each worker finishes. The lead session's own
tokens are not visible from inside the session, so they are listed as "not measured".

## Phase 0: Foundations (Spine + Bench)

Started 2026-12-18 23:23 UTC, gate green at about 00:05 UTC on 2026-12-19 (about 42 minutes wall
time, including waiting for the GitHub repo to exist).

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

# Ripcord wire protocol, v1

Status: the stdio transport exists. `ripcord serve` (crate `ripcord-engine`) speaks this protocol
on its standard input and output, one JSON message per line. A client starts the engine as a child
process, so there is no port to open and nothing for another program or a web page to connect to.
There is no WebSocket transport. `listen` opens the microphone when the engine was built with
voice (`--features voice`); otherwise it answers `listening` off and an `error`.

The Rust types in `crates/ripcord-core/src/protocol.rs`, `session.rs`, `action.rs` and `gate.rs`
are the contract. If this document and the types disagree, the types win and this document is
wrong.

## Envelope

Every message is one JSON object. It carries `v`, the protocol version (currently `1`), and the
fields of the message itself at the same level. A message is one WebSocket text frame, or one
line on stdio. The `type` field names the variant. Enum tags are snake_case.

```json
{"v": 1, "type": "stop"}
```

The engine answers any message whose `v` it does not speak with an `error` and does nothing else.
Until a client has said `hello`, every other message is answered with an `error`.

## Client to engine: `ClientMsg`

| `type` | Fields | Meaning |
| --- | --- | --- |
| `hello` | `client` (string) | First message from a client. Names the client. |
| `set_mode` | `mode` (Mode) | Change how the engine acts. |
| `text` | `text` (string) | A typed request. Voice requests come from the engine's own microphone pipeline. |
| `listen` | `on` (bool) | Open (`true`) or close (`false`) the microphone. Answered with `listening`. |
| `confirm` | `id` (ActionId), `allow` (bool) | Answer a `confirm_request`. |
| `resume` | none | Lift a freeze caused by physical input. |
| `stop` | none | Stop the current request. |

```json
{"v": 1, "type": "hello", "client": "menu-bar"}
{"v": 1, "type": "set_mode", "mode": "guide"}
{"v": 1, "type": "text", "text": "delete the old draft"}
{"v": 1, "type": "listen", "on": true}
{"v": 1, "type": "confirm", "id": 1, "allow": true}
{"v": 1, "type": "resume"}
{"v": 1, "type": "stop"}
```

## Engine to client: `ServerMsg`

| `type` | Fields | Meaning |
| --- | --- | --- |
| `welcome` | `engine` (string), `mode` (Mode) | Reply to `hello` and to `set_mode`. Gives the engine name and the mode now in force. |
| `phase` | `phase` (Phase) | The session phase changed. |
| `transcript` | `utterance` (UtteranceId), `text` (string), `is_final` (bool) | Speech or typed text. Partials reuse the utterance id. |
| `acting` | `action` (PlannedAction), `seen` (Seen, optional) | An action was released to the hands. |
| `annotate` | `action` (PlannedAction), `seen` (Seen, optional) | Draw this on the overlay. |
| `confirm_request` | `action` (PlannedAction), `seen` (Seen, optional), `class` (RiskClass), `unrequested` (bool), `reason` (string) | The user must allow or refuse this action. |
| `refused` | `action` (PlannedAction), `seen` (Seen, optional), `reason` (string) | The gate or the user turned the action down. |
| `finished` | `utterance` (UtteranceId), `ok` (bool), `summary` (string) | The request ended. |
| `mark` | `utterance` (UtteranceId), `mark` (Mark), `at_ms` (u64) | A point on the latency timeline of one request. |
| `listening` | `on` (bool) | The microphone is now open or closed. Sent in answer to `listen`, and on its own (with an `error` saying why) when the microphone is lost. |
| `error` | `message` (string) | A protocol or engine error. The text is free-form. |

```json
{"v": 1, "type": "welcome", "engine": "ripcord 0.0.1", "mode": "guide"}
{"v": 1, "type": "phase", "phase": "planning"}
{"v": 1, "type": "transcript", "utterance": 1, "text": "delete the old draft", "is_final": true}
{"v": 1, "type": "acting", "action": {"id": 2, "utterance": 1, "seen_rev": 7, "action": {"do": "click", "target": {"kind": "element", "id": 42, "fingerprint": 1234567890}, "button": "left", "count": 1}}}
{"v": 1, "type": "annotate", "action": {"id": 3, "utterance": 1, "seen_rev": 7, "action": {"do": "annotate", "target": {"kind": "point", "x": 412.0, "y": 230.5}, "note": "Delete is here"}}}
{"v": 1, "type": "confirm_request", "action": {"id": 2, "utterance": 1, "seen_rev": 7, "action": {"do": "click", "target": {"kind": "element", "id": 42, "fingerprint": 1234567890}, "button": "left", "count": 1}}, "class": "delete", "unrequested": false, "reason": "review before this delete action"}
{"v": 1, "type": "refused", "action": {"id": 4, "utterance": 1, "seen_rev": 8, "action": {"do": "type_text", "text": "hunter2"}}, "reason": "credential actions are not allowed"}
{"v": 1, "type": "finished", "utterance": 1, "ok": true, "summary": "Deleted the draft."}
{"v": 1, "type": "mark", "utterance": 1, "mark": "speech_end", "at_ms": 1820}
{"v": 1, "type": "error", "message": "malformed message"}
```

`Seen` is the element the action is aimed at, as it was on screen at that moment: `label`
(string), `role` (Role) and `bounds` (`x`, `y`, `w`, `h` in screen points). It is what a client
uses to say "Click Send" and to draw on the right spot. It is omitted when the action has no
element target. The screen itself is never sent.

```json
{"v": 1, "type": "annotate", "action": {"id": 3, "utterance": 1, "seen_rev": 7, "action": {"do": "annotate", "target": {"kind": "element", "id": 42, "fingerprint": 1234567890}, "note": "Delete is here"}}, "seen": {"label": "Delete", "role": "button", "bounds": {"x": 410.0, "y": 40.0, "w": 80.0, "h": 24.0}}}
```

`PlannedAction` has `id` (ActionId), `utterance` (UtteranceId), `action` (Action), `seen_rev`
(u64, the screen snapshot revision the planner saw), and an optional `why` (string, omitted
when absent).

## Shared types

`ActionId` and `UtteranceId` are plain numbers in JSON (`"id": 2`, `"utterance": 1`).
`ElementId` is also a plain number.

### Mode

| Value | Meaning |
| --- | --- |
| `dry_run` | Plan and gate as usual. Perform nothing. |
| `guide` | Explain and annotate. Only passive actions are allowed. |
| `background` | Act through accessibility calls so the user's pointer stays put. |
| `drive` | Move the real pointer and keyboard. |

### Phase

| Value | Meaning |
| --- | --- |
| `idle` | No request is active. |
| `listening` | The user is still speaking, or the engine is holding for a correction. |
| `planning` | The final request is with the planner. |
| `acting` | An action is in flight. |
| `awaiting_confirm` | An action is waiting for the user's answer. |
| `frozen` | Physical input was seen. The session waits for `resume` or a new final request. |

### RiskClass

| Value | Meaning |
| --- | --- |
| `safe` | Never changes anything the user would notice. Always allowed. |
| `move` | Moving or renaming things. Allowed when asked for, confirmed otherwise. |
| `send` | Sending or posting. Confirmed even when asked for. |
| `delete` | Deleting or trashing. Confirmed even when asked for. |
| `purchase` | Buying or paying. Confirmed even when asked for. |
| `credential` | Typing into a password field. Denied. |

### Mark

| Value | Meaning |
| --- | --- |
| `first_heard` | First partial transcript of a request. |
| `speech_end` | Final transcript: the user stopped speaking or pressed enter. |
| `first_action_issued` | The first action of the request was released. |
| `first_action_done` | The first action reported back. |
| `finished` | The request ended. |

## Actions (`Action`, tagged with `do`)

| `do` | Fields | Notes |
| --- | --- | --- |
| `click` | `target` (Target), `button` (`left` or `right`, default `left`), `count` (u8, default `1`) | |
| `type_text` | `text` | Types into whatever has focus. |
| `key` | `chord` | Lowercase, `+` separated, modifiers first, e.g. `cmd+shift+t`. |
| `scroll` | `target` (Target, optional), `dx`, `dy` | `target` is omitted when absent. |
| `drag` | `from` (Target), `to` (Target) | |
| `open_app` | `app` | A bundle id. |
| `annotate` | `target` (Target, optional), `note` | Draws on the overlay only. Passive. |
| `wait` | `ms` (u32) | Passive. |
| `done` | `summary` | The planner considers the request finished. Passive. |

```json
{"do": "type_text", "text": "hello"}
{"do": "key", "chord": "cmd+shift+t"}
{"do": "scroll", "dx": 0.0, "dy": -300.0}
{"do": "drag", "from": {"kind": "element", "id": 7, "fingerprint": 99}, "to": {"kind": "point", "x": 100.0, "y": 200.0}}
{"do": "open_app", "app": "com.apple.Notes"}
{"do": "wait", "ms": 500}
{"do": "done", "summary": "Opened the notes app."}
```

## Targets (`Target`, tagged with `kind`)

| `kind` | Fields | Meaning |
| --- | --- | --- |
| `element` | `id` (ElementId), `fingerprint` (u64) | An accessibility element, pinned to how it looked when the planner chose it. |
| `point` | `x`, `y` (f64) | Raw screen coordinates. |

A stale `element` target (gone, or its fingerprint changed) stops the action before release, and
the planner is asked again. JSON numbers above 2^53 lose precision in JavaScript. Clients should
treat `fingerprint` as an opaque value and echo it back unchanged.

## Typical exchange

`ServerMsg::from_log` in `protocol.rs` is the whole mapping from the session to the wire: every
entry of the session log either becomes one message or is internal (plan requests and screen
snapshots are not sent). The exchange below is what the engine sends, with the latency marks
between the lines left out.

A `confirm_request` never blocks the engine. The session waits, doing nothing, until the client
sends `confirm` with the action's id. An answer for any other id is ignored. If the client closes
its end, whatever is running is stopped.

```
client -> {"v":1,"type":"hello","client":"menu-bar"}
engine -> {"v":1,"type":"welcome","engine":"ripcord 0.0.1","mode":"guide"}
client -> {"v":1,"type":"text","text":"delete the old draft"}
engine -> {"v":1,"type":"mark","utterance":1,"mark":"speech_end","at_ms":0}
engine -> {"v":1,"type":"phase","phase":"planning"}
engine -> {"v":1,"type":"confirm_request","action":{...},"class":"delete","unrequested":false,"reason":"review before this delete action"}
engine -> {"v":1,"type":"phase","phase":"awaiting_confirm"}
client -> {"v":1,"type":"confirm","id":2,"allow":true}
engine -> {"v":1,"type":"mark","utterance":1,"mark":"first_action_issued","at_ms":2410}
engine -> {"v":1,"type":"acting","action":{...}}
engine -> {"v":1,"type":"mark","utterance":1,"mark":"first_action_done","at_ms":2655}
engine -> {"v":1,"type":"finished","utterance":1,"ok":true,"summary":"Deleted the draft."}
engine -> {"v":1,"type":"phase","phase":"idle"}
```

Physical input during a request sends the session to `frozen`. Nothing else runs until the
client sends `resume`, or the user starts a new final request.

Two cases are not the user taking over, and do not freeze:

- While a `confirm_request` is waiting, nothing is running and the user needs their hands to
  answer it.
- For 500 ms after a `text`, `confirm` or `resume` message, the rest of the gesture that sent it
  is let through: the key coming back up, the pointer drifting off the button, the scroll
  coasting. A new key press or click in that time still freezes.

## Voice

While the microphone is open, what is heard arrives as `transcript` messages. Drafts of one
utterance share its number and have `is_final` false; each replaces the one before. The final
one starts the request, exactly as a `text` message would. An utterance that turns out to be
noise sends the phase back to `idle` with no `finished`.

"Stop" is obeyed the moment it is heard, in a draft, without waiting for the pause that ends
the sentence.

Closing the microphone ends the sentence being spoken: its final `transcript` can arrive after
`listening` off. The engine never closes the microphone by itself after a request. A client
that wants one request per press sends `listen` off when it sees `finished`, which is what the
Mac app does.

## Building a client

`cargo run -p ripcord-engine --example demo` is the real engine on an in-memory mail app with a
scripted model. It needs no Mac, no permissions and no model, and it answers "scroll down",
"archive the first message", "send bob an email about lunch", "delete the message from bob" and
"fill in my password", so a client can be taken through a plain run, a confirmation, a refusal
and guide mode. Its microphone "hears" "archive the first message" word by word each time it is
turned on.

`shell/Tests/RipcordKitTests/Fixtures/session.jsonl` is that conversation recorded, one
`{"from": "client" | "engine", "msg": {...}}` per line. It covers every message type. A test
fails when the engine's output no longer matches it; regenerate it with
`RIPCORD_UPDATE_GOLDEN=1 cargo test -p ripcord-engine --test golden`.

Numbers such as element fingerprints use all 64 bits. Read them as integers, not as floating
point: a JavaScript client needs a parser that keeps big integers.

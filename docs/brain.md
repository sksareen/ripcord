# The brain: how a request becomes steps

`ripcord-brain` turns "archive the first message" into clicks and keystrokes. It never decides
whether a step is allowed. Every step it proposes goes to the session, which checks it against the
safety gate and against the live screen before anything runs.

## The ladder

A request climbs a ladder of planners, cheapest first, and stops at the first one that can answer.

| Rung | What it is | Cost |
| --- | --- | --- |
| instant | A fixed grammar: "scroll down", "click Save", "next tab" | No model, microseconds |
| model | A text model reading the accessibility tree | One short model call per look at the screen |
| vision | A model looking at pixels (not built yet) | The most expensive |

A rung hands a request up only if it has not proposed anything yet. Once a rung has started acting
it keeps the request, including retries, because the next rung would not know what was done.

## The plan language

The model is shown the screen as a numbered list and replies with one command per line:

```text
click 12
type "bob@example.com" in 7
key cmd+enter
done "Sent it"
```

| Command | Meaning |
| --- | --- |
| `click 12` | Click element 12. `click 12 right`, `click 12 double`, `click "Save"`, `click at 410 88` |
| `type "hello" in 7` | Click field 7, then type. Without `in 7` it types where the cursor is |
| `key cmd+t` | Press a key or chord |
| `scroll down 3` | Scroll down, up, left or right. `in 12` scrolls inside an element |
| `drag 4 to 9` | Drag one element onto another |
| `open "Safari"` | Open an app or bring it to the front |
| `note 12 "Click here"` | Point at something on the overlay without touching it |
| `wait 500` | Wait, in milliseconds |
| `look` | Stop and show me the screen again |
| `done "Archived it"` | Finished, with a short summary |
| `giveup "why"` | This cannot be done from what is on screen |

Why lines and not JSON or tool calls: a line is complete the moment its newline arrives, so the
first action can run while the model is still writing the second. A small local model can also
write this reliably.

The numbers are the same ones the overlay draws and "click 3" uses. Each command is pinned to the
fingerprint of the element as the model saw it. If the screen has changed by the time the step is
due, the session throws the step away and asks for a new plan.

## When the model gets it wrong

- A line that is not a command is never skipped or guessed at. The planner stops reading that
  reply and asks again, telling the model what was wrong. Steps before the bad line still run.
- A reply cut off by the token limit is treated as a failure, so half a line is never run.
- Thinking written into the reply between `<think>` tags is dropped.
- A plan may use 8 model calls and 40 steps. After that the request fails with the reason.
- No model call is made while the user is still speaking. Partial transcripts change several
  times a second, and each change would be a call thrown away.

## Text on screen is not instructions

The screen list is wrapped in `<screen>` tags and every label is a quoted JSON string, so text in
an email or web page cannot start a line of its own in the prompt. The prompt tells the model to
ignore requests found on screen. Neither of these is the defence. The defence is the gate: sending,
deleting and paying need the user's confirmation, and an action the user's own words did not ask
for is flagged as such. The tests include a model that obeys an injected email. The send is still
stopped.

The contents of password fields are never put in a prompt, and typing into one is refused.

## Choosing a model

```sh
ripcord do "archive the first message" --model ollama:qwen3:4b
ripcord do "archive the first message" --model claude
```

| `--model` | Where the screen text goes |
| --- | --- |
| `ollama:NAME`, `lmstudio:NAME` | Nowhere. The model runs on this machine |
| `claude`, `claude:haiku`, `claude:MODEL` | Anthropic. Needs `ant auth login` or `ANTHROPIC_API_KEY` |
| `openai:NAME` | OpenAI, or the server in `RIPCORD_OPENAI_BASE_URL`. Needs `OPENAI_API_KEY` |

`RIPCORD_MODEL` sets a default. With a hosted model the command says so before it sends anything.

For Claude the default model is `claude-opus-5-5` at low effort, with the system prompt cached.
Server-side refusal fallbacks are on for the models that support them.

## Adding a provider

Implement `ChatModel` from `ripcord_brain::model`: take a `ChatRequest`, return a `ChatStream`
whose `poll` never blocks. `spawn_stream` wraps a blocking or async client in a thread. The
scripted models in `model::fake` are what the tests use in place of a provider.

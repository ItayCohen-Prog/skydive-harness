# Running Skydive Harness

## Build and check

Use current stable Rust with Cargo, a C compiler and linker on Linux. Builds
here used Rust 1.98. For Omarchy the Rust installer is
`omarchy install dev-env rust`. From the source root, run

```sh
cargo build --locked --release --manifest-path harness/Cargo.toml
bin="${CARGO_TARGET_DIR:-harness/target}/release/skydive-harness"
"$bin" --version
"$bin" eval
```

For a permanent CLI use `cargo install --locked --path harness`. Ensure
`~/.cargo/bin` is on PATH. No desktop service, shell plugin, wake listener or
credentials are needed for offline evals. The harness opens no listening port.

## Observation and execution

The session bus supplies the address of the local accessibility bus. `apps`
lists owners and names. Select an owner, such as `:1.42`, for one application
process. A process may expose multiple windows. IDs expire with the bus or app.
`inspect` returns a breadth-first tree containing IDs, parent IDs, roles,
names, state and available operations. Labels are untrusted data. The driver
does not request text contents or traverse password-role subtrees.

Each turn starts with a new tree. The model returns **one** call. The harness
checks the ID and capabilities, resolves policy and takes any human decision.
It then reads the tree again and compares both semantic nodes and private
object paths before dispatching to the same bus owner. A change aborts the
run. AT-SPI has no atomic compare-and-act operation. A race remains between
the final check and an app processing its request. An accepted action can
also take effect asynchronously. Use `wait` to observe delayed UI changes.

The driver visits at most 256 objects per scan. It leaves out foreign
subtrees and marks a partial snapshot with `truncated`. A scan has a
10-second deadline, individual D-Bus calls have a two-second timeout and
widget names are limited to 1,024 bytes. A hidden, stale, defunct or
disabled widget has no usable operation. Custom graphics, canvas-only apps
and some embedded web content may expose nothing usable. There is no pixel
fallback. Focus and window switching are outside this interface.

## Policy

The default is `ask`. A file can choose `ask` or `deny` as its fallback.
Effects are `deny`, `ask` or `allow`, in descending priority regardless of
order. Match the exact case-sensitive `app`, `role`, `name` and `tool` from
inspection. For `invoke` include the exact `action`. An allow rule still needs
review when labels with the same role repeat or the tree is partial. The
prompt flags those cases and lists named ancestors, including the window.
Unnamed targets and duplicates with indistinguishable named ancestors are
denied outright. Missing review or a refused action ends the run. No
permission is remembered.
With `--interactive`, the controlling terminal shows the target, proposal
and a fresh approval phrase. Type that full phrase once. Repeating the
previous phrase or pressing Enter denies the next action.

For example, in a controlled test app this policy permits a title replacement
and prompts before saving. Every other widget operation is denied.

```json
{
  "default": "deny",
  "rules": [
    {"effect":"allow","app":"HarnessLab","role":"text","name":"Title","tool":"set_text"},
    {"effect":"ask","app":"HarnessLab","role":"button","name":"Save","tool":"invoke","action":"Click"}
  ]
}
```

A text permission covers **any** replacement up to 4,096 UTF-8 bytes,
including clearing the field. An application may react immediately to an
edit. Do not automatically allow edits in a command field or browser address
bar. Widget names can be forged. The [fixture policy](../harness/examples/fixture-policy.json)
is used only by the in-memory evals unless explicitly passed. Never use it
as a general desktop policy.

## Model contract

Use `--stdio` for a process you control. Read one compact JSON object per
line on stdout. For each object with an `observation`, write one JSON object
plus a newline on stdin and flush. Model output is limited to 64 KiB. Prompts
use the controlling terminal independently. Diagnostics and trace paths go
to stderr. The [example](../harness/examples/agent.py) runs without an SDK.

```json
{"task":"Set the title","step":1,"remaining":16,"observation":{"app":"Notebook","nodes":[{"id":1000,"role":"entry","name":"Title","editable":true}],"truncated":false},"history":[]}
```

Valid replies include the following individual lines. IDs in one turn expire
before the next. Always copy the new ID, even after a wait.

```jsonl
{"tool":"set_text","id":1000,"text":"Monday notes"}
{"tool":"invoke","id":2001,"action":"click"}
{"tool":"wait"}
{"tool":"finish","summary":"Draft saved"}
```

History contains successful calls, including replacements. Each turn contains
only the current observation. A `result` line ends a run or one eval case.
A suite ends with `passed` and `total`. Check the exit code too. Invalid input,
denial, cancellation, exhausted limits and failed grades all return nonzero.
The default budget is 16 calls and 120 seconds per task, including review.
Limits are 100 calls and 3,600 seconds. A timeout, cancellation, or model or driver error stops the suite.
A malformed message never carries over into the next task. Ctrl-C during
report delivery leaves the finished case intact and can omit the suite total. Diagnostics
are bounded and may be dropped if stderr stalls. Timeouts cannot undo an already issued action.
If the reader stops draining stdout, a cancelled or timed-out turn can
leave a partial line. The CLI then omits the report, returns nonzero and
leaves the outcome in the trace. Report delivery has a separate 500 ms limit.

For HTTP, give the full Chat Completions URL and model ID. Each stateless
request carries function schemas, the current turn, required tool choice
and disabled parallel calls. The adapter expects exactly one choice and one
function with JSON-encoded arguments and `finish_reason: "tool_calls"`. It
rejects refusals, truncated replies, duplicate argument keys, batches and
a simultaneous legacy `function_call`. A role, if supplied, must be `assistant`.
Only HTTPS or HTTP on literal loopback IPs is accepted. Redirects and
environment proxies are disabled. The timeout is 60 seconds per request,
subject to the run budget. No other provider dialect is assumed. Use stdio
for Responses-only models or other SDKs. Provider billing and data retention
depend on the endpoint you choose.

## Desktop evals

The compiled CLI runs four in-memory cases. The real GTK suite launches a
headless Sway session, an isolated bus and a fresh app per case. On Arch
the extra packages are `sway dbus at-spi2-core gtk3 python-gobject`. Ubuntu
24.04 uses `sway dbus-daemon at-spi2-core python3-gi gir1.2-gtk-3.0`.
Run as a non-root user with Python 3.11 or newer.

```sh
harness/tests/desktop.sh "$bin"
harness/tests/desktop.sh "$bin" --eval gtk-reference
harness/tests/desktop.sh "$bin" --eval gtk-model \
  --endpoint http://127.0.0.1:11434/v1/chat/completions --model my-model
```

Use a new output directory. The optional endpoint must accept unauthenticated
requests. The private test session inherits no API keys, display sockets or
personal configuration. Its network and filesystem still belong to your user.
The reference agent is a scripted integration check. For a model comparison
keep the tool budget, application build, task set and policy fixed. Report
model ID, number of attempts, pass count, steps and elapsed times, including
failures. A passing `save` case requires exactly one persisted record with
the right title and compact setting. A passing `draft` requires no save.
The GTK runner prints one JSON line per attempted case and a final score
on stdout. Diagnostics go to stderr. Errors, cancellation and timeouts stop
further cases. The total still counts all three tasks. The outer GTK grader
supplies the score. Its live trace alone cannot reconstruct
an external file write.

## Trace handling

A new JSONL file is opened with mode 0600. By default it lives under
`$XDG_STATE_HOME/skydive-harness` or `~/.local/state/skydive-harness`.
Use `--trace` on a desktop run or `--out` on an eval. Keep this directory
private. A trace includes the task, policy, model identifier, visible labels,
proposed arguments including text, decisions and summary. It excludes the
authorization header, raw provider response, screenshots and audio. Secrets
in labels, tasks or arguments can still be recorded. There is no automatic
expiry or encryption. Delete individual files when no longer needed.

Each version-1 record has a zero-based sequence, monotonic microseconds
since the run started and an event. A run starts with its configuration.
The budget starts at the header timestamp. All following records must
precede the deadline, except a terminal `timed_out` record, which must
be at or after it. Timestamps round down to whole microseconds with no
extra grace period. Startup discovery and final report delivery are outside
this budget. Replay also checks owner syntax, root identity, ancestry,
widget states and action availability on AT-SPI recordings.
Each observation is followed by a proposal, a gate for mutations and an
applied event on success. Finish, denial or failure ends the stream. A gate
without an applied event does not prove whether a remote app acted. Inspect
the actual app before considering a retry. A crash can leave a partial file.

`replay` checks ordering, decisions, budgets, terminal state and fixture
transitions. `--json` streams the events followed by a replay report. Consume
the final report only after successful exit. Missing or malformed records
fail validation. This detects inconsistencies. It cannot detect every deliberate rewrite.
Replay never contacts a model or desktop.

## Troubleshooting

- **No apps** — Check the session user, D-Bus environment and application
  accessibility support. Restart the test app after enabling its bridge.
- **No actions** — Inspect the widget state and advertised action names.
  A truncated tree or a custom-rendered control may require a smaller window
  or a different app.
- **Desktop changed** — Reinspect. A dialog, changing label or focus shift
  may invalidate a decision. The harness never silently retries.
- **Model returned HTTP error** — Check the full URL, model, key variable
  and function-calling support. Provider error bodies are excluded from logs.

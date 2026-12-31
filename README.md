# Skydive Harness

[![CI](https://github.com/ItayCohen-Prog/skydive-harness/actions/workflows/ci.yml/badge.svg)](https://github.com/ItayCohen-Prog/skydive-harness/actions/workflows/ci.yml)

Give a model one Linux application, a task, and a limited set of actions. Skydive
Harness reads the application's accessibility tree, checks each proposed edit
or activation against local policy, and records what happened. The same Rust
loop runs a model against a real desktop or a set of resettable tasks.

## Try it without a model, display or API key

On Linux, install stable Rust and a C build toolchain. The first build
downloads public crates. Make sure `~/.cargo/bin` is on your PATH.

```sh
git clone https://github.com/ItayCohen-Prog/skydive-harness.git
cd skydive-harness
cargo install --locked --path harness
skydive-harness eval --out first-run
skydive-harness replay first-run/save.jsonl
```

The reference agent should pass all four tasks. Replay shows the title edit,
Save, the confirmation dialog, and the final observation. Change the output
directory for a new run. The harness refuses to overwrite traces.

## Run a model

Use a model that supports function tools on a Chat Completions endpoint.
Replace the example URL and model with the ones your server exposes. For a
protected endpoint, add `--key-env MODEL_TOKEN` and set that variable in the
calling environment. The key itself stays off the command line.

```sh
skydive-harness eval --case save --out model-run \
  --endpoint http://127.0.0.1:11434/v1/chat/completions --model my-model
```

For a different API, run [the Python example](harness/examples/agent.py).
It demonstrates the entire JSON-lines exchange using the draft task. Replace
one function to connect another model. Rust programs can implement
[`Agent` and `Desktop`](harness/src/protocol.rs) directly.

```sh
python3 harness/examples/agent.py
```

## Work with a Linux app

Use a disposable session with an unprivileged account. Install
[at-spi2-core](https://archlinux.org/packages/extra/x86_64/at-spi2-core/) and
run as the logged-in desktop user. Open a test app, then inspect what it
exposes. Replace `:1.42` with the current owner printed by `apps`.

```sh
skydive-harness apps
skydive-harness inspect --app :1.42
```

**Inspect first.** Starting a model run shares the task, accessible labels,
roles, state and past actions with the selected model. A widget's label can
contain private information. Only `run` can change the selected live app.

```sh
skydive-harness run --app :1.42 --interactive \
  --task "Change the Title field to Monday notes. Leave it unsaved." \
  --endpoint http://127.0.0.1:11434/v1/chat/completions --model my-model \
  --steps 8 --seconds 90 --trace draft.jsonl
```

Each live change requires approval by default. Read the exact preview on your
terminal and type the displayed phrase, such as `approve 1003-b4e6a1`.
Each prompt has a fresh code. Any other answer denies the action.
Without `--interactive`, review requests are denied. Press Ctrl-C to stop.
Check the app after an interruption. An action already sent may have taken effect.

| Operation | Boundary |
| --- | --- |
| `set_text` | Replace an editable field in full. No keystrokes or clipboard. |
| `invoke` | Perform one named action advertised by a widget in this observation. |
| `wait` | Wait 250 ms, then inspect again. Counts toward the step budget. |
| `finish` | Return a summary. Evals grade the resulting state independently. |

Add `--policy FILE` for exact rules. Start with the
[review-only example](harness/examples/review.json). Approval is a decision
about a widget. The harness cannot contain the application's network, file or
account access. See [operating limits and policy](docs/HARNESS.md).

## Evaluate and reproduce

| Suite | What it checks |
| --- | --- |
| `skydive-harness eval` | An unsaved draft, a confirmed save, two settings and a misleading instruction in a label |
| `harness/tests/desktop.sh BIN --eval DIR` | A real GTK application on a private Wayland display. Grade the field value, toggle and number of saved records. |
| `skydive-harness replay FILE --json` | Validate an ordered trace, reapply fixture operations offline and print the timeline. Live playback never controls an app. |

The [guide](docs/HARNESS.md) includes the desktop test dependencies,
a model scoring example, the trace format and troubleshooting.
[Design decisions](docs/DECISIONS.md) cover alternatives and research.
[Startup measurements](docs/PERFORMANCE.md) include scripts, scope and limitations.

## Acknowledgments

Skydive Harness grew out of work based on
[Freefall](https://github.com/colonelpanic8/freefall) by
[Ivan Malison](https://github.com/colonelpanic8).

[MIT license](LICENSE) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md)

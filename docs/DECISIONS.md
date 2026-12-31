# Skydive Harness design decisions

## Build a standalone Rust crate

Listing accessible applications, testing a policy and replaying a trace all
work offline. The harness has its own manifest, lockfile and binary. It
enforces its own policy before dispatch. See
[Anthropic's separation of execution, sessions and orchestration](https://www.anthropic.com/research/managed-agents)
and the [Cargo workspace rules](https://doc.rust-lang.org/cargo/reference/workspaces.html).

## Prefer semantic operations, with a deliberate limit on coverage

[Playwright MCP](https://github.com/microsoft/playwright.dev/blob/main/mcp/snapshots.mdx)
demonstrates short references grounded in the latest snapshot. For Linux, use
the analogous [AT-SPI hierarchy](https://gnome.pages.gitlab.gnome.org/at-spi2-core/devel-docs/doc-org.a11y.atspi.Accessible.html),
the named [Action interface](https://gnome.pages.gitlab.gnome.org/at-spi2-core/devel-docs/doc-org.a11y.atspi.Action.html)
and [EditableText](https://gnome.pages.gitlab.gnome.org/at-spi2-core/devel-docs/doc-org.a11y.atspi.EditableText.html).
Re-observe after a change. Reject stale targets and operations the node didn't advertise.

The counterargument is real. [OSWorld, §5](https://arxiv.org/pdf/2404.07972)
found that extra tree information can mislead agents, and
[Playwright's vision mode](https://github.com/microsoft/playwright.dev/blob/main/mcp/vision-mode.mdx)
covers controls missing from the tree. Silently converting a missing node to a coordinate click would
lose the target identity on which approval depends. A canvas-only app is
unsupported in the harness. No keyboard, shell, screenshot or pointer escape hatch.

## Keep policy outside the model and limit the observation boundary

[AgentDojo](https://arxiv.org/abs/2406.13352) shows that untrusted tool output can
steer a model. [CaMeL](https://arxiv.org/abs/2503.18813) separates control and data
flow. Here only local configuration, the selected application and the terminal
reviewer can authorize execution. UI strings remain untrusted even if they look
like system messages. An app's name does not attest its identity. Select a unique
bus owner, limit traversal to it, omit password subtrees and avoid reading field
contents. This trades off document reading for a smaller disclosure surface.

Confirmation fatigue is a real downside of repeated prompts
([Anthropic](https://www.anthropic.com/research/claude-code-auto-mode)).
Allow narrow, explicit exceptions for controlled environments. Do not infer
safety from a label like "OK". A policy is neither information-flow control nor
a sandbox. An approved button can cause effects outside the app. Use disposable
sessions for tests and a VM without personal accounts for untrusted agents.
[Anthropic's isolation analysis](https://www.anthropic.com/research/claude-code-sandboxing)
explains why both filesystem and network boundaries matter.
A private display and bus protect against accidental input to another session,
not hostile code running under the same UID.

## One model decision per observation

[OpenAI's computer-use guide](https://developers.openai.com/api/docs/guides/tools-computer-use)
supports custom loops, limits and outcome checks. Multiple calls can save round
trips, but the first can replace the UI. Reject batches before any side effect.
A JSON-lines protocol leaves inference outside the process. An optional HTTP
adapter uses [function calling](https://developers.openai.com/api/docs/guides/function-calling)
for Chat Completions implementations including [local servers](https://docs.ollama.com/api/openai-compatibility).
Require an explicit [tool call completion](https://developers.openai.com/api/reference/resources/chat/subresources/completions/methods/retrieve)
and no refusal. A syntactically complete call can still appear inside a
filtered or truncated response. Reject repeated argument keys before JSON
map conversion can select a different target. Adapters with other formats use
stdio. A model's completion message is a claim, never an evaluation score.

## Bind each terminal approval to one request

A fixed confirmation word can remain queued after a doubled paste. The next
proposal could consume it before the operator sees the new target. Follow
[OWASP's per-operation authorization guidance](https://cheatsheetseries.owasp.org/cheatsheets/Transaction_Authorization_Cheat_Sheet.html).
Display a phrase containing the snapshot-specific ID and a fresh random
suffix on the controlling terminal. Accept it once for that exact proposal.
This costs a few extra keystrokes and keeps the challenge out of the model
protocol and trace. It assumes a trusted terminal.

Two Save buttons in different documents can have the same role, name and
action. The reviewer needs the window and parent names to tell them apart.
Show that context, flag partial trees, and refuse even manual approval if the
target lacks a name or the displayed ancestry cannot distinguish duplicates.
This deliberately excludes some legitimate but poorly labelled applications.

## Bound a stalled model pipe

[Rust stdout](https://doc.rust-lang.org/std/io/fn.stdout.html) shares a
global lock. Even a timeout can hang if a blocked writer owns that lock
and the main thread tries to print a result. [Tokio's stdin documentation](https://docs.rs/tokio/latest/tokio/io/fn.stdin.html)
describes a related shutdown hazard for blocking reads. Use detached workers,
an unbuffered duplicate of stdout and serial writes. Prefer an intact trace
over sending a second JSON object into an interrupted line.

## Replay the recorded run, never its authority

[OpenAI's safety guidance](https://developers.openai.com/api/docs/guides/tools-computer-use-integration)
requires confirmation at the point of risk. Repeating live calls against a new
desktop could send a second message or approve a different transaction. Preserve
the ordered observation, proposal, policy outcome and result. Replay offline,
checking the protocol and re-executing deterministic fixture transitions.
Real app playback reconstructs the recorded timeline only. Never reopen the
bus, invoke a model or treat historical approval as a permission. The trace is
a private debugging artifact. It carries no signature.

The recorder and replayer use the same monotonic deadline from the header,
including terminal review and the final target check. A timer alone can
miss synchronous work that crosses the deadline between polls, as described
in [Tokio's timeout documentation](https://docs.rs/tokio/latest/tokio/time/fn.timeout.html).
Check the clock before dispatch and when recording an outcome. A late
response cannot become a passing score. The app might still have received
an earlier request, so a timeout never implies rollback.

## Grade final state separately from the agent

[OSWorld](https://github.com/xlang-ai/OSWorld) resets environments and uses
execution-based grading. Follow that pattern at two scales. Small deterministic
fixtures make errors reproducible without a desktop. A disposable GTK session
exercises real AT-SPI discovery and mutation. A scripted reference agent tests
the machinery. Its score says nothing about a particular LLM. This suite is
a regression test. Its results do not generalize to arbitrary desktops.

## Measure startup at the point of useful work

[OSWorld-Human](https://openreview.net/pdf?id=sV3n6mYy7J) distinguishes
model time from environment work. A faster help command says little about
desktop readiness. Time fresh processes against a real accessibility tree. Keep acquisition,
decoding and fresh input checks even where skipping them would improve a
number. The [measurements](PERFORMANCE.md) record both the gains and a
variable GTK p95. Limit concurrent reads to eight to reduce round trips
without issuing requests for the entire tree at once.

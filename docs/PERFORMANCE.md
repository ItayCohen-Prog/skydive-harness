# GTK startup measurements

## Results

Release builds on Arch Linux, Intel Core i9-13900HX, Rust 1.98. Each sample
starts a process. Two warmups precede 30 measured runs with a warm filesystem
cache. Values are wall-clock milliseconds, with nearest-rank p95.

| Path | Baseline median | New median | Baseline p95 | New p95 |
| --- | ---: | ---: | ---: | ---: |
| Harness inspect, 187-node GTK tree | 22.45 | 16.20 | 35.15 | 36.26 |

The GTK comparison is between the first serial implementation in `f5aceb3`
and bounded concurrent reads in `18f76f2`. Median time fell but p95 varied. Two additional pairs had medians of
20.62 and 36.58 ms serial, 15.57 and 16.37 ms concurrent. There is no evidence
of a reliable tail-latency improvement on GTK. Scheduling, caches and app load
matter more than a fraction of a millisecond. CI checks behavior and operation
counts instead of imposing machine-specific time limits.

## What changed

The accessibility driver issues independent reads for at most eight nodes
at once. Ordered collection keeps parent IDs and action targets stable.
The benchmark starts a new CLI against an already running private GTK app
and includes D-Bus setup, traversal, JSON output and parsing.

## Reproduce

Install the [desktop test dependencies](HARNESS.md#desktop-evals).

```sh
cargo build --release --locked --manifest-path harness/Cargo.toml
harness/tests/desktop.sh "${CARGO_TARGET_DIR:-harness/target}/release/skydive-harness" --bench
```

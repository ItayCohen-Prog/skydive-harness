# Contributing

Use synthetic inputs and an isolated compositor. Never record a personal session for a test. Follow the offline checks in the README.

## Harness checks

Run the following in the source root. The GTK lab uses a private display and
bus. It requires the packages listed in the harness guide. Only the first
dependency fetch needs network access. Keep model tests deterministic and
credential-free. Add a failing case for policy changes and demonstrate replay
for protocol changes.

```sh
cd harness
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
bin="${CARGO_TARGET_DIR:-target}/release/skydive-harness"
python3 -I tests/terminal.py "$bin"
tests/desktop.sh "$bin"
python3 -I tests/provider.py "$bin"
tests/desktop.sh "$bin" --eval gtk-run
```

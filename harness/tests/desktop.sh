#!/usr/bin/env bash
# Only the explicitly created Wayland socket and D-Bus session are visible.
set -euo pipefail
binary=$(realpath "${1:?pass a built skydive-harness executable}")
bench=0
if [[ ${2:-} == --bench ]]; then bench=1; fi
test_script=$(realpath "$(dirname "$0")/desktop.py")
[[ -x "$binary" ]]
scratch=$(mktemp -d "${TMPDIR:-/tmp}/harness.XXXXXXXX")
cleanup() {
  if [[ -O $scratch && ! -L $scratch && $scratch == */harness.???????? ]]; then
    find "$scratch" -xdev -depth -delete
  fi
}
trap cleanup EXIT
env -i BENCH="$bench" PATH=/usr/bin:/bin HOME="$scratch" TMPDIR="$scratch" XDG_RUNTIME_DIR="$scratch" \
  LANG=C.UTF-8 GIO_USE_VFS=local GDK_BACKEND=wayland NO_AT_BRIDGE=0 XDG_SESSION_TYPE=wayland \
  WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
  dbus-run-session -- bash -euo pipefail -c '
    cd "$HOME"
    echo "output * mode 1280x800" > sway.conf
    sway -c "$HOME/sway.conf" > sway.log 2>&1 &
    pid=$!
    trap "kill $pid 2>/dev/null || true; wait $pid || true" EXIT
    for i in {1..100}; do
      for display in "$HOME"/wayland-*; do
        if [[ -S $display ]]; then
          export WAYLAND_DISPLAY="$display"
          timeout 60 python3 -I "$1" "$2"
          exit
        fi
      done
      sleep .05
    done
    cat sway.log >&2
    exit 1
  ' -- "$test_script" "$binary"

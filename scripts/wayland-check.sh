#!/bin/sh
# Runs the Wayland and D-Bus tests (drag and drop: `dnd`; the global menu: `global_menu`)
# against a scratch KWin with a virtual output: its own runtime dir and D-Bus session, nothing
# on screen, never the desktop's compositor or session bus.
#   scripts/wayland-check.sh
set -eu
if [ "${1:-}" != "--inside" ]; then
    dir=$(mktemp -d /tmp/hasami-wl.XXXXXX)
    chmod 700 "$dir"
    trap 'rm -rf "$dir"' EXIT
    env -u WAYLAND_DISPLAY -u DISPLAY XDG_RUNTIME_DIR="$dir" dbus-run-session -- "$0" --inside
    exit
fi
kwin_wayland --virtual --no-lockscreen --no-global-shortcuts --socket hasami-test --width 800 --height 600 >"$XDG_RUNTIME_DIR/kwin.log" 2>&1 &
kwin=$!
for _ in $(seq 50); do [ -S "$XDG_RUNTIME_DIR/hasami-test" ] && break; sleep 0.1; done
status=0
WAYLAND_DISPLAY=hasami-test HASAMI_PRIVATE_BUS=1 cargo test -p hasami -- --ignored dnd:: global_menu:: || status=$?
kill "$kwin"
wait "$kwin" 2>/dev/null || true
exit "$status"

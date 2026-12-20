#!/usr/bin/env bash
# A real application under a disposable X server. Never type in the user's session.
set -euo pipefail
cd "$(dirname "$0")/.."
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
export HOME="$scratch" XDG_RUNTIME_DIR="$scratch/runtime"
mkdir -m700 "$XDG_RUNTIME_DIR"
unset WAYLAND_DISPLAY XDG_SESSION_TYPE XDG_CONFIG_HOME XDG_DATA_HOME XDG_CACHE_HOME
timeout 100s xvfb-run -a -s '-screen 0 1280x900x24 -nolisten tcp' \
    dbus-run-session -- bash -eu -o pipefail <<'NATIVE_CHECK'
openbox >"$HOME/wm.log" 2>&1 &
wm=$!
app=
cleanup() {
    if [[ -n $app ]]; then kill "$app" 2>/dev/null || true; fi
    kill "$wm" 2>/dev/null || true
}
trap cleanup EXIT
file="$HOME/example.py"
printf 'hello hello\n' > "$file"

wait_for() {
    for _ in {1..150}; do
        if "$@"; then return 0; fi
        sleep .1
    done
    echo "Timed out waiting for $*" >&2
    xwininfo -root -tree >&2
    cat "$HOME/wm.log" >&2
    exit 1
}

title_is() {
    [[ "$(xdotool getactivewindow getwindowname 2>/dev/null)" == "A Less Awful Editor - $1" ]]
}
has_saved() { cmp -s "$file" "$HOME/expected"; }
has_quit() { ! kill -0 "$app" 2>/dev/null; }
launch() {
    echo "Opening test document"
    "${CARGO_TARGET_DIR:-target}/debug/a-less-awful-editor" --text "$file" &
    app=$!
    wait_for title_is example.py
    xdotool windowsize "$(xdotool getactivewindow)" 920 650
}
save_and_close() {
    wait_for title_is "example.py *"
    xdotool key ctrl+s
    wait_for has_saved
    wait_for title_is example.py
    xdotool key ctrl+q
    wait_for has_quit
    wait "$app"
    app=
}
wm_ready() { xprop -root _NET_SUPPORTING_WM_CHECK | grep -q "window id"; }
wait_for wm_ready
sleep 0.6
launch
xdotool key --delay 90 ctrl+d ctrl+d
xdotool type --delay 55 'value'
printf 'value value\n' > "$HOME/expected"
save_and_close
launch
xdotool key --delay 90 ctrl+slash
printf '# value value\n' > "$HOME/expected"
save_and_close
echo 'Native X11 edit, multi-cursor save, reopen, Python comment and quit passed.'
NATIVE_CHECK

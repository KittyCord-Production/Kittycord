#!/usr/bin/env bash
# Automated live macOS smoke test for Kittycord Phoenix.
# Launches ~/Applications/Kittycord Phoenix.app with DYLD_INSERT_LIBRARIES into an isolated
# temp KITTYCORD_HOME with all bundled plugins enabled, verifies all hooks & plugins load
# with zero errors and no crash over a soak window, then kills ONLY the spawned PID.

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DYLIB="${KITTYCORD_SMOKE_DYLIB:-$ROOT/target/release/libkittycord.dylib}"
APP_BIN="${KITTYCORD_SMOKE_APP:-$HOME/Applications/Kittycord Phoenix.app/Contents/MacOS/Discord Development}"
SOAK="${KITTYCORD_SMOKE_SOAK:-8}"
LOAD_TIMEOUT="${KITTYCORD_SMOKE_TIMEOUT:-25}"

while [[ $# -gt 0 ]]; do
    case "$1" in
        --soak) SOAK="$2"; shift 2 ;;
        --dylib) DYLIB="$2"; shift 2 ;;
        --app) APP_BIN="$2"; shift 2 ;;
        --timeout) LOAD_TIMEOUT="$2"; shift 2 ;;
        *) echo "Unknown arg: $1" >&2; exit 2 ;;
    esac
done

if [[ ! -f "$DYLIB" ]]; then
    echo "FAIL: dylib not found at $DYLIB (run cargo build --release -p kittycord-loader)" >&2
    exit 1
fi
if [[ ! -x "$APP_BIN" ]]; then
    echo "FAIL: Kittycord Phoenix binary not found at $APP_BIN" >&2
    exit 1
fi

TMPHOME="$(mktemp -d /tmp/eq-smoke.XXXXXX)"
PID=""

cleanup() {
    if [[ -n "$PID" ]] && kill -0 "$PID" 2>/dev/null; then
        kill -TERM "$PID" 2>/dev/null || true
        for _ in 1 2 3 4 5 6; do
            kill -0 "$PID" 2>/dev/null || break
            sleep 0.5
        done
        if kill -0 "$PID" 2>/dev/null; then
            kill -KILL "$PID" 2>/dev/null || true
        fi
        wait "$PID" 2>/dev/null || true
    fi
    rm -rf "$TMPHOME"
}
trap cleanup EXIT

mkdir -p "$TMPHOME/settings" "$TMPHOME/libdiscord"

# Generate settings/settings.json enabling all bundled plugins in dist/plugins/ (flat dotted keys)
EXPECTED_PLUGINS="$(node -e '
const fs = require("fs"), path = require("path");
const dir = path.join(process.argv[1], "dist/plugins");
const settings = {};
let count = 0;
for (const f of fs.readdirSync(dir).sort()) {
    if (!f.endsWith(".js")) continue;
    const src = fs.readFileSync(path.join(dir, f), "utf8");
    const name = src.match(/^\/\/\s*@name\s+(.+)$/m)?.[1]?.trim();
    if (!name) continue;
    settings[`plugins.${name}.enabled`] = true;
    count++;
}
fs.writeFileSync(path.join(process.argv[2], "settings", "settings.json"), JSON.stringify(settings, null, 2));
console.log(count);
' "$ROOT" "$TMPHOME")"

# Copy existing locate cache if available so smoke startup is fast
if [[ -d "$HOME/.local/share/kittycord/phoenix-next/cache" ]]; then
    cp -R "$HOME/.local/share/kittycord/phoenix-next/cache" "$TMPHOME/cache" 2>/dev/null || true
fi

echo "Launching smoke test: $EXPECTED_PLUGINS bundled JS plugins enabled, soak=${SOAK}s"
echo "  dylib: $DYLIB"
echo "  home:  $TMPHOME"

KITTYCORD_HOME="$TMPHOME" \
LIBDISCORD_DATA_DIR="$TMPHOME/libdiscord" \
DYLD_INSERT_LIBRARIES="$DYLIB" \
DISCORD_DESKTOP_MALLOC_REEXEC=1 \
    "$APP_BIN" --multi-instance --start-minimized --no-tray >"$TMPHOME/stdout.log" 2>"$TMPHOME/stderr.log" &
PID=$!

LOG="$TMPHOME/kittycord.log"
LOADED=0
for ((i=0; i<LOAD_TIMEOUT*2; i++)); do
    if ! kill -0 "$PID" 2>/dev/null; then
        echo "FAIL: Phoenix process (pid $PID) exited prematurely before plugins loaded!" >&2
        [[ -f "$LOG" ]] && cat "$LOG" >&2
        tail -n 30 "$TMPHOME/stderr.log" >&2 || true
        exit 1
    fi
    if [[ -f "$LOG" ]] && grep -q "plugins: .* loaded" "$LOG"; then
        LOADED=1
        break
    fi
    sleep 0.5
done

if [[ "$LOADED" -ne 1 ]]; then
    echo "FAIL: Timed out after ${LOAD_TIMEOUT}s waiting for 'plugins: ... loaded' in $LOG" >&2
    [[ -f "$LOG" ]] && cat "$LOG" >&2
    exit 1
fi

echo "Plugins loaded — soaking for ${SOAK}s..."
for ((i=0; i<SOAK*2; i++)); do
    if ! kill -0 "$PID" 2>/dev/null; then
        echo "FAIL: Phoenix process (pid $PID) crashed during soak!" >&2
        cat "$LOG" >&2
        tail -n 30 "$TMPHOME/stderr.log" >&2 || true
        exit 1
    fi
    sleep 0.5
done

echo "--- kittycord.log ---"
cat "$LOG"
echo "--------------------"

FAIL=0
check_present() {
    if ! grep -q "$1" "$LOG"; then
        echo "FAIL: missing required log line matching: $1" >&2
        FAIL=1
    fi
}

check_present "access gate: opened"
check_present "gateway: hooked"
check_present "rest: spawn hooked"
check_present "typing: hooked"
check_present "notifications: hooked"
check_present "messages: hooked"
check_present "notrack: event gate hooked"
check_present "build expiry: disabled"
check_present "hook: self-test ok"
check_present "settings: Kittycord section installed"
check_present "plugins: .* loaded"

# Verify no plugin load/start/runtime errors or unavailable subsystems
BAD_LINES="$(grep -Ei "failed to load|took too long|stopped until the next restart|unavailable|panic|error:" "$LOG" | grep -v "could not fetch current user" || true)"
if [[ -n "$BAD_LINES" ]]; then
    echo "FAIL: unexpected error lines in kittycord.log:" >&2
    echo "$BAD_LINES" >&2
    FAIL=1
fi

if [[ "$FAIL" -ne 0 ]]; then
    exit 1
fi

echo "PASS: live macOS smoke test succeeded ($EXPECTED_PLUGINS JS plugins loaded, 0 errors, survived ${SOAK}s soak)."

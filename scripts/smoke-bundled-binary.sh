#!/usr/bin/env bash
# Local end-to-end smoke for bundled daemon-binary resolution. Proves the SDK
# resolves a BUNDLED spendwall-daemon (not one on $PATH) after installing the
# genuinely-bundled per-platform package + the SDK from disk — no registry, no
# postinstall fetch. Requires: cargo, node+npm, python3.12. Not in CI. Idempotent.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$(pwd)"

for bin in cargo node npm; do command -v "$bin" >/dev/null || { echo "FAIL: $bin not installed"; exit 1; }; done
PY=""
for c in ./sdk/python/.venv/bin/python python3.12; do command -v "$c" >/dev/null 2>&1 && { PY="$c"; break; }; done
[ -n "$PY" ] || { echo "FAIL: need python3.12 or sdk/python/.venv"; exit 1; }
# Absolutize PY: it's used inside `cd "$ROOT/sdk/python"` subshells where the
# relative ./sdk/python/.venv/bin/python would no longer resolve.
case "$PY" in /*) ;; *) PY="$(cd "$(dirname "$PY")" && pwd -P)/$(basename "$PY")";; esac
# Absolute interpreter paths: the resolution checks below run under a clean
# PATH ("/usr/bin:/bin") that deliberately contains no spendwall-daemon, so a
# successful resolution can ONLY come from the bundle. That clean PATH also
# lacks node itself (Homebrew lives elsewhere), so we invoke node by abs path.
NODE_BIN="$(command -v node)"

echo "==> build the host spendwall-daemon (release)"
cargo build --release --bin spendwall-daemon
BIN="$ROOT/target/release/spendwall-daemon"
[ -x "$BIN" ] || { echo "FAIL: $BIN not built"; exit 1; }
OS="$(node -p process.platform)"; ARCH="$(node -p process.arch)"

# pwd -P normalizes the realpath so the prefix match below holds on macOS,
# where mktemp -d returns /var/... but node/pip resolve it to /private/var/...
WORK="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$WORK"; rm -rf "$ROOT/sdk/python/spendwall/_bin"' EXIT

# ---- npm path ----
echo "==> npm: generate host daemon package, pack SDK + package, install from disk"
node scripts/build-npm-daemon-packages.mjs "$BIN" "$OS" "$ARCH" 0.0.9 "$WORK/pkgs"
( cd "$WORK/pkgs/daemon-$OS-$ARCH" && npm pack --pack-destination "$WORK" >/dev/null )
DAEMON_TGZ="$(ls "$WORK"/spendwall-daemon-"$OS"-"$ARCH"-*.tgz)"
( cd "$ROOT/sdk/typescript" && npm pack --pack-destination "$WORK" >/dev/null )
SDK_TGZ="$(ls "$WORK"/spendwall-client-*.tgz)"
mkdir -p "$WORK/app" && cd "$WORK/app"
npm init -y >/dev/null
npm install --no-optional "$DAEMON_TGZ" "$SDK_TGZ" >/dev/null
RESOLVED="$(env -u SPENDWALL_DAEMON_BIN PATH="/usr/bin:/bin" "$NODE_BIN" -e '
  const { findDaemonBinary } = require("@spendwall/client");
  process.stdout.write(findDaemonBinary());
')"
echo "    resolved: $RESOLVED"
case "$RESOLVED" in
  "$WORK/app/node_modules/@spendwall/daemon-"*) echo "    npm OK (bundled)";;
  *) echo "FAIL: npm resolved a non-bundled path: $RESOLVED"; exit 1;;
esac
"$RESOLVED" --version >/dev/null 2>&1 && echo "    bundled daemon runs" || { echo "FAIL: bundled daemon did not run"; exit 1; }
cd "$ROOT"

# ---- python path ----
echo "==> python: embed host binary, build wheel, install in a venv, resolve bundled binary"
( cd "$ROOT/sdk/python" && "$PY" scripts/embed_binary.py "$ROOT/target/release" && "$PY" -m build --wheel --outdir "$WORK/wheels" >/dev/null )
WHEEL="$(ls "$WORK"/wheels/spendwall-*.whl)"
"$PY" -m venv "$WORK/venv"
"$WORK/venv/bin/pip" install --quiet "$WHEEL"
PYRESOLVED="$(env -u SPENDWALL_DAEMON_BIN PATH="/usr/bin:/bin" "$WORK/venv/bin/python" -c '
import spendwall.lifecycle as L
print(L.find_daemon_binary())
')"
echo "    resolved: $PYRESOLVED"
case "$PYRESOLVED" in
  "$WORK/venv/"*) echo "    python OK (bundled)";;
  *) echo "FAIL: python resolved a non-bundled path: $PYRESOLVED"; exit 1;;
esac
echo "OK"

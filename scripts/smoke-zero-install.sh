#!/usr/bin/env bash
# End-to-end smoke for the zero-install foundation:
#   1. builds the real daemon + CLI
#   2. `spendwall init` into a fresh temp SPENDWALL_DIR (remapped ports)
#   3. Python SDK ensure_daemon(auto_spawn=True) spawns the REAL daemon
#   4. an authed policy_check works with the AUTO-DISCOVERED token
#   5. a second ensure attaches (spawned=false)
#   6. a direct second daemon invocation exits 0 ("already running")
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export ROOT

python3 -c "import requests_unixsocket" 2>/dev/null || {
  echo "SKIP-DEPS: python3 with requests_unixsocket required (pip install -e sdk/python)"
  exit 1
}

echo "==> building daemon + CLI"
cargo build -p spendwall-daemon -p spendwall --quiet

export SPENDWALL_DIR="$(mktemp -d /tmp/sw-e2e.XXXXXX)"
export SPENDWALL_DAEMON_BIN="$ROOT/target/debug/spendwall-daemon"
export PYTHONPATH="$ROOT/sdk/python${PYTHONPATH:+:$PYTHONPATH}"

cleanup() {
  if [ -f "$SPENDWALL_DIR/spendwall.pid" ]; then
    kill "$(cat "$SPENDWALL_DIR/spendwall.pid")" 2>/dev/null || true
  fi
  rm -rf "$SPENDWALL_DIR"
}
trap cleanup EXIT

echo "==> spendwall init ($SPENDWALL_DIR)"
"$ROOT/target/debug/spendwall" init --dir "$SPENDWALL_DIR" >/dev/null
# Remap default ports so this smoke never collides with a real daemon.
sed -i.bak 's/port = 4747/port = 14747/; s/port = 4748/port = 14748/' \
  "$SPENDWALL_DIR/config.toml"

echo "==> python SDK: auto-spawn + auto-token + attach"
python3 - <<'PY'
import os

from spendwall.client import SpendwallClient
from spendwall.lifecycle import ensure_daemon

r1 = ensure_daemon(auto_spawn=True, timeout_seconds=15)
assert r1["spawned"] is True, f"expected spawn, got {r1}"

# Zero config: socket AND token auto-discovered from $SPENDWALL_DIR.
client = SpendwallClient(fail_open=False)
assert client.bearer and client.bearer.startswith("swk_"), "token not discovered"
d = client.policy_check(
    agent_id="e2e-agent", provider="openai", model="gpt-4o", estimated_cost_cents=1
)
assert d.get("decision") == "allowed", f"unexpected decision: {d}"

r2 = ensure_daemon(auto_spawn=True)
assert r2["spawned"] is False, f"expected attach, got {r2}"
print("python SDK zero-install OK")
PY

echo "==> direct second daemon start must attach (exit 0)"
"$SPENDWALL_DAEMON_BIN" --config-dir "$SPENDWALL_DIR" \
  >"$SPENDWALL_DIR/second.out" 2>&1 &
second_pid=$!
for _ in $(seq 1 100); do
  kill -0 "$second_pid" 2>/dev/null || break
  sleep 0.1
done
if kill -0 "$second_pid" 2>/dev/null; then
  kill -9 "$second_pid"
  echo "FAIL: second daemon did not exit within 10s"
  exit 1
fi
rc=0
wait "$second_pid" || rc=$?
if [ "$rc" -ne 0 ]; then
  echo "FAIL: second daemon exited $rc"
  cat "$SPENDWALL_DIR/second.out"
  exit 1
fi
grep -q "already running" "$SPENDWALL_DIR/second.out" || {
  echo "FAIL: no 'already running' message"
  cat "$SPENDWALL_DIR/second.out"
  exit 1
}

echo "==> kill -9 must not leave a stale lock (kernel releases flock on exit)"
kill -9 "$(cat "$SPENDWALL_DIR/spendwall.pid")"
python3 - <<'PY'
from spendwall.lifecycle import ensure_daemon

r = ensure_daemon(auto_spawn=True, timeout_seconds=15)
assert r["spawned"] is True, f"expected fresh spawn after kill -9, got {r}"
print("no stale lock after kill -9 OK")
PY

echo "PASS: zero-install smoke complete"

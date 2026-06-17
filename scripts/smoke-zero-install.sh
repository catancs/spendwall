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

# Pick a python that can import requests_unixsocket. Prefer the SDK venv (where
# `pip install -e sdk/python` puts the runtime deps); fall back to a system
# python3 that already has them. PYTHONPATH (set below) makes `spendwall`
# importable from the source tree for whichever interpreter we pick.
PY=""
for c in "$ROOT/sdk/python/.venv/bin/python" python3.12 python3; do
  if command -v "$c" >/dev/null 2>&1 && \
     PYTHONPATH="$ROOT/sdk/python" "$c" -c "import requests_unixsocket" 2>/dev/null; then
    PY="$c"; break
  fi
done
[ -n "$PY" ] || {
  echo "SKIP-DEPS: python3 with requests_unixsocket required (pip install -e sdk/python)"
  exit 1
}

echo "==> building daemon + CLI"
cargo build -p spendwall-daemon -p spendwall --quiet

export SPENDWALL_DIR="$(mktemp -d /tmp/sw-e2e.XXXXXX)"
export SPENDWALL_DAEMON_BIN="$ROOT/target/debug/spendwall-daemon"
export PYTHONPATH="$ROOT/sdk/python${PYTHONPATH:+:$PYTHONPATH}"

# The zero-install scenario (added below) spins up its own daemons in fresh
# temp dirs; track them here so a single trap tears everything down on exit.
ZI_TS_DIR=""
ZI_PY_DIR=""

kill_pidfile() {
  # $1 = a $SPENDWALL_DIR holding a spendwall.pid; kill the daemon if alive.
  [ -n "${1:-}" ] && [ -f "$1/spendwall.pid" ] || return 0
  kill "$(cat "$1/spendwall.pid")" 2>/dev/null || true
}

cleanup() {
  kill_pidfile "$SPENDWALL_DIR"
  kill_pidfile "$ZI_TS_DIR"
  kill_pidfile "$ZI_PY_DIR"
  rm -rf "$SPENDWALL_DIR"
  # ZI dirs are mktemp parents of $.../sw; remove the parent.
  [ -n "$ZI_TS_DIR" ] && rm -rf "$(dirname "$ZI_TS_DIR")"
  [ -n "$ZI_PY_DIR" ] && rm -rf "$(dirname "$ZI_PY_DIR")"
}
trap cleanup EXIT

echo "==> spendwall init ($SPENDWALL_DIR)"
"$ROOT/target/debug/spendwall" init --dir "$SPENDWALL_DIR" >/dev/null
# Remap default ports so this smoke never collides with a real daemon.
sed -i.bak 's/port = 4747/port = 14747/; s/port = 4748/port = 14748/' \
  "$SPENDWALL_DIR/config.toml"

echo "==> python SDK: auto-spawn + auto-token + attach"
"$PY" - <<'PY'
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
"$PY" - <<'PY'
from spendwall.lifecycle import ensure_daemon

r = ensure_daemon(auto_spawn=True, timeout_seconds=15)
assert r["spawned"] is True, f"expected fresh spawn after kill -9, got {r}"
print("no stale lock after kill -9 OK")
PY

echo "PASS: zero-install foundation smoke complete"

# =============================================================================
# ZERO-INSTALL FULL-PATH SCENARIO (T5)
# -----------------------------------------------------------------------------
# Proves the COMPLETE zero-install path end-to-end against a real release
# daemon, validating T1 + T2 + T3 together:
#   * Fresh $SPENDWALL_DIR with NO auth.toml (the dir may not even exist yet).
#   * SPENDWALL_AUTOSPAWN unset  -> default-on applies (T2).
#   * First SDK call hits a down daemon, auto-spawns it; the daemon self-inits
#     its bearer into a 0600 auth.toml (T1); the SDK re-reads that bearer and
#     retries; the retried call returns an AUTHENTICATED `allowed` (T3).
# A 401 or thrown error here means T1's self-init or T3's bearer re-read is
# broken. Each invariant below is a HARD failure with a clear message.
# =============================================================================
echo
echo "########## ZERO-INSTALL FULL PATH (T5) ##########"

# Build the REAL daemon we auto-spawn (release, matching shipping artifacts) and
# the SDK dist the TS driver imports. Idempotent; no-ops when already current.
echo "==> zi: building release daemon + TS SDK dist"
cargo build --release --bin spendwall-daemon --quiet
ZI_DAEMON_BIN="$ROOT/target/release/spendwall-daemon"
[ -x "$ZI_DAEMON_BIN" ] || { echo "FAIL: $ZI_DAEMON_BIN not built"; exit 1; }
# Silence tsup's expected "import.meta not available in cjs" warnings (the ESM
# build the driver imports is unaffected); a real build failure still exits non-0.
( cd "$ROOT/sdk/typescript" && npm run --silent build >/dev/null 2>&1 )

# A complete, valid config.toml with REMAPPED, non-default ports so the spawned
# daemon never collides with a real daemon on 4747/4748. Generated from
# `spendwall init` in a throwaway dir, then its config.toml is copied into the
# fresh ZI dir WITHOUT auth.toml — the daemon must self-init the bearer (T1).
# $1 = target ZI SPENDWALL_DIR, $2 = panel port, $3 = proxy port.
zi_seed_config_only() {
  local target="$1" panel="$2" proxy="$3" scratch
  scratch="$(mktemp -d)"
  "$ROOT/target/debug/spendwall" init --dir "$scratch" >/dev/null
  mkdir -p "$target"
  sed "s/port = 4747/port = $panel/; s/port = 4748/port = $proxy/" \
    "$scratch/config.toml" > "$target/config.toml"
  rm -rf "$scratch"
}

# Pick a python with the editable SDK + requests_unixsocket (parity check).
ZI_PY=""
for c in "$ROOT/sdk/python/.venv/bin/python" python3.12 python3; do
  if command -v "$c" >/dev/null 2>&1 && \
     "$c" -c "import spendwall, requests_unixsocket" >/dev/null 2>&1; then
    ZI_PY="$c"; break
  fi
done
[ -n "$ZI_PY" ] || { echo "FAIL: no python with editable spendwall + requests_unixsocket"; exit 1; }

# The auto-spawn path keys off the environment; make sure NOTHING pre-empts the
# zero-install behavior we are asserting:
#   * unset SPENDWALL_AUTOSPAWN  -> default-on (T2) must apply, not an explicit 1
#   * unset SPENDWALL_TOKEN      -> token MUST come from the self-init'd auth.toml
#                                   (a stale env token would mask a broken re-read)
#   * unset SPENDWALL_SOCKET     -> socket MUST be $SPENDWALL_DIR/spendwall.sock
unset SPENDWALL_AUTOSPAWN SPENDWALL_TOKEN SPENDWALL_SOCKET
export SPENDWALL_DAEMON_BIN="$ZI_DAEMON_BIN"

# ----- TS first call: fresh dir, default autoSpawn, self-init + auth ----------
# pwd -P normalizes /var -> /private/var on macOS so the dir the SDK sees and
# the dir we assert on are byte-identical.
ZI_TS_DIR="$(cd "$(mktemp -d)" && pwd -P)/sw"
zi_seed_config_only "$ZI_TS_DIR" 34747 34748
[ -e "$ZI_TS_DIR/auth.toml" ] && { echo "FAIL(zi-ts): precondition — auth.toml must NOT pre-exist"; exit 1; }

# A tiny TS driver: default SpendwallClient, ONE policyCheck, print the decision.
# Imports the built dist exactly as a published consumer would.
ZI_TS_DRIVER="$(mktemp -d)/zi-driver.mjs"
cat >"$ZI_TS_DRIVER" <<JS
import { SpendwallClient } from "$ROOT/sdk/typescript/dist/index.js";
const client = new SpendwallClient({ failOpen: false });
const d = await client.policyCheck({
  agentId: "zi-agent",
  provider: "openai",
  model: "gpt-4o",
  estimatedCostCents: 1,
});
process.stdout.write((d && d.decision) || "no-decision");
JS

echo "==> zi-ts: first call (no auth.toml, AUTOSPAWN unset) must auto-spawn + self-init + auth"
# Subshell so the per-driver SPENDWALL_DIR override stays local — a bare
# `SPENDWALL_DIR=... out=$(...)` line is two assignments with no command and
# would clobber the (exported) foundation $SPENDWALL_DIR globally, breaking the
# cleanup trap and leaking that daemon.
out="$( (export SPENDWALL_DIR="$ZI_TS_DIR"; node "$ZI_TS_DRIVER") 2>"$ZI_TS_DIR/driver.err" )" || {
  echo "FAIL(zi-ts): driver threw"; cat "$ZI_TS_DIR/driver.err"; cat "$ZI_TS_DIR/daemon.log" 2>/dev/null; exit 1
}
[ "$out" = "allowed" ] || {
  echo "FAIL(zi-ts): first call decision=$out (expected allowed; a 401/blocked here means T3 re-read or T1 self-init is broken)"
  cat "$ZI_TS_DIR/driver.err"; cat "$ZI_TS_DIR/daemon.log" 2>/dev/null; exit 1
}
echo "    zi-ts: first call -> allowed (auto-spawned a self-initialized, authenticated daemon)"

# Self-init invariant: auth.toml now exists with a [bearer] swk_ token (T1).
[ -f "$ZI_TS_DIR/auth.toml" ] || { echo "FAIL(zi-ts): daemon did not create auth.toml"; exit 1; }
grep -q '\[bearer\]' "$ZI_TS_DIR/auth.toml" || { echo "FAIL(zi-ts): auth.toml missing [bearer]"; cat "$ZI_TS_DIR/auth.toml"; exit 1; }
grep -q 'swk_' "$ZI_TS_DIR/auth.toml" || { echo "FAIL(zi-ts): auth.toml has no swk_ bearer"; cat "$ZI_TS_DIR/auth.toml"; exit 1; }
echo "    zi-ts: auth.toml self-initialized with a [bearer] swk_ token"

echo "==> zi-ts: second call must attach to the running daemon (flock singleton)"
out2="$( (export SPENDWALL_DIR="$ZI_TS_DIR"; node "$ZI_TS_DRIVER") 2>"$ZI_TS_DIR/driver2.err" )" || {
  echo "FAIL(zi-ts): second driver threw"; cat "$ZI_TS_DIR/driver2.err"; exit 1
}
[ "$out2" = "allowed" ] || { echo "FAIL(zi-ts): second call decision=$out2 (expected allowed)"; cat "$ZI_TS_DIR/driver2.err"; exit 1; }
# A second daemon would have failed to bind 34747/34748 (already in use) and the
# pid file still names the original; the call still authed -> singleton reuse.
echo "    zi-ts: second call -> allowed (reused the singleton; no second spawn)"
rm -rf "$(dirname "$ZI_TS_DRIVER")"

# ----- Python parity: fresh dir, default autoSpawn, self-init + auth ----------
ZI_PY_DIR="$(cd "$(mktemp -d)" && pwd -P)/sw"
zi_seed_config_only "$ZI_PY_DIR" 34749 34750
[ -e "$ZI_PY_DIR/auth.toml" ] && { echo "FAIL(zi-py): precondition — auth.toml must NOT pre-exist"; exit 1; }

echo "==> zi-py: first call (no auth.toml, AUTOSPAWN unset) must auto-spawn + self-init + auth"
SPENDWALL_DIR="$ZI_PY_DIR" "$ZI_PY" - <<'PY' || { echo "FAIL(zi-py): driver errored (see above)"; exit 1; }
from spendwall.client import SpendwallClient

client = SpendwallClient(fail_open=False)
d = client.policy_check(
    agent_id="zi-agent", provider="openai", model="gpt-4o", estimated_cost_cents=1
)
assert d.get("decision") == "allowed", (
    f"first call decision={d!r} (expected allowed; a 401/blocked here means "
    "T3 re-read or T1 self-init is broken)"
)
print("    zi-py: first call -> allowed (auto-spawned a self-initialized, authenticated daemon)")
PY

[ -f "$ZI_PY_DIR/auth.toml" ] || { echo "FAIL(zi-py): daemon did not create auth.toml"; exit 1; }
grep -q '\[bearer\]' "$ZI_PY_DIR/auth.toml" || { echo "FAIL(zi-py): auth.toml missing [bearer]"; cat "$ZI_PY_DIR/auth.toml"; exit 1; }
grep -q 'swk_' "$ZI_PY_DIR/auth.toml" || { echo "FAIL(zi-py): auth.toml has no swk_ bearer"; cat "$ZI_PY_DIR/auth.toml"; exit 1; }
echo "    zi-py: auth.toml self-initialized with a [bearer] swk_ token"

# ----- Teardown: kill both spawned daemons; assert no leaks --------------------
echo "==> zi: tearing down spawned daemons"
kill_pidfile "$ZI_TS_DIR"
kill_pidfile "$ZI_PY_DIR"
# Give them a moment to release their flock + sockets before the leak check.
for _ in $(seq 1 30); do
  alive=0
  for d in "$ZI_TS_DIR" "$ZI_PY_DIR"; do
    [ -f "$d/spendwall.pid" ] && kill -0 "$(cat "$d/spendwall.pid")" 2>/dev/null && alive=1
  done
  [ "$alive" = 0 ] && break
  sleep 0.1
done
for d in "$ZI_TS_DIR" "$ZI_PY_DIR"; do
  if [ -f "$d/spendwall.pid" ] && kill -0 "$(cat "$d/spendwall.pid")" 2>/dev/null; then
    echo "FAIL(zi): spawned daemon for $d did not exit"; exit 1
  fi
done
echo "    zi: both spawned daemons exited cleanly"

echo "PASS: zero-install full-path smoke complete (T5)"

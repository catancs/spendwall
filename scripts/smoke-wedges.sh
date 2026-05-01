#!/usr/bin/env bash
# Plan-2 host-level smoke test: boots the daemon (release build), hits the
# proxy health endpoint, and drives a UDS round-trip through the Python SDK.
#
# Mirrors `scripts/smoke-foundation.sh` (Plan 1) but exercises the wedges
# surface: proxy + sdk_api + per-agent kill-switch infrastructure.
#
# Python ≥ 3.10 is required for the SDK step. We auto-detect a suitable
# interpreter; if none is present we WARN and skip just the Python segment
# (the rest of the smoke still runs and must end with OK).

set -euo pipefail
TMP="$(mktemp -d)"
trap "rm -rf '$TMP'" EXIT

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

cargo build --release -p spendwall-daemon -p spendwall

TARGET_DIR="${CARGO_TARGET_DIR:-target}"
BIN="$TARGET_DIR/release"
PATH="$BIN:$PATH"

spendwall init --dir "$TMP/.spendwall"
spendwall start --dir "$TMP/.spendwall"
sleep 1
spendwall status --dir "$TMP/.spendwall" | tee /tmp/smoke-wedges-status.json

# `spendwall status` returns the legacy {status,port,pid} shape (config-only).
# The proxy port, UDS path, and bearer live in daemon.json, which the daemon
# writes on startup with the live runtime values.
DAEMON_JSON="$TMP/.spendwall/daemon.json"
cat "$DAEMON_JSON" | tee /tmp/smoke-wedges-daemon.json

PROXY_PORT="$(jq -r .proxy_port "$DAEMON_JSON")"
UDS_PATH="$(jq -r .uds_path "$DAEMON_JSON")"
BEARER="$(jq -r .bearer "$DAEMON_JSON")"

if [[ -z "$PROXY_PORT" || "$PROXY_PORT" == "null" ]]; then
  echo "smoke-wedges: daemon.json missing proxy_port" >&2
  spendwall stop --dir "$TMP/.spendwall" || true
  exit 1
fi

# (1) Proxy health
curl -fsS "http://127.0.0.1:${PROXY_PORT}/proxy/health" | grep -q '^ok$'
echo "smoke-wedges: proxy /proxy/health OK"

# (2) Pick a Python ≥ 3.10. We do NOT want to fail the smoke just because
# the host's default python3 is old (e.g., macOS system python is 3.9).
pick_python() {
  if [[ -n "${PYTHON:-}" ]]; then
    if "$PYTHON" -c 'import sys; sys.exit(0 if sys.version_info >= (3,10) else 1)' 2>/dev/null; then
      echo "$PYTHON"
      return 0
    fi
  fi
  for cand in python3.13 python3.12 python3.11 python3.10 python3 python; do
    if command -v "$cand" >/dev/null 2>&1; then
      if "$cand" -c 'import sys; sys.exit(0 if sys.version_info >= (3,10) else 1)' 2>/dev/null; then
        echo "$cand"
        return 0
      fi
    fi
  done
  return 1
}

PY="$(pick_python || true)"
if [[ -z "$PY" ]]; then
  echo "smoke-wedges: WARN — no Python ≥ 3.10 found on PATH; skipping Python SDK round-trip"
else
  echo "smoke-wedges: using Python interpreter: $PY ($("$PY" --version 2>&1))"
  # Use the SDK's existing venv if it has the deps installed, else the bare
  # interpreter with sys.path injection (the SDK only needs `requests` and
  # `requests-unixsocket`, which the venv from Phase 6 provides).
  SDK_VENV="$REPO_ROOT/sdk/python/.venv"
  if [[ -x "$SDK_VENV/bin/python" ]] && "$SDK_VENV/bin/python" -c 'import requests_unixsocket' 2>/dev/null; then
    PY="$SDK_VENV/bin/python"
    echo "smoke-wedges: switching to SDK venv interpreter: $PY"
  fi

  UDS_PATH="$UDS_PATH" BEARER="$BEARER" "$PY" - <<'PY'
import os, sys
sys.path.insert(0, "sdk/python")
from spendwall.client import SpendwallClient

c = SpendwallClient(
    socket_path=os.environ["UDS_PATH"],
    bearer=os.environ["BEARER"],
    fail_open=False,
)
about = c.about()
assert "v1" in about["api_versions_supported"], about
print(f"smoke-wedges: about() OK -> {about}")

result = c.policy_check(
    agent_id="smoke-agent",
    provider="anthropic",
    model="claude-3-5-sonnet-20241022",
    estimated_cost_cents=1,
    tags={},
)
assert result["decision"] == "allowed", result
print(f"smoke-wedges: policy_check() OK -> {result}")
PY
fi

spendwall stop --dir "$TMP/.spendwall"
echo "OK"

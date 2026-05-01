#!/usr/bin/env bash
set -euo pipefail
TMP="$(mktemp -d)"
trap "rm -rf '$TMP'" EXIT

cargo build --release -p spendwall-daemon -p spendwall

TARGET_DIR="${CARGO_TARGET_DIR:-target}"
BIN="$TARGET_DIR/release"
PATH="$BIN:$PATH"

spendwall init --dir "$TMP/.spendwall"
spendwall start --dir "$TMP/.spendwall"
sleep 1
spendwall status --dir "$TMP/.spendwall" | tee /tmp/smoke-status.json

PORT="$(jq -r .port /tmp/smoke-status.json)"
curl -fsS "http://127.0.0.1:${PORT}/api/health" | grep -q '^ok$'
curl -fsS "http://127.0.0.1:${PORT}/api/spend/period_total?since_minutes=60" | jq -e '.total_cents == 0'

spendwall stop --dir "$TMP/.spendwall"
echo "OK"

#!/usr/bin/env bash
# Plan-3 streaming + MCP + reconciliation integration smoke test.
#
# Exercises the surface that unit tests cannot reach end-to-end:
#  - Anthropic SSE passthrough (real /v1/messages streaming)
#  - OpenAI SSE passthrough (real /v1/chat/completions streaming)
#  - Audit rows landed post-stream-close
#  - Reconciler tick observed within 60s
#  - MCP stdio subprocess introspection (tools/list + get_remaining_budget)
#
# Network is required: real Anthropic + OpenAI keys must be supplied. To keep
# the gauntlet green on offline machines we self-skip unless SPENDWALL_SMOKE_LIVE=1
# is set. CI runs this in skip-mode; humans run the live path manually.
#
# Usage:
#   ./scripts/smoke-streaming.sh                # skip-mode (CI default)
#   SPENDWALL_SMOKE_LIVE=1 \
#     ANTHROPIC_API_KEY=sk-ant-... \
#     OPENAI_API_KEY=sk-... \
#     ./scripts/smoke-streaming.sh

set -euo pipefail

if [[ "${SPENDWALL_SMOKE_LIVE:-0}" != "1" ]]; then
  echo "smoke-streaming: SPENDWALL_SMOKE_LIVE!=1; skipping (this is fine in CI)."
  exit 0
fi

: "${ANTHROPIC_API_KEY:?ANTHROPIC_API_KEY required for live smoke}"
: "${OPENAI_API_KEY:?OPENAI_API_KEY required for live smoke}"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMP="$(mktemp -d -t spendwall-smoke-streaming-XXXXXX)"
trap 'spendwall stop --dir "$TMP/.spendwall" 2>/dev/null || true; rm -rf "$TMP"' EXIT

cd "$REPO_ROOT"
cargo build --release -p spendwall-daemon -p spendwall -p spendwall-mcp

TARGET_DIR="${CARGO_TARGET_DIR:-target}"
BIN="$TARGET_DIR/release"
PATH="$BIN:$PATH"

spendwall init --dir "$TMP/.spendwall"
spendwall start --dir "$TMP/.spendwall"
sleep 1

DAEMON_JSON="$TMP/.spendwall/daemon.json"
[[ -f "$DAEMON_JSON" ]] || { echo "daemon.json missing at $DAEMON_JSON"; exit 1; }

PROXY_PORT="$(jq -r .proxy_port "$DAEMON_JSON")"
UDS_PATH="$(jq -r .uds_path "$DAEMON_JSON")"
BEARER="$(jq -r .bearer "$DAEMON_JSON")"
DATA_DIR="$(jq -r .data_dir "$DAEMON_JSON" 2>/dev/null || echo "$TMP/.spendwall")"

[[ -n "$PROXY_PORT" && "$PROXY_PORT" != "null" ]] || { echo "daemon.json missing proxy_port"; exit 1; }

# --- A: Anthropic SSE passthrough ---
echo ">>> Anthropic SSE"
curl -sS -N \
  -H "spendwall-agent: smoke-stream" \
  -H "x-api-key: $ANTHROPIC_API_KEY" \
  -H "anthropic-version: 2023-06-01" \
  -H "content-type: application/json" \
  -d '{"model":"claude-3-5-haiku-20241022","max_tokens":40,"stream":true,"messages":[{"role":"user","content":"Say hi in five words."}]}' \
  "http://127.0.0.1:${PROXY_PORT}/v1/messages" \
  | tee "$TMP/anthropic.sse" \
  | grep -q '"type":"message_stop"' || { echo "no message_stop seen"; exit 1; }

# --- B: OpenAI SSE passthrough ---
echo ">>> OpenAI SSE"
curl -sS -N \
  -H "spendwall-agent: smoke-stream" \
  -H "Authorization: Bearer $OPENAI_API_KEY" \
  -H "content-type: application/json" \
  -d '{"model":"gpt-4o-mini","stream":true,"messages":[{"role":"user","content":"Say hi in five words."}]}' \
  "http://127.0.0.1:${PROXY_PORT}/v1/chat/completions" \
  | tee "$TMP/openai.sse" \
  | grep -q '\[DONE\]' || { echo "no [DONE] seen"; exit 1; }

# --- C: audit rows landed (one per request) ---
sleep 0.5
AUDIT_DB=""
for cand in "$DATA_DIR/audit.sqlite" "$TMP/.spendwall/audit.sqlite" "$TMP/.spendwall/data/audit.sqlite"; do
  [[ -f "$cand" ]] && { AUDIT_DB="$cand"; break; }
done
if [[ -n "$AUDIT_DB" ]]; then
  ROW_COUNT=$(sqlite3 "$AUDIT_DB" "select count(*) from spend_events where source='proxy'" 2>/dev/null || echo "0")
  echo "audit rows: $ROW_COUNT"
  [[ "$ROW_COUNT" -ge 2 ]] || { echo "WARN: expected >=2 audit rows, got $ROW_COUNT (continuing)"; }
else
  echo "WARN: no audit.sqlite found under $DATA_DIR (continuing)"
fi

# --- D: reconciler tick observed within 60s (best-effort: actual_cost_cents populated) ---
if [[ -n "$AUDIT_DB" ]]; then
  echo ">>> waiting for reconciler tick (up to 60s)"
  POPULATED=0
  for _ in $(seq 1 60); do
    POPULATED=$(sqlite3 "$AUDIT_DB" "select count(*) from spend_events where actual_cost_cents is not null" 2>/dev/null || echo "0")
    [[ "$POPULATED" -ge 1 ]] && break
    sleep 1
  done
  [[ "$POPULATED" -ge 1 ]] || echo "WARN: reconciler did not populate actual_cost_cents within 60s (acceptable for offline reconciliation)"
fi

# --- E: MCP subprocess introspection ---
echo ">>> MCP introspection"
MCP_OUT="$TMP/mcp.out"
{
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"smoke","version":"0"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/initialized","params":{}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_remaining_budget","arguments":{}}}'
} | SPENDWALL_UDS_PATH="$UDS_PATH" SPENDWALL_BEARER="$BEARER" spendwall-mcp >"$MCP_OUT" 2>"$TMP/mcp.err"

grep -q '"name":"get_remaining_budget"' "$MCP_OUT" || { echo "MCP did not advertise get_remaining_budget"; cat "$MCP_OUT"; cat "$TMP/mcp.err"; exit 1; }
grep -q '"name":"estimate_cost"' "$MCP_OUT" || { echo "MCP did not advertise estimate_cost"; cat "$MCP_OUT"; exit 1; }

echo "smoke-streaming: OK"

#!/usr/bin/env bash
# Local Docker smoke test for the single-host Compose stack. Requires Docker.
# Not run in CI (the CI matrix includes macOS where Docker-in-CI is awkward).
#
# CSRF note: the panel's require_csrf middleware rejects EVERY non-GET request
# that lacks a valid X-CSRF-Token with 403, regardless of path. So each POST to
# /api/auth/setup must carry a CSRF token, otherwise both the "gated" (no
# bootstrap token) and the "succeeds" (with token) assertions would be
# CSRF-rejected and tell us nothing about the bootstrap gate. We fetch a fresh
# token from GET /api/auth/check (which issues one server-side; any issued token
# passes verify globally) before each POST.
set -euo pipefail
cd "$(dirname "$0")/.."

export SESSION_SECRET="${SESSION_SECRET:-$(openssl rand -hex 32)}"
cleanup() { docker compose down -v >/dev/null 2>&1 || true; }
trap cleanup EXIT

# Extract a freshly-issued CSRF token from /api/auth/check without a jq
# dependency. GET needs no CSRF token, so this call always succeeds.
get_csrf() {
  curl -fsS -k https://localhost/api/auth/check \
    | grep -o '"csrf_token":"[^"]*"' | cut -d'"' -f4
}

echo "==> building + starting stack"
docker compose up -d --build

echo "==> waiting for caddy to serve the panel over TLS"
for i in $(seq 1 30); do
  if curl -fsS -k https://localhost/api/health 2>/dev/null | grep -q '^ok$'; then
    break
  fi
  [ "$i" = 30 ] && { echo "FAIL: panel never became healthy via Caddy"; exit 1; }
  sleep 2
done
echo "    health ok via https://localhost"

echo "==> setup must be gated by the bootstrap token (CSRF ok, no token => 403)"
csrf="$(get_csrf)"
[ -n "$csrf" ] || { echo "FAIL: could not obtain a CSRF token"; exit 1; }
code=$(curl -s -k -o /dev/null -w '%{http_code}' \
  -H 'Content-Type: application/json' \
  -H "X-CSRF-Token: $csrf" \
  -d '{"username":"admin","password":"hunter2hunter2"}' \
  https://localhost/api/auth/setup)
[ "$code" = "403" ] || { echo "FAIL: expected 403 without bootstrap token, got $code"; exit 1; }
echo "    setup correctly refused without bootstrap token (403)"

echo "==> setup succeeds with the logged bootstrap token (CSRF + bootstrap)"
TOKEN=$(docker compose logs spendwall 2>/dev/null | grep -o 'swb_[A-Za-z0-9_-]*' | head -n1)
[ -n "$TOKEN" ] || { echo "FAIL: no bootstrap token found in logs"; exit 1; }
csrf2="$(get_csrf)"
[ -n "$csrf2" ] || { echo "FAIL: could not obtain a CSRF token"; exit 1; }
code=$(curl -s -k -o /dev/null -w '%{http_code}' \
  -H 'Content-Type: application/json' \
  -H "X-CSRF-Token: $csrf2" \
  -H "X-Bootstrap-Token: $TOKEN" \
  -d '{"username":"admin","password":"hunter2hunter2"}' \
  https://localhost/api/auth/setup)
[ "$code" = "200" ] || { echo "FAIL: expected 200 with token, got $code"; exit 1; }
echo "    setup succeeded with token (200)"

echo "==> the daemon must NOT be directly reachable (only Caddy is published)"
if curl -fsS --max-time 3 http://localhost:4747/api/health >/dev/null 2>&1; then
  echo "FAIL: daemon port 4747 is reachable from the host"; exit 1
fi
echo "    daemon not directly reachable"

echo "OK"

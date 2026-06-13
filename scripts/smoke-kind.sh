#!/usr/bin/env bash
# Local end-to-end smoke for the Helm chart on a real kind cluster.
# Requires: docker, kind, helm, kubectl. Not run in CI (needs a Docker daemon
# and is slow). Designed to be idempotent — safe to run twice in a row.
set -euo pipefail
cd "$(dirname "$0")/.."

CLUSTER="spendwall-smoke"
NS="spendwall-smoke"
REL="sw"
IMG="spendwall:smoke"

cleanup() {
  kind delete cluster --name "$CLUSTER" >/dev/null 2>&1 || true
}
trap cleanup EXIT

for bin in docker kind helm kubectl; do
  command -v "$bin" >/dev/null 2>&1 || { echo "FAIL: '$bin' not installed"; exit 1; }
done

echo "==> building the image"
docker build -t "$IMG" .

echo "==> creating kind cluster '$CLUSTER'"
kind create cluster --name "$CLUSTER" --wait 120s

echo "==> loading image into the cluster"
kind load docker-image "$IMG" --name "$CLUSTER"

echo "==> preloading the helm-test curl image (so 'helm test' needs no pull)"
docker pull curlimages/curl:8.10.1 >/dev/null
kind load docker-image curlimages/curl:8.10.1 --name "$CLUSTER"

echo "==> helm install (ingress disabled; trust the kind pod CIDR)"
kubectl create namespace "$NS" >/dev/null 2>&1 || true
helm install "$REL" deploy/helm/spendwall \
  --namespace "$NS" \
  --set image.tag=smoke \
  --set image.pullPolicy=Never \
  --set 'trustedProxies={10.244.0.0/16}' \
  --wait --timeout 180s

echo "==> waiting for the StatefulSet pod to be Ready"
kubectl -n "$NS" rollout status statefulset/"$REL"-spendwall --timeout=180s
kubectl -n "$NS" wait --for=condition=Ready pod/"$REL"-spendwall-0 --timeout=180s

echo "==> helm test (proxy /proxy/health hook)"
helm test "$REL" --namespace "$NS" --timeout 120s

echo "==> proxy health is reachable via the Service (port-forward)"
kubectl -n "$NS" port-forward svc/"$REL"-spendwall 18748:4748 >/dev/null 2>&1 &
PF=$!
sleep 3
curl -fsS http://127.0.0.1:18748/proxy/health >/dev/null \
  || { echo "FAIL: proxy /proxy/health not reachable"; kill $PF 2>/dev/null || true; exit 1; }
kill $PF 2>/dev/null || true
echo "    proxy health ok"

# First admin via the panel's HTTP setup wizard (bootstrap token + CSRF). The
# `spendwall user add` CLI prompts for a password on /dev/tty, so it cannot run
# under a non-interactive `kubectl exec`; the HTTP setup flow takes the password
# in the request body and also exercises the panel + bootstrap gate. Via
# port-forward the panel sees a loopback peer, so its access guard permits it.
echo "==> first-admin via the panel HTTP setup wizard (bootstrap token + CSRF)"
kubectl -n "$NS" port-forward svc/"$REL"-spendwall 18747:4747 >/dev/null 2>&1 &
PFP=$!
sleep 3
BOOT=$(kubectl -n "$NS" get secret "$REL"-spendwall -o jsonpath='{.data.bootstrap-token}' | base64 -d)
CSRF=$(curl -fsS http://127.0.0.1:18747/api/auth/check | grep -o '"csrf_token":"[^"]*"' | cut -d'"' -f4)
[ -n "$BOOT" ] && [ -n "$CSRF" ] || { echo "FAIL: missing bootstrap token or CSRF"; kill $PFP 2>/dev/null || true; exit 1; }
code=$(curl -s -o /dev/null -w '%{http_code}' \
  -H 'Content-Type: application/json' \
  -H "X-CSRF-Token: $CSRF" \
  -H "X-Bootstrap-Token: $BOOT" \
  -d '{"username":"smokeadmin","password":"hunter2hunter2"}' \
  http://127.0.0.1:18747/api/auth/setup)
kill $PFP 2>/dev/null || true
[ "$code" = "200" ] || { echo "FAIL: first-admin setup returned $code (want 200)"; exit 1; }
echo "    first admin created via setup wizard (200)"

echo "==> session-secret is exactly 64 hex chars (daemon hex::decode contract)"
SEC=$(kubectl -n "$NS" get secret "$REL"-spendwall -o jsonpath='{.data.session-secret}' | base64 -d)
echo -n "$SEC" | grep -Eq '^[0-9a-f]{64}$' \
  || { echo "FAIL: session-secret is not 64 hex chars"; exit 1; }
echo "    session-secret valid"

echo "OK"

#!/usr/bin/env bash
#
# verify-image-chart.sh — local registry-readiness harness (the stand-in for the
# deferred publish pipeline). Proves that the image name + chart appVersion line
# up end-to-end BEFORE anything is pushed to a registry.
#
# Runs, in order, failing loudly (non-zero) on the first failure:
#   1. appVersion matches the workspace version (scripts/check-appversion.sh).
#   2. `helm lint` — the chart is valid.
#   3. Default render — the StatefulSet image is EXACTLY
#      ghcr.io/catancs/spendwall:0.0.9 (proves appVersion + repo default agree).
#   4. Override render — image.repository/image.tag overrides still flow through.
#   5. `docker compose config` parses and pins the same registry ref.
#   6. `docker build` — the image builds under the new name (the real CI build,
#      minus the push). Skippable with SKIP_DOCKER_BUILD=1 for fast loops.
#
# Requires `helm` and `docker` on PATH; missing tools fail the harness (they are
# not optional — silently passing would defeat the point).
set -euo pipefail

# Resolve repo root from this script's location (scripts/ lives at repo root).
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." && pwd)"
cd "${REPO_ROOT}"

CHART_DIR="deploy/helm/spendwall"
EXPECTED_IMAGE="ghcr.io/catancs/spendwall:0.0.9"

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

# --- Preflight: required external tools -------------------------------------
command -v helm >/dev/null 2>&1 || fail "helm not found on PATH (required)."
command -v docker >/dev/null 2>&1 || fail "docker not found on PATH (required)."

echo "=== verify-image-chart: expected image ${EXPECTED_IMAGE} ==="

# --- Check 1: appVersion <-> workspace version drift guard -------------------
echo "--- [1/6] appVersion matches workspace version ---"
bash scripts/check-appversion.sh || fail "[1/6] appVersion drift check failed."
echo "[1/6] PASS"

# --- Check 2: chart lints ----------------------------------------------------
echo "--- [2/6] helm lint ${CHART_DIR} ---"
helm lint "${CHART_DIR}" || fail "[2/6] helm lint failed."
echo "[2/6] PASS"

# --- Check 3: default render pins the published image exactly ----------------
echo "--- [3/6] default render = ${EXPECTED_IMAGE} ---"
if helm template sw "${CHART_DIR}" | grep -qF "image: ${EXPECTED_IMAGE}"; then
  echo "[3/6] PASS"
else
  fail "[3/6] default render did NOT contain 'image: ${EXPECTED_IMAGE}'."
fi

# --- Check 4: operator override path still works -----------------------------
echo "--- [4/6] override render = example.com/foo:bar ---"
if helm template sw "${CHART_DIR}" \
    --set image.repository=example.com/foo \
    --set image.tag=bar \
    | grep -qF "image: example.com/foo:bar"; then
  echo "[4/6] PASS"
else
  fail "[4/6] override render did NOT contain 'image: example.com/foo:bar'."
fi

# --- Check 5: compose parses and pins the same registry ref ------------------
echo "--- [5/6] docker compose config parses + pins ${EXPECTED_IMAGE} ---"
# The compose file references SESSION_SECRET (fails hard if unset); supply a
# dummy purely to let the file render.
SESSION_SECRET=dummy-secret docker compose config >/dev/null \
  || fail "[5/6] docker compose config failed to parse."
if SESSION_SECRET=dummy-secret docker compose config | grep -qF "image: ${EXPECTED_IMAGE}"; then
  echo "[5/6] PASS"
else
  fail "[5/6] compose config did NOT contain 'image: ${EXPECTED_IMAGE}'."
fi

# --- Check 6: the real image build (skippable) -------------------------------
echo "--- [6/6] docker build -t ${EXPECTED_IMAGE} . ---"
if [[ "${SKIP_DOCKER_BUILD:-0}" == "1" ]]; then
  echo "[6/6] SKIPPED docker build (SKIP_DOCKER_BUILD=1)"
else
  echo "(this compiles the Rust daemon in Docker and may take several minutes)"
  docker build -t "${EXPECTED_IMAGE}" . || fail "[6/6] docker build failed."
  echo "[6/6] PASS"
fi

echo "ALL CHECKS PASSED"

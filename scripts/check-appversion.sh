#!/usr/bin/env bash
#
# check-appversion.sh — drift guard between the Helm chart's appVersion and the
# Cargo workspace version (the source of truth).
#
# The chart's `appVersion` (the default container image tag deployed) must track
# the workspace crate version declared under `[workspace.package]` in the root
# Cargo.toml. This script extracts both and fails if they disagree, so a release
# can't ship a chart pointing at a stale/mismatched image tag.
#
# Note: the chart's own `version:` field is the *chart* version and is
# deliberately NOT checked here — it is bumped independently of the app version.
set -euo pipefail

# Resolve repo root from this script's location (scripts/ lives at repo root).
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." && pwd)"

CHART_FILE="${REPO_ROOT}/deploy/helm/spendwall/Chart.yaml"
CARGO_FILE="${REPO_ROOT}/Cargo.toml"

if [[ ! -f "${CHART_FILE}" ]]; then
  echo "ERROR: Chart.yaml not found at ${CHART_FILE}" >&2
  exit 1
fi
if [[ ! -f "${CARGO_FILE}" ]]; then
  echo "ERROR: Cargo.toml not found at ${CARGO_FILE}" >&2
  exit 1
fi

# Extract the `appVersion:` value from Chart.yaml, stripping surrounding
# single/double quotes and trailing whitespace. Take the first match only.
chart_app_version="$(
  awk '
    /^[[:space:]]*appVersion[[:space:]]*:/ {
      sub(/^[[:space:]]*appVersion[[:space:]]*:[[:space:]]*/, "")
      gsub(/[[:space:]]*$/, "")             # strip trailing whitespace
      gsub(/^["'"'"']|["'"'"']$/, "")       # strip surrounding quotes
      print
      exit
    }
  ' "${CHART_FILE}"
)"

# Extract the workspace version: the `version = "..."` line that appears under
# the `[workspace.package]` TOML table specifically. We track the current table
# header as we scan so a crate's own `version =` (in another table) can never
# match by accident.
workspace_version="$(
  awk '
    /^[[:space:]]*\[/ {
      # New table header — record it (strip whitespace).
      table = $0
      gsub(/[[:space:]]/, "", table)
      next
    }
    table == "[workspace.package]" && /^[[:space:]]*version[[:space:]]*=/ {
      sub(/^[[:space:]]*version[[:space:]]*=[[:space:]]*/, "")
      gsub(/[[:space:]]*$/, "")             # strip trailing whitespace
      gsub(/^["'"'"']|["'"'"']$/, "")       # strip surrounding quotes
      print
      exit
    }
  ' "${CARGO_FILE}"
)"

if [[ -z "${chart_app_version}" ]]; then
  echo "ERROR: could not extract appVersion from ${CHART_FILE}" >&2
  exit 1
fi
if [[ -z "${workspace_version}" ]]; then
  echo "ERROR: could not extract [workspace.package] version from ${CARGO_FILE}" >&2
  exit 1
fi

if [[ "${chart_app_version}" != "${workspace_version}" ]]; then
  echo "MISMATCH: Chart.yaml appVersion '${chart_app_version}' != workspace version '${workspace_version}'" >&2
  echo "  Fix: set appVersion in ${CHART_FILE} to '${workspace_version}'." >&2
  exit 1
fi

echo "OK: appVersion ${chart_app_version} matches workspace version ${workspace_version}"

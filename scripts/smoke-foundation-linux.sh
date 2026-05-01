#!/usr/bin/env bash
set -euo pipefail
docker run --rm -v "$PWD":/work -w /work ubuntu:22.04 bash -c '
    apt-get update -qq && apt-get install -y -qq curl jq build-essential
    curl --proto "=https" --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain 1.92.0
    source $HOME/.cargo/env
    ./scripts/smoke-foundation.sh
'

#!/usr/bin/env bash
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$ROOT"

export HTTPS_PROXY="${HORIZON_HTTPS_PROXY:-}"
cargo horizon-mod fits --build nightly

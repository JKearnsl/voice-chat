#!/usr/bin/env bash
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$ROOT"

trap 'rm -f src/opus-rs/Cargo.lock' EXIT
python3 -m unittest discover -s scripts/ci -p 'test_*.py'
export HTTPS_PROXY="${HORIZON_HTTPS_PROXY:-}"
cargo horizon-mod check
cargo fetch --locked
cargo fmt --check
cargo test --offline
cargo test --manifest-path src/opus-rs/Cargo.toml --offline
cargo clippy --offline --all-targets -- -D warnings
cargo horizon-mod check
toolchain=$(python3 -c 'import json; print(json.load(open(".horizon/sdk/sdk.json"))["toolchain"]["rust"])')
rustup which --toolchain "$toolchain" rustc >/dev/null 2>&1 || rustup toolchain install "$toolchain" --profile minimal
rustup target add wasm32-unknown-unknown --toolchain "$toolchain"
cargo horizon-mod build
python3 scripts/ci/check_lock_pins.py
cargo horizon-mod check target/horizon-mod/voice_chat.hmod --json
sha256sum target/horizon-mod/voice_chat.hmod
git diff --check

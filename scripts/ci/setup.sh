#!/usr/bin/env bash
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$ROOT"

project_pin=$(python3 -c 'import tomllib; print(tomllib.load(open("horizon-mod.toml", "rb"))["native"]["horizon"])')
request=${SDK_REQUEST:-$project_pin}
resolution=$(python3 scripts/ci/resolve_sdk.py "$request" --metadata)
pin=$(python3 -c 'import json, sys; print(json.load(sys.stdin)["sha"])' <<<"$resolution")
[[ "$pin" =~ ^[0-9a-f]{40}$ ]]
mkdir -p "$ROOT/.horizon"
printf '%s\n' "$pin" > "$ROOT/.horizon/sdk-pin-$request"
printf '%s\n' "$resolution" > "$ROOT/.horizon/sdk-release-$request.json"

export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
rustup target add wasm32-unknown-unknown
rustup component add rustfmt clippy
marker="$CARGO_HOME/.horizon-mod-pin"
current=""
if [[ -f "$marker" ]]; then
    current=$(<"$marker")
fi

if [[ ! -x "$CARGO_HOME/bin/cargo-horizon-mod" || "$current" != "$pin" ]]; then
    # Build outside the cached directories: only the installed binary is reused.
    tooling=$(mktemp -d)
    trap 'rm -rf -- "${tooling:?}"' EXIT
    cargo install --force --locked --git https://github.com/horizon-rust/horizon --rev "$pin" \
        --target-dir "$tooling" cargo-horizon-mod
    printf '%s\n' "$pin" > "$marker"
fi
rm -rf -- "${CARGO_HOME:?}/git/checkouts"

[[ -x "$CARGO_HOME/bin/cargo-horizon-mod" ]]
if [[ "$pin" == "$project_pin" ]]; then
    export HTTPS_PROXY="${HORIZON_HTTPS_PROXY:-}"
    cargo horizon-mod update --horizon "$project_pin"
    cargo horizon-mod check
fi
printf 'cargo-horizon-mod pinned to %s\n' "$pin"

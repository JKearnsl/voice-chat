#!/usr/bin/env bash
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$ROOT"

: "${RELEASE_NOTES:?Set RELEASE_NOTES when starting the manual release pipeline}"
: "${MINISIGN_SECRET_KEY:?Set MINISIGN_SECRET_KEY to the minisign secret key or its file path}"
[[ -f minisign.pub ]]
command -v minisign >/dev/null

notes=$(mktemp)
key_file=""
cleanup() {
    rm -f "$notes"
    if [[ -n "$key_file" ]]; then
        rm -f "$key_file"
    fi
}
trap cleanup EXIT

if [[ -f "$MINISIGN_SECRET_KEY" ]]; then
    key_path=$MINISIGN_SECRET_KEY
else
    if [[ "$MINISIGN_SECRET_KEY" == *[[:space:]]* ]]; then
        printf 'MINISIGN_SECRET_KEY must be the single-line secret key or a file path\n' >&2
        exit 1
    fi
    key_file=$(mktemp)
    chmod 600 "$key_file"
    printf 'untrusted comment: Voice Chat release signing key\n%s\n' "$MINISIGN_SECRET_KEY" > "$key_file"
    key_path=$key_file
fi

scripts/ci/verify.sh

version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["package"]["version"])')
manifest_version=$(python3 -c 'import tomllib; print(tomllib.load(open("horizon-mod.toml", "rb"))["version"])')
sdk=$(python3 -c 'import tomllib; print(tomllib.load(open("horizon-mod.toml", "rb"))["native"]["horizon"])')
[[ "$version" == "$manifest_version" ]]

if gh release view "v$version" --repo JKearnsl/voice-chat >/dev/null 2>&1; then
    printf 'Release v%s already exists\n' "$version" >&2
    exit 1
fi

package=target/horizon-mod/voice_chat.hmod
signature="$package.minisig"
rm -f "$signature"
minisign -S -s "$key_path" -m "$package" -x "$signature" -c "Voice Chat $version package"
public_key=$(sed -n '2p' minisign.pub)
[[ -n "$public_key" ]]
report=$(cargo horizon-mod check "$package" --key "$public_key" --signature "$signature" --json)
python3 -c 'import json, sys; result = json.load(sys.stdin); assert result.get("ok") and result["report"].get("signed"), result' <<<"$report"
printf '%s\n' "$report"

sha256=$(sha256sum "$package" | cut -d' ' -f1)
{
    printf '%s\n\n' "$RELEASE_NOTES"
    printf 'Built against Horizon SDK `%s`.\n\n' "$sdk"
    printf 'Verified with engine and Opus tests, Clippy, and package validation.\n'
    printf 'Live server and audio E2E verification must be completed before running this pipeline.\n\n'
    if [[ -n "${CI_PIPELINE_URL:-}" ]]; then
        printf 'GitLab pipeline: %s\n' "$CI_PIPELINE_URL"
    fi
    if [[ -n "${CI_JOB_URL:-}" ]]; then
        printf 'GitLab release job: %s\n' "$CI_JOB_URL"
    fi
    if [[ -n "${CI_PIPELINE_URL:-}" || -n "${CI_JOB_URL:-}" ]]; then
        printf '\n'
    fi
    printf 'Signed with minisign (`voice_chat.hmod.minisig`). Public key: `%s`\n\n' "$public_key"
    printf 'SHA-256: `%s`\n' "$sha256"
} > "$notes"

gh release create "v$version" "$package" "$signature" \
    --repo JKearnsl/voice-chat --target "$(git rev-parse HEAD)" \
    --title "Voice Chat $version" --notes-file "$notes"

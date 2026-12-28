#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

for command in cargo git openspec node rg rustc; do
    if ! command -v "$command" >/dev/null 2>&1; then
        printf 'error: repository quality gate requires %s on PATH\n' "$command" >&2
        exit 1
    fi
done

host_target="$(rustc -vV | awk '/^host: / { print $2 }')"
if [[ -z "$host_target" ]]; then
    printf 'error: could not resolve the host Rust target\n' >&2
    exit 1
fi
quality_target_dir="${ALAN_QUALITY_TARGET_DIR:-$ROOT/target/quality-gate}"
# Keep intermediate output within the same quality isolation boundary.
export CARGO_BUILD_BUILD_DIR="$quality_target_dir"
# Quality-gate builds are verification outputs (not iterative dev loops);
# disabling incremental artifacts matches CI/task builds, maximizes sccache
# reuse across worktrees, and keeps per-worktree target/quality-gate compact.
export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"
# shellcheck source=scripts/cargo-cli-output.sh
source "$ROOT/scripts/cargo-cli-output.sh"
if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    alan_cli_build_lease "$ROOT" "$quality_target_dir" quality "$ROOT/scripts/check-quality.sh"
fi
alan_binary="$quality_target_dir/$host_target/debug/alan"
export CARGO_BUILD_TARGET="$host_target"
export CARGO_TARGET_DIR="$quality_target_dir"

# Phase 1: independent static checks and script tests.
(cd "$ROOT" && node scripts/static-checks.mjs)

# Phase 2: Cargo quality & standalone CLI packaging checks.
"$ROOT/scripts/check-rust-quality.sh"
cargo build --locked -p alan --bin alan
"$ROOT/scripts/check-standalone-cli.sh" "$alan_binary"
# Exercise packaging without rebuilding an optimized binary in the PR gate.
ALAN_STANDALONE_TARGET_DIR="$quality_target_dir" \
ALAN_CLI_SOURCE="$alan_binary" \
ALAN_RELEASE_BINARY="$alan_binary" \
ALAN_BUILD_PROFILE=debug \
ALAN_SKIP_BUILD=1 \
    "$ROOT/scripts/test-standalone-cli-distribution.sh"

printf 'Repository quality gate passed.\n'

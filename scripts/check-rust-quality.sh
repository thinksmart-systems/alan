#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

source "$ROOT/scripts/cargo-cli-output.sh"
if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    alan_cli_build_lease "$ROOT" "$(alan_cli_target_dir "$ROOT")" checkout "$ROOT/scripts/check-rust-quality.sh"
fi

if [[ "${ALAN_RUST_QUALITY_SKIP_FMT:-0}" != "1" ]]; then
    cargo fmt --all -- --check
    cargo fmt --manifest-path apps/alan-gui/Cargo.toml --all -- --check
    cargo fmt --manifest-path apps/alan-comp/Cargo.toml --all -- --check
fi
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo clippy --locked -p alan --no-default-features --lib --bins -- -D warnings
if [[ "${ALAN_RUST_QUALITY_SKIP_DOC:-0}" != "1" ]]; then
    RUSTDOCFLAGS='-D warnings' cargo doc --locked --workspace --all-features --no-deps \
        --document-private-items
fi

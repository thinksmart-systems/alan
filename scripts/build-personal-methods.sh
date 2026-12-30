#!/usr/bin/env bash
# Build a local Quartermaster package without installing or enabling it.
set -euo pipefail
out="${1:?Give an unused output directory ending in /personal-methods}"
[[ "$(basename "$out")" == personal-methods && ! -e "$out" ]]
root="$(git rev-parse --show-toplevel)"
src="$root/apps/alan-gui/src/method"
ALAN_METHOD_RUST_SYSROOT="$(rustup run stable rustc --print sysroot)"
export ALAN_METHOD_RUST_SYSROOT
test -d "$ALAN_METHOD_RUST_SYSROOT/lib/rustlib/wasm32-unknown-unknown/lib" || {
    echo "Install the Rust wasm32-unknown-unknown target for stable." >&2
    exit 1
}
exe=$(cargo build --manifest-path "$src/Cargo.toml" --locked --profile method --message-format=json-render-diagnostics |
    node --input-type=module -e 'import {createInterface} from "node:readline";
    for await (const line of createInterface({input:process.stdin})) {
        const msg=JSON.parse(line);
        if (msg.executable && msg.target.name==="personal-method") console.log(msg.executable);
    }')
test -x "$exe"
test "$(wc -c < "$exe")" -le 4194304
mkdir -m 700 "$out"
install -m 600 "$src/alan-package.toml" "$out/alan-package.toml"
install -m 700 "$exe" "$out/personal-method"

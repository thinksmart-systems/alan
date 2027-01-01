#!/usr/bin/env bash
# Build a local Quartermaster package without installing or enabling it.
set -euo pipefail
out="${1:?Give an unused output directory ending in /personal-methods}"
[[ "$(basename "$out")" == personal-methods && ! -e "$out" ]]
out="${out%/}"
owner="$out-workshop"
[[ ! -e "$owner" ]]
root="$(git rev-parse --show-toplevel)"
src="$root/apps/alan-gui/src/method"
ALAN_METHOD_RUST_SYSROOT="$(rustup run stable rustc --print sysroot)"
export ALAN_METHOD_RUST_SYSROOT
test -d "$ALAN_METHOD_RUST_SYSROOT/lib/rustlib/wasm32-unknown-unknown/lib" || {
    echo "Install the Rust wasm32-unknown-unknown target for stable." >&2
    exit 1
}
exe=$(cargo build --manifest-path "$src/Cargo.toml" --bins --locked --profile method --message-format=json-render-diagnostics |
    node --input-type=module -e 'import {createInterface} from "node:readline";
    for await (const line of createInterface({input:process.stdin})) {
        const msg=JSON.parse(line);
        if (msg.executable && msg.target.name==="personal-method") console.log(msg.executable);
    }')
client="$(dirname "$exe")/personal-method-client"
test -x "$exe"
test -x "$client"
test "$(wc -c < "$client")" -le 4194304
# Quartermaster snapshots only the client. The operator starts the owner
# from a separate private directory and never grants the Agent that path.
mkdir -m 700 "$owner"
install -m 700 "$exe" "$owner/personal-method"
mkdir -m 700 "$out"
install -m 600 "$src/alan-package.toml" "$out/alan-package.toml"
install -m 700 "$client" "$out/personal-method"

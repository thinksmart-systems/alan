#!/usr/bin/env bash

alan_cli_build_lease() {
    local root target_dir="$2" purpose="$3" script="$4"
    root="$(git -C "$1" rev-parse --show-toplevel)"
    shift 4
    exec node "$root/scripts/build_artifacts.mjs" --owner "${ALAN_BUILD_OWNER:-$root}" \
        run --workspace "$root" --target-dir "$target_dir" --purpose "$purpose" \
        -- bash -euo pipefail -c 'source "$1" "${@:2}"' -- "$script" "$@"
}

# Cargo resolves config files and both target-dir environment spellings for us.
alan_cli_target_dir() {
    local root
    root="$(git -C "$1" rev-parse --show-toplevel)"
    cd "$root"
    if [[ -n "${ALAN_STANDALONE_TARGET_DIR:-}" ]]; then
        node -e 'console.log(require("node:path").resolve(process.argv[1]))' -- "$ALAN_STANDALONE_TARGET_DIR"
    else
        cargo metadata --manifest-path "$root/Cargo.toml" --locked --offline \
            --no-deps --format-version 1 \
            | node -e 'console.log(JSON.parse(require("node:fs").readFileSync(0)).target_directory)'
    fi
}

# Use the artifact from this invocation, including configured cross targets.
alan_build_cli() {
    local root target_dir="$2"
    root="$(git -C "$1" rev-parse --show-toplevel)"
    shift 2
    node "$root/scripts/build_artifacts.mjs" --owner "${ALAN_BUILD_OWNER:-$root}" \
        run --workspace "$root" --target-dir "$target_dir" -- \
        cargo build --manifest-path "$root/Cargo.toml" --locked -p alan --bin alan \
        --target-dir "$target_dir" --message-format=json-render-diagnostics "$@" \
        | node --input-type=module -e '
import {createInterface} from "node:readline";
const executables = new Set();
for await (const line of createInterface({input:process.stdin})) {
    const m = JSON.parse(line);
    if (m.reason === "compiler-artifact" && m.target?.name === "alan" &&
        m.target.kind?.includes("bin") && m.executable) executables.add(m.executable);
}
if (executables.size !== 1) throw Error("Cargo did not report exactly one Alan executable");
console.log([...executables][0]);'
}

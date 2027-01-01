#!/usr/bin/env bash
# Run once on native Linux per architecture. Ship the resulting directory
# unchanged to Host builds, offline Guest checks and operator provisioning.
set -euo pipefail
dest=${1:?output directory required}
arch=$(uname -m)
case "$(uname -s)-$arch" in Linux-x86_64|Linux-aarch64) ;; *) exit 2 ;; esac
version=$(awk -F'"' '/^channel = / {print $2}' rust-toolchain.toml)
target="$arch-unknown-linux-musl"
mkdir -p "$dest"
cargo build --locked --release -p alan-guest-mount --target "$target" \
    --target-dir "${CARGO_TARGET_DIR:-target}" --config "target.$target.linker=\"rust-lld\""
install -m 0555 "${CARGO_TARGET_DIR:-target}/$target/release/alan-guest-mount" "$dest/alan-guest-mount"
install -m 0555 "$(command -v busybox)" "$dest/busybox"
scripts/package-linux-guest-rust.sh "$dest/alan-rust.tgz" "$version"
printf '%s\n' "$(git rev-parse HEAD)" "$arch" "$version" > "$dest/revision"
(cd "$dest" && sha256sum revision alan-guest-mount busybox alan-rust.tgz > SHA256SUMS)

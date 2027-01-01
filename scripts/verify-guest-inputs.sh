#!/usr/bin/env bash
# Emit build variables only after all files, architecture, revision and
# toolchain version agree. The Host build also validates ELF headers.
set -euo pipefail
dest=$(cd "${1:?artifact directory required}" && pwd -P)
target=${2:?Host target required}
case "$target" in
  x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu|aarch64-apple-darwin) ;;
  *) echo "unsupported Guest Host target $target" >&2; exit 2 ;;
esac
arch=${target%%-*}
version=$(awk -F'"' '/^channel = / {print $2}' rust-toolchain.toml)
(cd "$dest" && shasum -a 256 revision alan-guest-mount busybox alan-rust.tgz | cmp - SHA256SUMS)
printf '%s\n' "$(git rev-parse HEAD)" "$arch" "$version" | cmp - "$dest/revision"
cat "$dest/SHA256SUMS" >&2
printf 'ALAN_REQUIRE_GUEST=1\nALAN_GUEST_MOUNT=%s/alan-guest-mount\n' "$dest"
if [[ "$target" == *-linux-gnu ]]; then
    printf 'ALAN_GUEST_BUSYBOX=%s/busybox\n' "$dest"
    printf 'ALAN_GUEST_RUST_SHA256=%s\n' "$(awk '$2=="alan-rust.tgz" {print $1}' "$dest/SHA256SUMS")"
fi

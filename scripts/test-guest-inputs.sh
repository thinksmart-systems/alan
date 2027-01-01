#!/usr/bin/env bash
# Execute the archive as the only root filesystem. A test inside the builder's
# own image can accidentally use its linker, loader or system libraries.
set -euo pipefail
archive=${1:?verified Rust archive required}
project=$(mktemp -d)
image=''
cleanup() {
    rm -rf "$project"
    if [[ -n "$image" ]]; then docker image rm "$image"; fi
}
trap cleanup EXIT
mkdir "$project/src"
printf '[package]\nname = "guest-probe"\nversion = "0.0.0"\nedition = "2024"\n' > "$project/Cargo.toml"
printf '#[test] fn guest_test() { assert_eq!(2 + 2, 4); }\n' > "$project/src/lib.rs"
image=$(docker image import "$archive")
scripts/require-linux-tests.sh docker run --rm --pull=never --network none --cap-drop=ALL --read-only \
    --security-opt no-new-privileges --user "$(id -u):$(id -g)" \
    --tmpfs /tmp:rw,mode=1777 --mount "type=bind,src=$project,dst=/workspace" \
    --workdir /workspace -e PATH=/opt/rust/bin:/usr/bin:/bin \
    -e HOME=/tmp -e CARGO_HOME=/workspace/.cache/cargo \
    "$image" /opt/rust/bin/cargo test --offline --lib -- --color never --exact guest_test

#!/bin/sh
# Opt-in experiment only. No Alan project, GUI automation, or guest authority.
set -eu
cd "$(dirname "$0")"
tmp=$(mktemp -d "${TMPDIR:-/tmp}/alan-live.XXXXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
check() {
    actual=$(shasum -a 256 "$1" | cut -d' ' -f1)
    [ "$actual" = "$2" ] || { echo "Unexpected $1 digest $actual" >&2; exit 1; }
}
case "${1:-}" in
  swap)
    archive=${NSH_ARCHIVE:-"$tmp/nsh.tar.gz"}
    if [ -z "${NSH_ARCHIVE:-}" ]; then
        curl -fsSL https://codeload.github.com/longbridge/nsh/tar.gz/b37923a203da0f683a1df173afa21bbe64fd7a97 -o "$archive"
    fi
    check "$archive" 7cad74b3dc656b0346dff64221202a66eca1c2dd89bad7d7d8f862b9ff3eb896
    mkdir -p "$tmp/ns-src" "$tmp/live/src"
    tar -xzf "$archive" -C "$tmp/ns-src" --strip-components=1
    cp probe.rs "$tmp/live/src/main.rs"
    cp probe.toml "$tmp/live/Cargo.toml"
    cp seed.tsx "$tmp/live/"
    export CARGO_TARGET_DIR="$tmp/target" CARGO_BUILD_BUILD_DIR="$tmp/target"
    export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 NSH_AGENT_BACKGROUND=1
    cd "$tmp/live"
    cargo generate-lockfile --offline
    shasum -a 256 Cargo.lock
    cargo run --locked --offline
    ;;
  sdk)
    runner=${NSH:-nsh}
    "$runner" --version
    cp -R actions adapted "$tmp/"
    cp -R adapted "$tmp/original"
    sdk=71b9c7f9a8fb0da115f4a69170136d0d18e2087a
    fetch() {
        if [ -n "${SDK_SRC:-}" ]; then
            cp "$SDK_SRC/src/behaviors/$1.ts" "$tmp/$2/$1.ts"
        else
            curl -fsSL "https://raw.githubusercontent.com/realmorrisliu/nsh-ui-sdk/$sdk/src/behaviors/$1.ts" -o "$tmp/$2/$1.ts"
        fi
        check "$tmp/$2/$1.ts" "$3"
    }
    fetch fuzzy actions ddacfd8fd63ff6e673778c2b966fbeeec5ce9ef604a4f0e42570049e03af2c9c
    fetch listbox actions ddec94692596e5440a83909452107dfd8ffdde4cc10f95a78313ee630ace2973
    fetch selection original b1d07d443fe0ff8deebf4c4c2eeeb44889fa293780d8a51555102e50dd3a9222
    sed -e 's/new Set(b)/new Set([...b])/' -e 's/additive ? anchor.base : \[\]/additive ? [...anchor.base] : []/' "$tmp/original/selection.ts" > "$tmp/adapted/selection.ts"
    export HOME="$tmp/home" NSH_AGENT_BACKGROUND=1
    mkdir "$HOME"
    cd "$tmp"
    run() { "$runner" test --offline --nshs --jobs 1 --reporter json "$1/app.test.ts"; }
    run actions
    if run original >failure.log 2>&1; then
        echo "The original selection tests now pass. Record the NSH version."
    else
        cat failure.log
        grep -q NSHS2001 failure.log
        grep -Fq 'readonly string[]' failure.log
    fi
    run adapted
    ;;
  *) echo "Use sh verify.sh swap | sdk" >&2; exit 2;;
esac

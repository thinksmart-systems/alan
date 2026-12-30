#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

fail() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

usage() {
    cat <<'EOF'
Usage: scripts/install-dev-cli.sh [OPTIONS]

Install a locally built Alan CLI binary to ${ALAN_DEV_BIN_DIR:-$HOME/.local/bin}/alan-dev
without touching ~/.local/bin/alan, /Applications/Alan.app, or user stores.

Options:
  --binary <path>   Explicit executable to install (overrides ALAN_DEV_SOURCE)
  --bin-dir <dir>   Destination bin directory (overrides ALAN_DEV_BIN_DIR)
  --build           Force rebuilding via cargo even if warm target binary exists
  --release         Use/build release profile instead of debug
  -h, --help        Show this help message
EOF
}

sha256_file() {
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    elif command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    else
        fail "neither shasum nor sha256sum is available on PATH"
    fi
}

binary_arg=""
has_binary_arg=0
bin_dir_arg=""
force_build=0
profile="${ALAN_DEV_PROFILE:-debug}"

while (($# > 0)); do
    case "$1" in
        --binary)
            (($# >= 2)) || fail "--binary requires a path argument"
            binary_arg="$2"
            has_binary_arg=1
            shift 2
            ;;
        --binary=*)
            binary_arg="${1#--binary=}"
            has_binary_arg=1
            shift
            ;;
        --bin-dir)
            (($# >= 2)) || fail "--bin-dir requires a directory argument"
            bin_dir_arg="$2"
            shift 2
            ;;
        --bin-dir=*)
            bin_dir_arg="${1#--bin-dir=}"
            shift
            ;;
        --build | --force-build)
            force_build=1
            shift
            ;;
        --release)
            profile="release"
            shift
            ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            fail "unknown argument: $1 (run with --help for usage)"
            ;;
    esac
done

if [[ "$profile" != "debug" && "$profile" != "release" ]]; then
    fail "ALAN_DEV_PROFILE must be debug or release (got: $profile)"
fi

if [[ -n "$bin_dir_arg" ]]; then
    install_dir="$bin_dir_arg"
elif [[ -n "${ALAN_DEV_BIN_DIR:-}" ]]; then
    install_dir="$ALAN_DEV_BIN_DIR"
else
    [[ -n "${HOME:-}" ]] || fail "HOME must be set when neither --bin-dir nor ALAN_DEV_BIN_DIR is provided"
    install_dir="$HOME/.local/bin"
fi

target_path="$install_dir/alan-dev"
libexec_dir="$install_dir/.alan-dev-libexec"
libexec_bin="$libexec_dir/alan"
provenance_path="$install_dir/.alan-dev-provenance.json"
legacy_dev_manifest="$install_dir/.alan-cli-manifest-dev"

validate_target_paths() {
    if [[ -d "$target_path" || -L "$target_path" ]]; then
        fail "refusing to overwrite non-regular path at $target_path"
    fi
    if [[ -L "$libexec_dir" || ( -e "$libexec_dir" && ! -d "$libexec_dir" ) ]]; then
        fail "refusing to use non-directory libexec path at $libexec_dir"
    fi
    if [[ -d "$libexec_bin" || -L "$libexec_bin" ]]; then
        fail "refusing to overwrite non-regular path at $libexec_bin"
    fi
    if [[ -d "$provenance_path" || -L "$provenance_path" ]]; then
        fail "refusing to overwrite non-regular provenance path at $provenance_path"
    fi
}

validate_target_paths

resolve_cargo_target_dir() {
    if [[ -n "${CARGO_TARGET_DIR:-}" ]]; then
        node -e 'process.stdout.write(require("node:path").resolve(process.argv[1]))' -- "$CARGO_TARGET_DIR"
        printf '\n'
        return 0
    fi
    if [[ -n "${CARGO_BUILD_TARGET_DIR:-}" ]]; then
        node -e 'process.stdout.write(require("node:path").resolve(process.argv[1]))' -- "$CARGO_BUILD_TARGET_DIR"
        printf '\n'
        return 0
    fi
    local meta_json resolved
    if ! meta_json="$(cd "$PROJECT_ROOT" && cargo metadata --manifest-path "$PROJECT_ROOT/Cargo.toml" --locked --offline --no-deps --format-version 1)"; then
        fail "failed to resolve Cargo target directory via cargo metadata"
    fi
    resolved="$(printf '%s' "$meta_json" | node -e '
const data = JSON.parse(require("node:fs").readFileSync(0, "utf8"));
if (!data || typeof data.target_directory !== "string" || !data.target_directory) {
  process.exit(1);
}
process.stdout.write(data.target_directory);
')" || fail "cargo metadata did not report a valid target_directory"
    printf '%s\n' "$resolved"
}

build_alan_cli_binary() {
    local target_dir="$1"
    local build_args=(
        build
        --manifest-path "$PROJECT_ROOT/Cargo.toml"
        --locked
        -p alan
        --bin alan
        --target-dir "$target_dir"
        --message-format=json-render-diagnostics
    )
    if [[ "$profile" == "release" ]]; then
        build_args+=(--release)
    fi
    printf 'Building local alan-dev binary (%s)...\n' "$profile" >&2
    local artifact_log built_bin
    artifact_log="$(mktemp "${TMPDIR:-/tmp}/alan-dev-build-json.XXXXXX")"
    if ! (cd "$PROJECT_ROOT" && cargo "${build_args[@]}") >"$artifact_log"; then
        rm -f "$artifact_log"
        fail "cargo build failed for alan-dev"
    fi
    if ! built_bin="$(node -e '
const fs = require("node:fs");
const lines = fs.readFileSync(process.argv[1], "utf8").split(/\r?\n/);
const executables = new Set();
for (const line of lines) {
  if (!line.trim()) continue;
  let msg;
  try {
    msg = JSON.parse(line);
  } catch {
    continue;
  }
  if (
    msg.reason === "compiler-artifact" &&
    msg.target &&
    msg.target.name === "alan" &&
    Array.isArray(msg.target.kind) &&
    msg.target.kind.includes("bin") &&
    typeof msg.executable === "string" &&
    msg.executable.length > 0
  ) {
    executables.add(msg.executable);
  }
}
if (executables.size !== 1) {
  process.stderr.write("error: Cargo did not report exactly one alan executable\n");
  process.exit(1);
}
process.stdout.write([...executables][0]);
' -- "$artifact_log")"; then
        rm -f "$artifact_log"
        fail "could not determine built alan executable from Cargo output"
    fi
    rm -f "$artifact_log"
    printf '%s\n' "$built_bin"
}

source_bin=""
if [[ "$has_binary_arg" == 1 ]]; then
    [[ -n "$binary_arg" ]] || fail "--binary path must not be empty"
    source_bin="$binary_arg"
elif [[ ${ALAN_DEV_SOURCE+x} ]]; then
    [[ -n "$ALAN_DEV_SOURCE" ]] || fail "ALAN_DEV_SOURCE is set but empty"
    source_bin="$ALAN_DEV_SOURCE"
else
    target_dir="$(resolve_cargo_target_dir)"
    if [[ -n "${CARGO_BUILD_TARGET:-}" ]]; then
        candidate="$target_dir/$CARGO_BUILD_TARGET/$profile/alan"
    else
        candidate="$target_dir/$profile/alan"
    fi

    if [[ "$force_build" == 0 && -f "$candidate" && ! -d "$candidate" && -x "$candidate" ]]; then
        source_bin="$candidate"
    else
        source_bin="$(build_alan_cli_binary "$target_dir")"
    fi
fi

[[ -e "$source_bin" ]] || fail "source binary does not exist: $source_bin"
[[ -f "$source_bin" && ! -d "$source_bin" ]] || fail "source binary is not a regular file: $source_bin"
[[ -x "$source_bin" ]] || fail "source binary is not executable: $source_bin"

mkdir -p "$install_dir"
install_lock="$install_dir/.alan-cli-install.lock"
mkdir "$install_lock" 2>/dev/null \
    || fail "installation lock exists at $install_lock; stop any installer before retrying"

stage_dir=""
cleanup() {
    [[ -z "$stage_dir" ]] || rm -rf "$stage_dir"
    rmdir "$install_lock" 2>/dev/null || true
}
trap cleanup EXIT

# Re-validate target paths under the install lock before mutating anything.
validate_target_paths

retire_legacy_dev_manifest=0
if [[ -e "$legacy_dev_manifest" || -L "$legacy_dev_manifest" ]]; then
    [[ -f "$legacy_dev_manifest" && ! -L "$legacy_dev_manifest" ]] \
        || fail "non-regular legacy receipt at $legacy_dev_manifest"
    legacy_entries=0
    legacy_digest=""
    while IFS='|' read -r entry_name entry_digest entry_extra || [[ -n "${entry_name:-}${entry_digest:-}${entry_extra:-}" ]]; do
        [[ -z "${entry_name:-}${entry_digest:-}${entry_extra:-}" ]] && continue
        if [[ "$entry_name" != "alan-dev" || ! "${entry_digest:-}" =~ ^[[:xdigit:]]{64}$ || -n "${entry_extra:-}" ]]; then
            fail "unsupported legacy receipt at $legacy_dev_manifest; run scripts/install-cli.sh first"
        fi
        legacy_entries=$((legacy_entries + 1))
        legacy_digest="$entry_digest"
    done <"$legacy_dev_manifest"
    if ((legacy_entries != 1)); then
        fail "invalid legacy receipt at $legacy_dev_manifest; run scripts/install-cli.sh first"
    fi
    if [[ -e "$target_path" ]]; then
        [[ -f "$target_path" && ! -L "$target_path" && "$(sha256_file "$target_path")" == "$legacy_digest" ]] \
            || fail "existing $target_path does not match legacy receipt $legacy_dev_manifest"
    fi
    retire_legacy_dev_manifest=1
fi

stage_dir="$(mktemp -d "$install_dir/.alan-dev-stage.XXXXXX")"

staged_libexec_dir="$stage_dir/.alan-dev-libexec"
staged_bin="$staged_libexec_dir/alan"
staged_wrapper="$stage_dir/alan-dev"
staged_prov="$stage_dir/.alan-dev-provenance.json"

mkdir -p "$staged_libexec_dir"
chmod 0755 "$staged_libexec_dir"
cp "$source_bin" "$staged_bin"
chmod 0755 "$staged_bin"

# Invoke the hidden sibling `alan` binary so argv[0] and current_exe() both end in
# `alan` (passing installation.rs's retired-name check and fileserver resolution)
# without touching ~/.local/bin/alan or user stores.
cat >"$staged_wrapper" <<'EOF'
#!/bin/sh
set -eu
self=$0
case "$self" in
    */*) ;;
    *) self=$(command -v -- "$self") ;;
esac
case "$self" in
    /*) ;;
    *) self=./$self ;;
esac
hops=0
while [ -L "$self" ] && [ "$hops" -lt 40 ]; do
    link=$(readlink "$self")
    case "$link" in
        /*) self=$link ;;
        *) self=$(dirname -- "$self")/$link ;;
    esac
    hops=$((hops + 1))
done
if [ -L "$self" ]; then
    printf 'error: too many symlink levels resolving %s\n' "$0" >&2
    exit 1
fi
dir=$(CDPATH='' cd -- "$(dirname -- "$self")" && pwd -P)
target="$dir/.alan-dev-libexec/alan"
if [ ! -f "$target" ] || [ -L "$target" ] || [ ! -x "$target" ]; then
    printf 'error: alan-dev backing binary is missing or invalid: %s\n' "$target" >&2
    exit 1
fi
exec "$target" ${1+"$@"}
EOF
chmod 0755 "$staged_wrapper"

if ! version_output="$("$staged_wrapper" --version 2>&1)"; then
    fail "staged alan-dev failed --version smoke check: $version_output"
fi
version_line="$(printf '%s\n' "$version_output" | awk 'NF { print; exit }')"
[[ -n "$version_line" ]] || fail "staged alan-dev produced empty --version output"

if ! about_output="$(NO_COLOR=1 "$staged_wrapper" about 2>&1)"; then
    fail "staged alan-dev failed subcommand smoke check (about): $about_output"
fi
[[ -n "$(printf '%s\n' "$about_output" | awk 'NF { print; exit }')" ]] \
    || fail "staged alan-dev produced empty subcommand output (about)"

wrapper_digest="$(sha256_file "$staged_wrapper")"
binary_digest="$(sha256_file "$staged_bin")"
git_commit="$(git -C "$PROJECT_ROOT" rev-parse --short=12 HEAD 2>/dev/null || printf 'unknown')"
installed_at="$(date -u +%Y-%m-%dT%H:%M:%SZ)"

ALAN_DEV_PROV_VERSION="$version_line" \
ALAN_DEV_PROV_SHA256="$wrapper_digest" \
ALAN_DEV_PROV_BINARY_SHA256="$binary_digest" \
ALAN_DEV_PROV_SOURCE="$source_bin" \
ALAN_DEV_PROV_COMMIT="$git_commit" \
ALAN_DEV_PROV_TIME="$installed_at" \
    node -e '
const fs = require("node:fs");
const payload = {
  schema_version: 1,
  binary: "alan-dev",
  version: process.env.ALAN_DEV_PROV_VERSION,
  sha256: process.env.ALAN_DEV_PROV_SHA256,
  binary_path: ".alan-dev-libexec/alan",
  binary_sha256: process.env.ALAN_DEV_PROV_BINARY_SHA256,
  source: process.env.ALAN_DEV_PROV_SOURCE,
  git_commit: process.env.ALAN_DEV_PROV_COMMIT,
  installed_at: process.env.ALAN_DEV_PROV_TIME,
};
fs.writeFileSync(process.argv[1], JSON.stringify(payload, null, 2) + "\n", "utf8");
' -- "$staged_prov"

# Publish backing binary first, then atomically swap the wrapper and provenance into place;
# never touches alan or user stores.
mkdir -p "$libexec_dir"
chmod 0755 "$libexec_dir"
mv -f "$staged_bin" "$libexec_bin"
mv -f "$staged_wrapper" "$target_path"
mv -f "$staged_prov" "$provenance_path"
if [[ "$retire_legacy_dev_manifest" == 1 ]]; then
    rm -f "$legacy_dev_manifest"
fi

# Post-install smoke checks on the published wrapper + backing binary.
"$target_path" --version >/dev/null || fail "installed alan-dev failed post-install --version check: $target_path"
NO_COLOR=1 "$target_path" about >/dev/null || fail "installed alan-dev failed post-install subcommand check (about): $target_path"

printf 'Installed alan-dev (%s, sha256=%s) to %s. Installed alan and user stores were left untouched.\n' \
    "$version_line" "${binary_digest:0:12}" "$target_path"

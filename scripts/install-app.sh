#!/usr/bin/env bash
set -euo pipefail

# One-step macOS installer for Alan.app + `alan` CLI symlink (M3-style dual install).
# Default installs `/Applications/Alan.app` and symlinks `~/.local/bin/alan` ->
# `/Applications/Alan.app/Contents/MacOS/alan`. Supports `--local` (builds from
# this checkout via scripts/assemble-macos-app.sh) and `--dry-run`.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

REPO="${ALAN_GITHUB_REPO:-thinksmart-systems/alan}"
APP_DIR="${ALAN_APP_DIR:-/Applications}"
BIN_DIR="${ALAN_BIN_DIR:-$HOME/.local/bin}"
BUNDLE_SRC="${ALAN_APP_BUNDLE:-$ROOT_DIR/apps/alan-gui/dist/Alan.app}"
USE_LOCAL=0
DRY_RUN=0
FORCE=0
BUILD_PROFILE="release"

usage() {
  cat <<'EOF'
Usage: install-app.sh [OPTIONS]

Install Alan.app and symlink the bundled `alan` CLI onto PATH.

Options:
  --local             Assemble Alan.app from the local checkout first
  --debug             Build debug profile when assembling locally
  --bundle <PATH>     Install from an existing Alan.app bundle path
  --app-dir <DIR>     Target Applications directory (default: /Applications)
  --bin-dir <DIR>     Target CLI symlink directory (default: ~/.local/bin)
  --dry-run           Print planned actions without modifying disk
  --force             Overwrite non-symlink destination CLI file
  -h, --help          Show this help message

Environment:
  ALAN_GITHUB_REPO    Source GitHub repository (default: thinksmart-systems/alan)
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --local)       USE_LOCAL=1; shift ;;
    --debug)       BUILD_PROFILE="debug"; shift ;;
    --bundle)      BUNDLE_SRC="${2:?--bundle requires path}"; shift 2 ;;
    --app-dir)     APP_DIR="${2:?--app-dir requires dir}"; shift 2 ;;
    --bin-dir)     BIN_DIR="${2:?--bin-dir requires dir}"; shift 2 ;;
    --dry-run)     DRY_RUN=1; shift ;;
    --force)       FORCE=1; shift ;;
    -h|--help)     usage; exit 0 ;;
    *)
      echo "error: unknown option: $1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

if [ "$(uname -s)" != "Darwin" ]; then
  echo "error: install-app.sh supports macOS only; use scripts/install.sh on Linux." >&2
  exit 1
fi

DEST_APP="$APP_DIR/Alan.app"
DEST_BIN="$BIN_DIR/alan"
CLI_IN_APP="$DEST_APP/Contents/Resources/bin/alan"

echo "Alan.app dual-mode installer (repo=$REPO)"
echo "  app target: $DEST_APP"
echo "  cli symlink: $DEST_BIN -> $CLI_IN_APP"

if [ "$DRY_RUN" = "1" ]; then
  if [ "$USE_LOCAL" = "1" ]; then
    echo "[dry-run] would run: ALAN_BUILD_PROFILE=$BUILD_PROFILE $SCRIPT_DIR/assemble-macos-app.sh"
  fi
  echo "[dry-run] would validate bundle at: $BUNDLE_SRC"
  echo "[dry-run] would install: $DEST_APP"
  echo "[dry-run] would link CLI: $DEST_BIN -> $CLI_IN_APP"
  exit 0
fi

if [ "$USE_LOCAL" = "1" ]; then
  ALAN_BUILD_PROFILE="$BUILD_PROFILE" "$SCRIPT_DIR/assemble-macos-app.sh"
fi

if [ ! -x "$BUNDLE_SRC/Contents/MacOS/Alan" ] || [ ! -x "$BUNDLE_SRC/Contents/Resources/bin/alan" ]; then
  echo "error: Alan.app bundle missing GUI/CLI binaries at $BUNDLE_SRC" >&2
  echo "hint: pass --local to build from source or --bundle <path-to-Alan.app>." >&2
  exit 1
fi

mkdir -p "$APP_DIR" "$BIN_DIR"
TMP_APP="$APP_DIR/.Alan.app.staging.$$"
rm -rf "$TMP_APP"
ditto "$BUNDLE_SRC" "$TMP_APP"
rm -rf "$DEST_APP"
mv "$TMP_APP" "$DEST_APP"

if [ -e "$DEST_BIN" ] && [ ! -L "$DEST_BIN" ] && [ "$FORCE" != "1" ]; then
  echo "error: $DEST_BIN exists and is not a symlink (re-run with --force to replace)." >&2
  exit 1
fi
ln -sfn "$CLI_IN_APP" "$DEST_BIN"

echo "Installed Alan.app -> $DEST_APP"
echo "Linked CLI -> $DEST_BIN"
case ":$PATH:" in
  *":$BIN_DIR:"*) ;;
  *) echo "Note: add $BIN_DIR to PATH in your shell profile to invoke \`alan\` directly." ;;
esac

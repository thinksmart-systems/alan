#!/usr/bin/env bash
set -euo pipefail

# Assemble a self-contained macOS Alan.app bundle containing both the Alan
# pure-Rust nsh GUI binary (`Contents/MacOS/Alan`) and the bundled `alan` CLI
# binary (`Contents/MacOS/alan`) for app-first `host serve` and terminal attach.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
GUI_DIR="$ROOT_DIR/apps/alan-gui"

ALAN_TARGET="${ALAN_TARGET:-aarch64-apple-darwin}"
ALAN_BUILD_PROFILE="${ALAN_BUILD_PROFILE:-release}"
ALAN_SKIP_BUILD="${ALAN_SKIP_BUILD:-0}"
ALAN_OUT_DIR="${ALAN_OUT_DIR:-$GUI_DIR/dist}"

VERSION="${ALAN_APP_VERSION:-$(python3 -c 'import sys, tomllib; print(tomllib.load(open(sys.argv[1],"rb"))["package"]["version"])' "$GUI_DIR/Cargo.toml")}"

case "$ALAN_BUILD_PROFILE" in
  release) CARGO_PROFILE_FLAG="--release"; PROFILE_SUBDIR="release" ;;
  debug)   CARGO_PROFILE_FLAG="";          PROFILE_SUBDIR="debug" ;;
  *)
    echo "error: invalid ALAN_BUILD_PROFILE '$ALAN_BUILD_PROFILE' (expected release or debug)" >&2
    exit 1
    ;;
esac

if [ "$ALAN_SKIP_BUILD" != "1" ]; then
  echo "Building alan CLI ($ALAN_BUILD_PROFILE, target=$ALAN_TARGET)..."
  (
    cd "$ROOT_DIR"
    cargo build --locked ${CARGO_PROFILE_FLAG:+$CARGO_PROFILE_FLAG} -p alan --bin alan --target "$ALAN_TARGET"
  )
  echo "Building Alan GUI ($ALAN_BUILD_PROFILE, target=$ALAN_TARGET)..."
  (
    cd "$GUI_DIR"
    cargo build --locked ${CARGO_PROFILE_FLAG:+$CARGO_PROFILE_FLAG} --target "$ALAN_TARGET"
  )
fi

CLI_TARGET_DIR="$(cd "$ROOT_DIR" && cargo metadata --no-deps --format-version 1 | python3 -c 'import sys,json; print(json.load(sys.stdin)["target_directory"])')"
GUI_TARGET_DIR="$(cd "$GUI_DIR" && cargo metadata --no-deps --format-version 1 | python3 -c 'import sys,json; print(json.load(sys.stdin)["target_directory"])')"

CLI_BIN="${ALAN_CLI_BIN:-$CLI_TARGET_DIR/$ALAN_TARGET/$PROFILE_SUBDIR/alan}"
GUI_BIN="${ALAN_GUI_BIN:-$GUI_TARGET_DIR/$ALAN_TARGET/$PROFILE_SUBDIR/alan-gui}"

if [ ! -x "$CLI_BIN" ]; then
  echo "error: alan CLI binary not found at $CLI_BIN" >&2
  exit 1
fi
if [ ! -x "$GUI_BIN" ]; then
  echo "error: alan-gui binary not found at $GUI_BIN" >&2
  exit 1
fi

mkdir -p "$ALAN_OUT_DIR"
APP_BUNDLE="$ALAN_OUT_DIR/Alan.app"
rm -rf "$APP_BUNDLE"
mkdir -p "$APP_BUNDLE/Contents/MacOS" "$APP_BUNDLE/Contents/Resources/nsh"

cp "$GUI_BIN" "$APP_BUNDLE/Contents/MacOS/Alan"
cp "$CLI_BIN" "$APP_BUNDLE/Contents/MacOS/alan"
chmod 755 "$APP_BUNDLE/Contents/MacOS/Alan" "$APP_BUNDLE/Contents/MacOS/alan"

cat >"$APP_BUNDLE/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleExecutable</key>
  <string>Alan</string>
  <key>CFBundleIdentifier</key>
  <string>systems.thinksmart.alan</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Alan</string>
  <key>CFBundleDisplayName</key>
  <string>Alan</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.developer-tools</string>
  <key>LSMinimumSystemVersion</key>
  <string>14.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
EOF
/usr/bin/plutil -lint "$APP_BUNDLE/Contents/Info.plist" >/dev/null

python3 - "$GUI_DIR/nsh.json" "$APP_BUNDLE/Contents/Resources/nsh/app.json" "$VERSION" <<'PY'
import json, pathlib, sys
src, dst, version = sys.argv[1:]
doc = json.loads(pathlib.Path(src).read_text(encoding="utf-8"))
doc["version"] = version
pathlib.Path(dst).write_text(json.dumps(doc, indent=2) + "\n", encoding="utf-8")
PY

if [ -n "${ALAN_CODESIGN_IDENTITY:-}" ]; then
  echo "Signing Alan.app with identity: $ALAN_CODESIGN_IDENTITY"
  codesign --force --options runtime --timestamp --sign "$ALAN_CODESIGN_IDENTITY" "$APP_BUNDLE/Contents/MacOS/alan"
  codesign --force --options runtime --timestamp --sign "$ALAN_CODESIGN_IDENTITY" "$APP_BUNDLE/Contents/MacOS/Alan"
  codesign --force --options runtime --timestamp --sign "$ALAN_CODESIGN_IDENTITY" "$APP_BUNDLE"
else
  codesign --force --deep --sign - "$APP_BUNDLE" >/dev/null 2>&1 || true
fi

echo "Assembled $APP_BUNDLE (version=$VERSION)"

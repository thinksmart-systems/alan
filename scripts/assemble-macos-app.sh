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
ALAN_SKIP_CLI_BUILD="${ALAN_SKIP_CLI_BUILD:-0}"
ALAN_SKIP_GUI_BUILD="${ALAN_SKIP_GUI_BUILD:-0}"
ALAN_OUT_DIR="${ALAN_OUT_DIR:-$GUI_DIR/dist}"
ALAN_REQUIRE_NOTARIZE="${ALAN_REQUIRE_NOTARIZE:-0}"
ALAN_APP_SIGN_PROOF_OUT="${ALAN_APP_SIGN_PROOF_OUT:-}"

VERSION="${ALAN_APP_VERSION:-$(python3 -c 'import sys, tomllib; print(tomllib.load(open(sys.argv[1],"rb"))["package"]["version"])' "$GUI_DIR/Cargo.toml")}"
BUNDLE_VERSION="${VERSION%%-*}"
if [ -z "$BUNDLE_VERSION" ]; then
  BUNDLE_VERSION="$VERSION"
fi

case "$ALAN_BUILD_PROFILE" in
  release) CARGO_PROFILE_FLAG="--release"; PROFILE_SUBDIR="release" ;;
  debug)   CARGO_PROFILE_FLAG="";          PROFILE_SUBDIR="debug" ;;
  *)
    echo "error: invalid ALAN_BUILD_PROFILE '$ALAN_BUILD_PROFILE' (expected release or debug)" >&2
    exit 1
    ;;
esac

if [ "$ALAN_SKIP_BUILD" != "1" ]; then
  if [ "$ALAN_SKIP_CLI_BUILD" != "1" ]; then
    echo "Building alan CLI ($ALAN_BUILD_PROFILE, target=$ALAN_TARGET)..."
    (
      cd "$ROOT_DIR"
      cargo build --locked ${CARGO_PROFILE_FLAG:+$CARGO_PROFILE_FLAG} -p alan --bin alan --target "$ALAN_TARGET"
    )
  fi
  if [ "$ALAN_SKIP_GUI_BUILD" != "1" ]; then
    echo "Building Alan GUI ($ALAN_BUILD_PROFILE, target=$ALAN_TARGET)..."
    (
      cd "$GUI_DIR"
      cargo build --locked ${CARGO_PROFILE_FLAG:+$CARGO_PROFILE_FLAG} --target "$ALAN_TARGET"
    )
  fi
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
mkdir -p "$APP_BUNDLE/Contents/MacOS" "$APP_BUNDLE/Contents/Resources/nsh" "$APP_BUNDLE/Contents/Resources/bin"

cp "$GUI_BIN" "$APP_BUNDLE/Contents/MacOS/Alan"
cp "$CLI_BIN" "$APP_BUNDLE/Contents/Resources/bin/alan"
chmod 755 "$APP_BUNDLE/Contents/MacOS/Alan" "$APP_BUNDLE/Contents/Resources/bin/alan"

cat >"$APP_BUNDLE/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleExecutable</key>
  <string>Alan</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundleIconName</key>
  <string>AppIcon</string>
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
  <string>${BUNDLE_VERSION}</string>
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

ICON_BUNDLE="$GUI_DIR/assets/AppIcon.icon"
ICON_MASTER_PNG="$ICON_BUNDLE/Assets/alan-mascot.png"
if xcrun --find actool >/dev/null 2>&1 && [ -d "$ICON_BUNDLE" ]; then
  icon_plist_tmp="$(mktemp "${TMPDIR:-/tmp}/alan-icon-plist.XXXXXX")"
  if ! xcrun actool "$ICON_BUNDLE" \
    --compile "$APP_BUNDLE/Contents/Resources" \
    --output-format human-readable-text \
    --notices --warnings --errors \
    --output-partial-info-plist "$icon_plist_tmp" \
    --app-icon AppIcon \
    --include-all-app-icons \
    --enable-on-demand-resources NO \
    --development-region en \
    --target-device mac \
    --minimum-deployment-target 14.0 \
    --platform macosx; then
    echo "warning: actool failed compiling $ICON_BUNDLE; falling back to iconutil" >&2
  fi
  rm -f "$icon_plist_tmp"
fi

if [ ! -f "$APP_BUNDLE/Contents/Resources/AppIcon.icns" ] && [ -f "$ICON_MASTER_PNG" ]; then
  iconset_tmp="$(mktemp -d "${TMPDIR:-/tmp}/alan-iconset.XXXXXX")/AppIcon.iconset"
  mkdir -p "$iconset_tmp"
  for spec in \
    "16 icon_16x16.png" \
    "32 icon_16x16@2x.png" \
    "32 icon_32x32.png" \
    "64 icon_32x32@2x.png" \
    "128 icon_128x128.png" \
    "256 icon_128x128@2x.png" \
    "256 icon_256x256.png" \
    "512 icon_256x256@2x.png" \
    "512 icon_512x512.png" \
    "1024 icon_512x512@2x.png"; do
    sz="${spec%% *}"
    out_name="${spec#* }"
    sips -z "$sz" "$sz" "$ICON_MASTER_PNG" --out "$iconset_tmp/$out_name" >/dev/null
  done
  iconutil -c icns "$iconset_tmp" -o "$APP_BUNDLE/Contents/Resources/AppIcon.icns"
  rm -rf "$(dirname "$iconset_tmp")"
fi

if [ ! -s "$APP_BUNDLE/Contents/Resources/AppIcon.icns" ]; then
  echo "error: failed to generate AppIcon.icns in $APP_BUNDLE/Contents/Resources" >&2
  exit 1
fi

SIGN_IDENTITY="${ALAN_CODESIGN_IDENTITY:-${ALAN_SIGN_IDENTITY:-}}"
SIGN_KEYCHAIN="${ALAN_SIGN_KEYCHAIN:-}"

is_signed=false
is_notarized=false
notary_id=""
notary_status="none"
verify_out=""
details_out=""
stapler_out=""
spctl_out=""

if [ -n "$SIGN_IDENTITY" ] && [ "$SIGN_IDENTITY" != "-" ]; then
  echo "Signing Alan.app with identity: $SIGN_IDENTITY"
  keychain_args=()
  if [ -n "$SIGN_KEYCHAIN" ]; then
    keychain_args=(--keychain "$SIGN_KEYCHAIN")
  fi
  codesign --force --options runtime --timestamp "${keychain_args[@]}" --sign "$SIGN_IDENTITY" "$APP_BUNDLE/Contents/Resources/bin/alan"
  codesign --force --options runtime --timestamp "${keychain_args[@]}" --sign "$SIGN_IDENTITY" "$APP_BUNDLE/Contents/MacOS/Alan"
  codesign --force --options runtime --timestamp "${keychain_args[@]}" --sign "$SIGN_IDENTITY" "$APP_BUNDLE"
  verify_out="$(codesign --verify --deep --strict --verbose=2 "$APP_BUNDLE" 2>&1)"
  printf '%s\n' "$verify_out"
  details_out="$(codesign -dv --verbose=4 "$APP_BUNDLE" 2>&1)"
  is_signed=true

  if [ -n "${ALAN_NOTARY_KEY:-}" ] && [ -n "${ALAN_NOTARY_KEY_ID:-}" ] && [ -n "${ALAN_NOTARY_ISSUER:-}" ]; then
    notary_tmp="$(mktemp -d)"
    notary_zip="$notary_tmp/Alan-notarize.zip"
    notary_json="${ALAN_APP_NOTARY_JSON_OUT:-$notary_tmp/notary-app.json}"
    mkdir -p "$(dirname "$notary_json")"
    ditto -c -k --sequesterRsrc --keepParent "$APP_BUNDLE" "$notary_zip"
    echo "Submitting Alan.app to Apple notary service..."
    xcrun notarytool submit "$notary_zip" \
      --key "$ALAN_NOTARY_KEY" \
      --key-id "$ALAN_NOTARY_KEY_ID" \
      --issuer "$ALAN_NOTARY_ISSUER" \
      --wait \
      --output-format json > "$notary_json"
    parsed_notary="$(python3 - "$notary_json" <<'PY'
import json, pathlib, sys
raw = pathlib.Path(sys.argv[1]).read_text(encoding="utf-8", errors="replace")
start = raw.find("{")
if start < 0:
    raise SystemExit(f"notary output missing JSON: {raw!r}")
data = json.loads(raw[start:])
nid = str(data.get("id", ""))
status = str(data.get("status", ""))
print(nid)
print(status)
if status != "Accepted":
    raise SystemExit(f"Apple notarization failed for Alan.app: {data!r}")
PY
)"
    notary_id="$(printf '%s\n' "$parsed_notary" | sed -n '1p')"
    notary_status="$(printf '%s\n' "$parsed_notary" | sed -n '2p')"
    printf 'app notary id=%s status=%s\n' "$notary_id" "$notary_status"
    xcrun stapler staple "$APP_BUNDLE"
    stapler_out="$(xcrun stapler validate "$APP_BUNDLE" 2>&1)"
    printf '%s\n' "$stapler_out"
    spctl_out="$(spctl --assess --type execute --verbose=4 "$APP_BUNDLE" 2>&1)"
    printf '%s\n' "$spctl_out"
    is_notarized=true
    rm -rf "$notary_tmp"
  elif [ "$ALAN_REQUIRE_NOTARIZE" = "1" ]; then
    echo "error: ALAN_REQUIRE_NOTARIZE=1 set but App Store Connect notary credentials missing" >&2
    exit 1
  fi
else
  if [ "$ALAN_REQUIRE_NOTARIZE" = "1" ]; then
    echo "error: ALAN_REQUIRE_NOTARIZE=1 set but ALAN_CODESIGN_IDENTITY missing" >&2
    exit 1
  fi
  codesign --force --deep --sign - "$APP_BUNDLE" >/dev/null 2>&1 || true
  verify_out="$(codesign --verify --deep --strict --verbose=2 "$APP_BUNDLE" 2>&1 || true)"
  details_out="$(codesign -dv --verbose=4 "$APP_BUNDLE" 2>&1 || true)"
fi

if [ -n "$ALAN_APP_SIGN_PROOF_OUT" ]; then
  mkdir -p "$(dirname "$ALAN_APP_SIGN_PROOF_OUT")"
  {
    printf 'app=Alan.app\n'
    printf 'bundle_id=systems.thinksmart.alan\n'
    printf 'version=%s\n' "$VERSION"
    printf 'target=%s\n' "$ALAN_TARGET"
    printf 'identity=%s\n' "${SIGN_IDENTITY:--}"
    printf 'signed=%s\n' "$is_signed"
    printf 'notarized=%s\n' "$is_notarized"
    if [ -n "$notary_id" ]; then
      printf 'notary_id=%s\n' "$notary_id"
      printf 'notary_status=%s\n' "$notary_status"
    fi
    printf 'codesign_verify:\n%s\n' "$verify_out"
    printf 'codesign_details:\n%s\n' "$details_out"
    if [ -n "$stapler_out" ]; then
      printf 'stapler_validate:\n%s\n' "$stapler_out"
    fi
    if [ -n "$spctl_out" ]; then
      printf 'spctl_assess:\n%s\n' "$spctl_out"
    fi
  } > "$ALAN_APP_SIGN_PROOF_OUT"
fi

if [ -n "${ALAN_PACKAGE_ZIP_OUT:-}" ]; then
  mkdir -p "$(dirname "$ALAN_PACKAGE_ZIP_OUT")"
  rm -f "$ALAN_PACKAGE_ZIP_OUT" "${ALAN_PACKAGE_ZIP_OUT}.sha256"
  ditto -c -k --sequesterRsrc --keepParent "$APP_BUNDLE" "$ALAN_PACKAGE_ZIP_OUT"
  (
    cd "$(dirname "$ALAN_PACKAGE_ZIP_OUT")"
    shasum -a 256 "$(basename "$ALAN_PACKAGE_ZIP_OUT")" > "$(basename "$ALAN_PACKAGE_ZIP_OUT").sha256"
  )
  echo "Packaged zip: $ALAN_PACKAGE_ZIP_OUT"
fi

echo "Assembled $APP_BUNDLE (version=$VERSION)"

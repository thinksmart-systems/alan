#!/usr/bin/env bash
set -euo pipefail

# Assemble a self-contained macOS Alan.app bundle containing both the Alan
# pure-Rust nsh GUI binary (`Contents/MacOS/Alan`) and the bundled `alan` CLI
# binary (`Contents/Resources/bin/alan`) for app-first `host serve` and terminal attach.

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
ALAN_SKIP_NOTARIZE="${ALAN_SKIP_NOTARIZE:-0}"
ALAN_APP_SIGN_PROOF_OUT="${ALAN_APP_SIGN_PROOF_OUT:-}"
ALAN_BUILD_COMMIT="${ALAN_BUILD_COMMIT:-}"
if [ -n "$ALAN_BUILD_COMMIT" ] && [[ ! "$ALAN_BUILD_COMMIT" =~ ^[0-9a-fA-F]{7,40}$ ]]; then
  echo "error: invalid ALAN_BUILD_COMMIT '$ALAN_BUILD_COMMIT' (expected 7-40 hex chars)" >&2
  exit 1
fi

RAW_VERSION="${ALAN_APP_VERSION:-$(cargo metadata --manifest-path "$GUI_DIR/Cargo.toml" --no-deps --format-version 1 | jq -er '.packages[]|select(.name=="alan-gui")|.version')}"
# Keep Alan.app bundle metadata channel-neutral (base SemVer X.Y.Z and monotonic
# numeric CFBundleVersion) so notarized+stapled beta builds can be promoted
# byte-for-byte to Stable without re-signing or re-notarizing.
VERSION="${RAW_VERSION%%+*}"
VERSION="${VERSION%%-*}"
if [[ ! "$VERSION" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
  echo "error: invalid Alan.app base version '$VERSION' (from '$RAW_VERSION'; expected X.Y.Z)" >&2
  exit 1
fi
BUNDLE_VERSION="${ALAN_APP_BUNDLE_VERSION:-${GITHUB_RUN_NUMBER:-$VERSION}}"
if [[ ! "$BUNDLE_VERSION" =~ ^[0-9]+(\.[0-9]+){0,2}$ ]]; then
  echo "error: invalid CFBundleVersion '$BUNDLE_VERSION' (expected 1-3 dot-separated integers)" >&2
  exit 1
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

CLI_TARGET_DIR="$(cd "$ROOT_DIR" && cargo metadata --no-deps --format-version 1 | jq -er '.target_directory')"
GUI_TARGET_DIR="$(cd "$GUI_DIR" && cargo metadata --no-deps --format-version 1 | jq -er '.target_directory')"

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

BUILD_COMMIT_PLIST_ENTRY=""
if [ -n "$ALAN_BUILD_COMMIT" ]; then
  BUILD_COMMIT_PLIST_ENTRY=$'  <key>AlanBuildCommit</key>\n  <string>'"${ALAN_BUILD_COMMIT}"$'</string>\n'
fi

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
  <string>AppIcon.icns</string>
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
${BUILD_COMMIT_PLIST_ENTRY}  <key>LSApplicationCategoryType</key>
  <string>public.app-category.developer-tools</string>
  <key>LSMinimumSystemVersion</key>
  <string>14.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
EOF
/usr/bin/plutil -lint "$APP_BUNDLE/Contents/Info.plist" >/dev/null

jq --arg version "$VERSION" --arg build "$BUNDLE_VERSION" '
  .version = $version | if ($build|test("^[0-9]+$")) and ($build|tonumber > 0)
  then .build = ($build|tonumber) else . end
' "$GUI_DIR/nsh.json" > "$APP_BUNDLE/Contents/Resources/nsh/app.json"

# The 16/32 px slots use “a” and “a9”. macOS 27 adds the inset through 64 px,
# so keep these full bleed and omit the duplicate 16 pt @2x slot.
test -s "$GUI_DIR/assets/AppIcon.icns" || { echo "Missing or empty AppIcon.icns" >&2; exit 1; }
cp "$GUI_DIR/assets/AppIcon.icns" "$APP_BUNDLE/Contents/Resources/AppIcon.icns"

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

codesign_with_retry() {
  local target="$1"
  shift
  local attempt=1
  while true; do
    local err_file
    err_file="$(mktemp)"
    if codesign "$@" "$target" 2>"$err_file"; then
      rm -f "$err_file"
      return 0
    fi
    if [ "$attempt" -ge 3 ] || ! grep -qi "timestamp" "$err_file"; then
      cat "$err_file" >&2
      rm -f "$err_file"
      return 1
    fi
    echo "warning: codesign timestamp failed for $target, retry $attempt..." >&2
    rm -f "$err_file"
    attempt=$((attempt + 1))
    sleep $((attempt * 2))
  done
}

staple_with_retry() {
  local target="$1"
  local max_attempts="${ALAN_STAPLER_MAX_ATTEMPTS:-5}"
  local delay="${ALAN_STAPLER_RETRY_DELAY:-5}"
  local attempt=1
  while true; do
    local rc=0
    xcrun stapler staple "$target" && return 0 || rc=$?
    if [ "$attempt" -ge "$max_attempts" ]; then
      echo "error: xcrun stapler staple failed after ${attempt} attempts (last exit=${rc})" >&2
      return "$rc"
    fi
    # Apple CloudKit ticket propagation frequently returns transient exit code 65
    # immediately after notarytool reports Accepted; retry with exponential backoff.
    echo "warning: xcrun stapler staple exited ${rc} on attempt ${attempt}/${max_attempts}; retrying in ${delay}s..." >&2
    sleep "$delay"
    attempt=$((attempt + 1))
    delay=$((delay * 2))
  done
}

if [ "$ALAN_SKIP_NOTARIZE" = "1" ] && [ "$ALAN_REQUIRE_NOTARIZE" = "1" ]; then
  echo "error: ALAN_SKIP_NOTARIZE=1 cannot be combined with ALAN_REQUIRE_NOTARIZE=1" >&2
  exit 1
fi

if [ -n "$SIGN_IDENTITY" ] && [ "$SIGN_IDENTITY" != "-" ]; then
  echo "Signing Alan.app with identity: $SIGN_IDENTITY"
  keychain_args=()
  if [ -n "$SIGN_KEYCHAIN" ]; then
    keychain_args=(--keychain "$SIGN_KEYCHAIN")
  fi
  codesign_with_retry "$APP_BUNDLE/Contents/Resources/bin/alan" --force --options runtime --timestamp "${keychain_args[@]}" --sign "$SIGN_IDENTITY"
  codesign_with_retry "$APP_BUNDLE/Contents/MacOS/Alan" --force --options runtime --timestamp "${keychain_args[@]}" --sign "$SIGN_IDENTITY"
  codesign_with_retry "$APP_BUNDLE" --force --options runtime --timestamp "${keychain_args[@]}" --sign "$SIGN_IDENTITY"
  verify_out="$(codesign --verify --deep --strict --verbose=2 "$APP_BUNDLE" 2>&1)"
  printf '%s\n' "$verify_out"
  details_out="$(codesign -dv --verbose=4 "$APP_BUNDLE" 2>&1)"
  is_signed=true

  if [ "$ALAN_SKIP_NOTARIZE" = "1" ]; then
    echo "Skipping Alan.app notarization (ALAN_SKIP_NOTARIZE=1)."
  elif [ -n "${ALAN_NOTARY_KEY:-}" ] && [ -n "${ALAN_NOTARY_KEY_ID:-}" ] && [ -n "${ALAN_NOTARY_ISSUER:-}" ]; then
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
    parsed_notary="$(node "$SCRIPT_DIR/read-notary.mjs" "$notary_json"
)"
    notary_id="$(printf '%s\n' "$parsed_notary" | sed -n '1p')"
    notary_status="$(printf '%s\n' "$parsed_notary" | sed -n '2p')"
    printf 'app notary id=%s status=%s\n' "$notary_id" "$notary_status"
    staple_with_retry "$APP_BUNDLE"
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
    printf 'bundle_version=%s\n' "$BUNDLE_VERSION"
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

echo "Assembled $APP_BUNDLE (version=$VERSION, bundle_version=$BUNDLE_VERSION)"

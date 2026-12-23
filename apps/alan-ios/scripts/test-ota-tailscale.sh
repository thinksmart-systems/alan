#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
OTA_SCRIPT="$SCRIPT_DIR/ota-tailscale.sh"
TMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/alan-ios-ota-test.XXXXXX")"
trap 'rm -rf "$TMP_ROOT"' EXIT

fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
expect_fail() {
    local label="$1" expected="$2" out
    shift 2
    if out="$("$@" 2>&1)"; then fail "$label: expected failure '$expected', but succeeded"; fi
    [[ "$out" == *"$expected"* ]] || fail "$label: expected '$expected', got:\n$out"
}

# 1. --ipa + --generate-only happy path
dummy_ipa="$TMP_ROOT/input.ipa"
printf 'PK-dummy-ipa-payload' > "$dummy_ipa"
out_ipa="$TMP_ROOT/out-ipa"
"$OTA_SCRIPT" --ipa "$dummy_ipa" --out-dir "$out_ipa" --ts-fqdn "macbook.tail1234.ts.net" --generate-only >/dev/null
[[ -f "$out_ipa/alan-ios.ipa" && -f "$out_ipa/manifest.plist" && -f "$out_ipa/index.html" ]] || fail "missing generated files"
if command -v plutil >/dev/null 2>&1; then plutil -lint "$out_ipa/manifest.plist" >/dev/null; fi

python3 - "$out_ipa/manifest.plist" "$out_ipa/index.html" "$SCRIPT_DIR/../Cargo.toml" <<'PY'
import plistlib, re, sys
plist = plistlib.load(open(sys.argv[1], "rb"))
cargo_toml = open(sys.argv[3], encoding="utf-8").read()
expected_ver = re.search(r'^version\s*=\s*"([^"]+)"', cargo_toml, re.M).group(1)
item = plist["items"][0]
assert item["assets"][0] == {"kind": "software-package", "url": "https://macbook.tail1234.ts.net/alan-ios.ipa"}
assert item["metadata"] == {"bundle-identifier": "systems.thinksmart.alan.ios", "bundle-version": expected_ver, "kind": "software", "title": "Alan"}
html = open(sys.argv[2], encoding="utf-8").read()
assert "itms-services://?action=download-manifest&amp;url=https://macbook.tail1234.ts.net/manifest.plist" in html
assert "Surge" in html and "Iroh" in html
PY

# 2. XML escaping with special characters
out_esc="$TMP_ROOT/out-esc"
special_title='Alan & "Beta" <iOS>'\''s'
"$OTA_SCRIPT" --ipa "$dummy_ipa" --out-dir "$out_esc" --ts-fqdn "https://macbook.tail1234.ts.net/" \
    --title "$special_title" --version "1.2.3-rc1" --generate-only >/dev/null
if command -v plutil >/dev/null 2>&1; then plutil -lint "$out_esc/manifest.plist" >/dev/null; fi

python3 - "$out_esc/manifest.plist" "$out_esc/index.html" "$special_title" <<'PY'
import plistlib, sys
meta = plistlib.load(open(sys.argv[1], "rb"))["items"][0]["metadata"]
assert meta["title"] == sys.argv[3] and meta["bundle-version"] == "1.2.3-rc1"
assert "Alan &amp; &quot;Beta&quot; &lt;iOS&gt;&apos;s" in open(sys.argv[2], encoding="utf-8").read()
PY

# 3. --app packaging produces Payload/<App>.app inside zip
dummy_app="$TMP_ROOT/Alan.app"
mkdir -p "$dummy_app" && printf 'binary-placeholder' > "$dummy_app/alan-ios"
out_app="$TMP_ROOT/out-app"
"$OTA_SCRIPT" --app "$dummy_app" --out-dir "$out_app" --ts-fqdn "macbook.tail1234.ts.net" --generate-only >/dev/null
python3 - "$out_app/alan-ios.ipa" <<'PY'
import sys, zipfile
assert "Payload/Alan.app/alan-ios" in zipfile.ZipFile(sys.argv[1]).namelist()
PY

# 4. Fail-closed errors
expect_fail "missing mode" "choose one mode" "$OTA_SCRIPT" --ts-fqdn "macbook.tail1234.ts.net" --generate-only
expect_fail "missing ipa" ".ipa file not found" "$OTA_SCRIPT" --ipa "$TMP_ROOT/missing.ipa" --ts-fqdn "macbook.tail1234.ts.net" --generate-only
expect_fail "conflicting modes" "specify only one of" "$OTA_SCRIPT" --ipa "$dummy_ipa" --app "$dummy_app" --ts-fqdn "macbook.tail1234.ts.net" --generate-only
expect_fail "invalid fqdn" "invalid --ts-fqdn" "$OTA_SCRIPT" --ipa "$dummy_ipa" --ts-fqdn "bad/host?x=1" --generate-only
expect_fail "unknown option" "unknown option" "$OTA_SCRIPT" --bogus-flag
expect_fail "missing value" "missing value for --ipa" "$OTA_SCRIPT" --ipa

printf 'apps/alan-ios/scripts/ota-tailscale.sh self-tests passed.\n'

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

expected_ver="$(awk -F '"' '/^version *=/{print $2;exit}' "$SCRIPT_DIR/../Cargo.toml")"
plutil -convert json -o - "$out_ipa/manifest.plist" | jq -e --arg v "$expected_ver" '
  .items[0] | .assets[0] == {kind:"software-package",url:"https://macbook.tail1234.ts.net/alan-ios.ipa"} and
  .metadata == {"bundle-identifier":"systems.thinksmart.alan.ios","bundle-version":$v,kind:"software",title:"Alan"}' >/dev/null
for text in "itms-services://?action=download-manifest&amp;url=https://macbook.tail1234.ts.net/manifest.plist" Surge Iroh; do
    grep -Fq "$text" "$out_ipa/index.html"
done

# A shared Serve node must not send the installer to a different root handler.
out_path="$TMP_ROOT/out-path"
"$OTA_SCRIPT" --ipa "$dummy_ipa" --out-dir "$out_path" --ts-fqdn "node.example.ts.net" \
    --base-path /alan-ios-test --generate-only >/dev/null
grep -qF 'https://node.example.ts.net/alan-ios-test/alan-ios.ipa' "$out_path/manifest.plist" || fail "IPA prefix"
grep -qF 'https://node.example.ts.net/alan-ios-test/manifest.plist' "$out_path/index.html" || fail "manifest prefix"
expect_fail "path traversal" "invalid --base-path" "$OTA_SCRIPT" --ipa "$dummy_ipa" --ts-fqdn "node.example.ts.net" --base-path '/../other' --generate-only

# 2. XML escaping with special characters
out_esc="$TMP_ROOT/out-esc"
special_title='Alan & "Beta" <iOS>'\''s'
"$OTA_SCRIPT" --ipa "$dummy_ipa" --out-dir "$out_esc" --ts-fqdn "https://macbook.tail1234.ts.net/" \
    --title "$special_title" --version "1.2.3-rc1" --generate-only >/dev/null
if command -v plutil >/dev/null 2>&1; then plutil -lint "$out_esc/manifest.plist" >/dev/null; fi

plutil -convert json -o - "$out_esc/manifest.plist" | jq -e --arg title "$special_title" '.items[0].metadata| .title==$title and ."bundle-version"=="1.2.3-rc1"' >/dev/null
grep -qF 'Alan &amp; &quot;Beta&quot; &lt;iOS&gt;&apos;s' "$out_esc/index.html"

# 3. --app packaging produces Payload/<App>.app inside zip
dummy_app="$TMP_ROOT/Alan.app"
mkdir -p "$dummy_app" && printf 'binary-placeholder' > "$dummy_app/alan-ios"
out_app="$TMP_ROOT/out-app"
"$OTA_SCRIPT" --app "$dummy_app" --out-dir "$out_app" --ts-fqdn "macbook.tail1234.ts.net" --generate-only >/dev/null
unzip -Z1 "$out_app/alan-ios.ipa" | grep -Fx 'Payload/Alan.app/alan-ios' >/dev/null

# 4. Fail-closed errors
expect_fail "missing mode" "choose one mode" "$OTA_SCRIPT" --ts-fqdn "macbook.tail1234.ts.net" --generate-only
expect_fail "missing ipa" ".ipa file not found" "$OTA_SCRIPT" --ipa "$TMP_ROOT/missing.ipa" --ts-fqdn "macbook.tail1234.ts.net" --generate-only
expect_fail "conflicting modes" "specify only one of" "$OTA_SCRIPT" --ipa "$dummy_ipa" --app "$dummy_app" --ts-fqdn "macbook.tail1234.ts.net" --generate-only
expect_fail "invalid fqdn" "invalid --ts-fqdn" "$OTA_SCRIPT" --ipa "$dummy_ipa" --ts-fqdn "bad/host?x=1" --generate-only
expect_fail "unknown option" "unknown option" "$OTA_SCRIPT" --bogus-flag
expect_fail "missing value" "missing value for --ipa" "$OTA_SCRIPT" --ipa

# Check APNs build-mode validation without accessing the user's provisioning profiles.
expect_fail "unexpected APS environment" "invalid --aps-environment" "$OTA_SCRIPT" --build --aps-environment sandbox --generate-only
expect_fail "APS prebuilt input" "requires --build" "$OTA_SCRIPT" --ipa "$dummy_ipa" --aps-environment production --generate-only

# 5. Use only synthetic profiles and a stub security command. Exercise both
# auto-discovery and explicit profile validation without running a build.
(
    export HOME="$TMP_ROOT/home" PATH="$TMP_ROOT/bin:$PATH"
    profiles="$HOME/Library/MobileDevice/Provisioning Profiles"
    mkdir -p "$profiles" "$TMP_ROOT/bin"
    cat > "$TMP_ROOT/bin/security" <<'STUB'
#!/bin/sh
case "$1" in
    find-identity) echo '1) EF5C2CCB8965288CED56BC278E413D0DCD93EBC7 "Test Development"' ;;
    cms)
        env="$(basename "$4" .mobileprovision)"
        echo '<plist version="1.0"><dict><key>Entitlements</key><dict><key>application-identifier</key><string>TEAM.test.app</string>'
        if [ "$env" != none ]; then echo "<key>aps-environment</key><string>$env</string>"; fi
        echo '</dict><key>ProvisionedDevices</key><array><string>fixture</string></array><key>DeveloperCertificates</key><array><data>dGVzdCBjZXJ0aWZpY2F0ZQ==</data></array></dict></plist>' ;;
    *) exit 1 ;;
esac
STUB
    chmod +x "$TMP_ROOT/bin/security"
    sed -n '/^discover_profile() {/,/^}/p; /^prepare_profile_signing() {/,/^}/p' "$OTA_SCRIPT" > "$TMP_ROOT/profiles.sh"
    # shellcheck disable=SC1091
    source "$TMP_ROOT/profiles.sh"
    touch "$profiles"/{none,development,production}.mobileprovision
    ent="$TMP_ROOT/ent.plist"
    APS_ENVIRONMENT=production
    for env in none development; do
        expect_fail "profile $env" "must grant aps-environment=production" \
            prepare_profile_signing "$profiles/$env.mobileprovision" test.app "" "" "$ent"
    done
    for APS_ENVIRONMENT in production development; do
        selected="$(discover_profile test.app "" "")"
        expected="$profiles/$APS_ENVIRONMENT.mobileprovision"
        [[ "${selected%%$'\t'*}" == "$expected" ]] || fail "incorrect APNs profile selected"
        prepare_profile_signing "$expected" test.app "" "" "$ent" >/dev/null
        [[ "$(plutil -extract aps-environment raw -o - "$ent")" == "$APS_ENVIRONMENT" ]]
    done
)

printf 'apps/alan-ios/scripts/ota-tailscale.sh self-tests passed.\n'

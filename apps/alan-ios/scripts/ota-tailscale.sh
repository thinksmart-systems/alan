#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
CARGO_TOML="$APP_DIR/Cargo.toml"

MODE="" IPA_PATH="" APP_PATH="" OUT_DIR="/tmp/alan-ios-ota" TS_FQDN="" BASE_PATH=""
TITLE="Alan" VERSION="" BUNDLE_ID="systems.thinksmart.alan.ios"
TEAM_ID="" PROFILE_PATH="" SIGN_IDENTITY="" APS_ENVIRONMENT=""
GENERATE_ONLY=0 NO_SERVE=0 STAGE_DIR=""

cleanup() { if [[ -n "$STAGE_DIR" && -d "$STAGE_DIR" ]]; then rm -rf "$STAGE_DIR"; fi; }
trap cleanup EXIT
die() { printf 'error: %s\n' "$*" >&2; exit 1; }
req_val() { (( $2 >= 2 )) || die "missing value for $1"; }
set_mode() { [[ -z "$MODE" ]] || die "specify only one of --ipa, --app, or --build"; MODE="$1"; }

usage() {
    cat <<'EOF'
Usage: ota-tailscale.sh (--ipa <path> | --app <path> | --build) [options]
  --ipa <path> | --app <path> | --build   Input mode (existing .ipa, .app, or cargo build)
  --out-dir <dir>       Output dir (default: /tmp/alan-ios-ota)
  --ts-fqdn <fqdn>      Tailscale FQDN (auto-detected via tailscale status --json)
  --base-path /name     Generate URLs for a private subdirectory (--generate-only)
  --title <title>       Display title (default: Alan)
  --version <ver>       Version (default: from apps/alan-ios/Cargo.toml)
  --bundle-id <id>      CFBundleIdentifier (default: systems.thinksmart.alan.ios)
  --team-id <id>        Apple Team ID (auto-detected from profile when omitted)
  --profile <path>      .mobileprovision (auto-discovered locally when omitted)
  --aps-environment <env>  Require a development or production APNs profile (--build only)
  --sign-identity <id>  Codesigning identity (auto-discovered when omitted)
  --generate-only       Generate manifest.plist, index.html, and .ipa without serving
  --no-serve            Generate files and print tailscale serve command without starting it
EOF
}

xml_escape() {
    printf '%s' "$1" | sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g' -e 's/"/\&quot;/g' -e "s/'/\&apos;/g"
}

read_cargo_version() {
    awk '/^\[package\]/{p=1;next} /^\[/{p=0} p && /^version[[:space:]]*=/{gsub(/^version[[:space:]]*=[[:space:]]*"|".*$/,"");print;exit}' "$CARGO_TOML"
}

detect_ts_fqdn() {
    command -v tailscale >/dev/null 2>&1 || die "tailscale not found on PATH; pass --ts-fqdn <fqdn>"
    local raw
    raw="$(tailscale status --json | python3 -c 'import json,sys; print((json.load(sys.stdin).get("Self",{}).get("DNSName") or "").rstrip("."))')" \
        || die "failed to query tailscale status --json; pass --ts-fqdn <fqdn>"
    [[ -n "$raw" ]] || die "could not detect Tailscale MagicDNS FQDN; pass --ts-fqdn <fqdn>"
    printf '%s' "$raw"
}

validate_fqdn() {
    local fqdn="${1#https://}"
    fqdn="${fqdn#http://}"
    fqdn="${fqdn%/}"
    if [[ -z "$fqdn" || ! "$fqdn" =~ ^[A-Za-z0-9.-]+$ || "$fqdn" == .* || "$fqdn" == *. || "$fqdn" == *..* ]]; then
        die "invalid --ts-fqdn: '$1'"
    fi
    printf '%s' "$fqdn"
}

discover_profile() {
    python3 - "$1" "$2" "$3" "$APS_ENVIRONMENT" <<'PY'
import datetime, glob, hashlib, os, plistlib, re, subprocess, sys
bid, req_team, req_id, aps = sys.argv[1:5]
now, hits = datetime.datetime.now(datetime.timezone.utc), []
id_out = subprocess.check_output(["security", "find-identity", "-v", "-p", "codesigning"], stderr=subprocess.DEVNULL, text=True)
local_ids = set()
for line in id_out.splitlines():
    m = re.match(r'^\s*\d+\)\s+([0-9A-F]{40})\s+"([^"]+)"', line)
    if m and (not req_id or req_id.upper() == m.group(1) or req_id == m.group(2)):
        local_ids.add(m.group(1))
if not local_ids:
    sys.exit(1)
for d in ("~/Library/Developer/Xcode/UserData/Provisioning Profiles", "~/Library/MobileDevice/Provisioning Profiles"):
    for p in glob.glob(os.path.join(os.path.expanduser(d), "*.mobileprovision")):
        try:
            data = plistlib.loads(subprocess.check_output(["security", "cms", "-D", "-i", p], stderr=subprocess.DEVNULL))
        except Exception:
            continue
        if "iOS" not in (data.get("Platform") or ["iOS"]) or not (data.get("ProvisionedDevices") or data.get("ProvisionsAllDevices")):
            continue
        exp = data.get("ExpirationDate")
        if exp and (exp if exp.tzinfo else exp.replace(tzinfo=datetime.timezone.utc)) <= now:
            continue
        if not ({hashlib.sha1(c).hexdigest().upper() for c in (data.get("DeveloperCertificates") or [])} & local_ids):
            continue
        ent = data.get("Entitlements") or {}
        if aps and ent.get("aps-environment") != aps:
            continue
        app_id = ent.get("application-identifier", "")
        if "." not in app_id:
            continue
        team, pat = app_id.split(".", 1)
        if req_team and req_team not in (set(data.get("TeamIdentifier") or []) | {team}):
            continue
        exact = 2 if pat == bid else (1 if pat == "*" or (pat.endswith(".*") and bid.startswith(pat[:-1])) else 0)
        if not exact:
            continue
        c = data.get("CreationDate") or datetime.datetime.min
        hits.append((exact, c if c.tzinfo else c.replace(tzinfo=datetime.timezone.utc), p, team))
if not hits:
    sys.exit(1)
hits.sort(key=lambda x: (x[0], x[1]), reverse=True)
print(f"{hits[0][2]}\t{hits[0][3]}")
PY
}

prepare_profile_signing() {
    python3 - "$1" "$2" "$3" "$4" "$5" "$APS_ENVIRONMENT" <<'PY'
import datetime, hashlib, plistlib, re, subprocess, sys
prof, bid, req_team, req_id, ent_out, aps = sys.argv[1:7]
data = plistlib.loads(subprocess.check_output(["security", "cms", "-D", "-i", prof], stderr=subprocess.DEVNULL))
if "iOS" not in (data.get("Platform") or ["iOS"]):
    sys.exit("provisioning profile does not target iOS")
if not (data.get("ProvisionedDevices") or data.get("ProvisionsAllDevices")):
    sys.exit("provisioning profile is App Store / non-OTA (missing ProvisionedDevices or ProvisionsAllDevices)")
exp = data.get("ExpirationDate")
now = datetime.datetime.now(datetime.timezone.utc)
if exp and (exp if exp.tzinfo else exp.replace(tzinfo=datetime.timezone.utc)) <= now:
    sys.exit("provisioning profile is expired")
ent = dict(data.get("Entitlements") or {})
if aps and ent.get("aps-environment") != aps:
    sys.exit(f"provisioning profile must grant aps-environment={aps}")
app_id = ent.get("application-identifier", "")
if "." not in app_id:
    sys.exit("provisioning profile missing Entitlements.application-identifier")
team, pat = app_id.split(".", 1)
if req_team and req_team not in (set(data.get("TeamIdentifier") or []) | {team}):
    sys.exit(f"provisioning profile team '{team}' does not match --team-id '{req_team}'")
if not (pat == bid or pat == "*" or (pat.endswith(".*") and bid.startswith(pat[:-1]))):
    sys.exit(f"bundle-id '{bid}' does not match profile application-identifier '{app_id}'")
ent["application-identifier"] = f"{team}.{bid}"
if isinstance(ent.get("keychain-access-groups"), list):
    ent["keychain-access-groups"] = [
        f"{team}.{bid}" if g == f"{team}.*" or (g.startswith(f"{team}.") and g.endswith(".*") and bid.startswith(g[len(team) + 1 : -1])) else g
        for g in ent["keychain-access-groups"]
    ]
with open(ent_out, "wb") as f:
    plistlib.dump(ent, f)
allowed = {hashlib.sha1(c).hexdigest().upper() for c in (data.get("DeveloperCertificates") or [])}
out = subprocess.check_output(["security", "find-identity", "-v", "-p", "codesigning"], stderr=subprocess.DEVNULL, text=True)
cands = []
for line in out.splitlines():
    m = re.match(r'^\s*\d+\)\s+([0-9A-F]{40})\s+"([^"]+)"', line)
    if not m or m.group(1) not in allowed:
        continue
    sha, name = m.group(1), m.group(2)
    if req_id and req_id.upper() != sha and req_id != name:
        continue
    k = 2 if "Distribution" in name else (1 if "Development" in name else 0)
    cands.append((k, sha))
if not cands:
    sys.exit("no local codesigning identity matches profile DeveloperCertificates" + (f" and --sign-identity '{req_id}'" if req_id else ""))
cands.sort(reverse=True)
print(cands[0][1])
PY
}

package_app_to_ipa() {
    [[ -d "$1" ]] || die ".app bundle not found: $1"
    STAGE_DIR="$(mktemp -d "${TMPDIR:-/tmp}/alan-ios-ota-stage.XXXXXX")"
    mkdir -p "$STAGE_DIR/Payload"
    cp -R "$1" "$STAGE_DIR/Payload/"
    rm -f "$2"
    (cd "$STAGE_DIR" && zip -qry "$2" Payload)
}

build_and_package_ipa() {
    local dest_ipa="$1"
    [[ "$(uname -s)" == "Darwin" ]] || die "--build requires macOS with Xcode/codesign"
    for cmd in cargo codesign python3 security zip; do
        command -v "$cmd" >/dev/null 2>&1 || die "--build requires '$cmd' on PATH"
    done
    if [[ -z "$PROFILE_PATH" ]]; then
        local found
        found="$(discover_profile "$BUNDLE_ID" "$TEAM_ID" "$SIGN_IDENTITY")" || die "no matching valid OTA .mobileprovision for '$BUNDLE_ID'; pass --profile <path>"
        PROFILE_PATH="${found%%$'\t'*}"
        [[ -n "$TEAM_ID" ]] || TEAM_ID="${found#*$'\t'}"
    fi
    [[ -f "$PROFILE_PATH" ]] || die "provisioning profile not found: $PROFILE_PATH"

    STAGE_DIR="$(mktemp -d "${TMPDIR:-/tmp}/alan-ios-ota-stage.XXXXXX")"
    local app_bundle="$STAGE_DIR/Payload/Alan.app" entitlements="$STAGE_DIR/entitlements.plist"
    SIGN_IDENTITY="$(prepare_profile_signing "$PROFILE_PATH" "$BUNDLE_ID" "$TEAM_ID" "$SIGN_IDENTITY" "$entitlements")" \
        || die "failed to validate profile or match signing identity"

    local bin_path
    bin_path="$(IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-16.0}" cargo build --manifest-path "$CARGO_TOML" --release --target aarch64-apple-ios --message-format=json-render-diagnostics | python3 -c 'import json,sys; exes=[m["executable"] for line in sys.stdin if (m:=json.loads(line)).get("reason")=="compiler-artifact" and m.get("target",{}).get("name")=="alan-ios" and "bin" in m.get("target",{}).get("kind",[]) and m.get("executable")]; print(exes[-1] if exes else "")')"
    [[ -n "$bin_path" && -f "$bin_path" ]] || die "built binary not found in cargo artifact output"

    mkdir -p "$app_bundle"
    cp "$bin_path" "$app_bundle/alan-ios" && chmod 0755 "$app_bundle/alan-ios"
    cp "$PROFILE_PATH" "$app_bundle/embedded.mobileprovision"
    local icon_plist=""
    if [[ -f "$APP_DIR/assets/AppIcon60x60@2x.png" && -f "$APP_DIR/assets/AppIcon60x60@3x.png" ]]; then
        for icon in AppIcon60x60@2x.png AppIcon60x60@3x.png AppIcon76x76@2x.png AppIcon83.5x83.5@2x.png; do
            [[ -f "$APP_DIR/assets/$icon" ]] && cp "$APP_DIR/assets/$icon" "$app_bundle/"
        done
        icon_plist='<key>CFBundleIcons</key><dict><key>CFBundlePrimaryIcon</key><dict><key>CFBundleIconFiles</key><array><string>AppIcon60x60</string></array></dict></dict><key>CFBundleIcons~ipad</key><dict><key>CFBundlePrimaryIcon</key><dict><key>CFBundleIconFiles</key><array><string>AppIcon60x60</string><string>AppIcon76x76</string><string>AppIcon83.5x83.5</string></array></dict></dict>'
    fi
    cat > "$app_bundle/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleDisplayName</key><string>$(xml_escape "$TITLE")</string>
<key>CFBundleExecutable</key><string>alan-ios</string>
<key>CFBundleIdentifier</key><string>$(xml_escape "$BUNDLE_ID")</string>
<key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
<key>CFBundleName</key><string>$(xml_escape "$TITLE")</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$(xml_escape "$VERSION")</string>
<key>CFBundleVersion</key><string>$(xml_escape "$VERSION")</string>
<key>AlanOtaManifestURL</key><string>$(xml_escape "https://${TS_FQDN}${BASE_PATH}/manifest.plist")</string>
${icon_plist}
<key>LSRequiresIPhoneOS</key><true/><key>MinimumOSVersion</key><string>16.0</string>
<key>NSCameraUsageDescription</key><string>Scan pairing QR codes to connect Alan to your Mac or Linux host.</string>
<key>NSFaceIDUsageDescription</key><string>Authenticate with Face ID to approve sensitive Alan actions.</string>
<key>UIDeviceFamily</key><array><integer>1</integer><integer>2</integer></array>
<key>UILaunchScreen</key><dict/><key>UIRequiredDeviceCapabilities</key><array><string>arm64</string></array>
</dict></plist>
EOF
    codesign --force --sign "$SIGN_IDENTITY" --entitlements "$entitlements" --timestamp=none "$app_bundle"
    rm -f "$dest_ipa"
    (cd "$STAGE_DIR" && zip -qry "$dest_ipa" Payload)
}

while (( $# > 0 )); do
    case "$1" in
        --ipa) req_val "$1" "$#"; set_mode ipa; IPA_PATH="$2"; shift 2 ;;
        --app) req_val "$1" "$#"; set_mode app; APP_PATH="$2"; shift 2 ;;
        --build) set_mode build; shift ;;
        --out-dir) req_val "$1" "$#"; OUT_DIR="$2"; shift 2 ;;
        --ts-fqdn) req_val "$1" "$#"; TS_FQDN="$2"; shift 2 ;;
        --title) req_val "$1" "$#"; TITLE="$2"; shift 2 ;;
        --base-path)
            req_val "$1" "$#"
            [[ "$2" =~ ^/[A-Za-z0-9_-]+$ ]] || die "invalid --base-path: expected /name"
            BASE_PATH="$2"; shift 2 ;;
        --version) req_val "$1" "$#"; VERSION="$2"; shift 2 ;;
        --bundle-id) req_val "$1" "$#"; BUNDLE_ID="$2"; shift 2 ;;
        --team-id) req_val "$1" "$#"; TEAM_ID="$2"; shift 2 ;;
        --profile) req_val "$1" "$#"; PROFILE_PATH="$2"; shift 2 ;;
        --aps-environment)
            req_val "$1" "$#"
            case "$2" in
                development|production) APS_ENVIRONMENT="$2" ;;
                *) die "invalid --aps-environment: expected development or production" ;;
            esac
            shift 2 ;;
        --sign-identity) req_val "$1" "$#"; SIGN_IDENTITY="$2"; shift 2 ;;
        --generate-only) GENERATE_ONLY=1; NO_SERVE=1; shift ;;
        --no-serve) NO_SERVE=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) die "unknown option: $1 (use --help)" ;;
    esac
done

[[ -n "$MODE" ]] || die "choose one mode: --ipa <path>, --app <path>, or --build"
[[ -z "$APS_ENVIRONMENT" || "$MODE" == build ]] || die "--aps-environment requires --build"
[[ -z "$BASE_PATH" || "$GENERATE_ONLY" == 1 ]] || die "--base-path requires --generate-only"
[[ -n "$VERSION" ]] || VERSION="$(read_cargo_version)"
[[ -n "$VERSION" ]] || die "failed to read version from $CARGO_TOML; pass --version"
[[ -n "$TS_FQDN" ]] || TS_FQDN="$(detect_ts_fqdn)"
TS_FQDN="$(validate_fqdn "$TS_FQDN")"

mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"
DEST_IPA="$OUT_DIR/alan-ios.ipa"

case "$MODE" in
    ipa)
        [[ -f "$IPA_PATH" ]] || die ".ipa file not found: $IPA_PATH"
        src_abs="$(cd "$(dirname "$IPA_PATH")" && pwd)/$(basename "$IPA_PATH")"
        [[ "$src_abs" == "$DEST_IPA" ]] || cp "$IPA_PATH" "$DEST_IPA"
        ;;
    app) package_app_to_ipa "$APP_PATH" "$DEST_IPA" ;;
    build) build_and_package_ipa "$DEST_IPA" ;;
esac

IPA_URL="https://${TS_FQDN}${BASE_PATH}/alan-ios.ipa"
MANIFEST_URL="https://${TS_FQDN}${BASE_PATH}/manifest.plist"
PAGE_URL="https://${TS_FQDN}${BASE_PATH}/"
ITMS_URL="itms-services://?action=download-manifest&url=${MANIFEST_URL}"
ESC_IPA_URL="$(xml_escape "$IPA_URL")" ESC_BUNDLE_ID="$(xml_escape "$BUNDLE_ID")"
ESC_VERSION="$(xml_escape "$VERSION")" ESC_TITLE="$(xml_escape "$TITLE")"
ESC_ITMS_URL="$(xml_escape "$ITMS_URL")" ESC_MANIFEST_URL="$(xml_escape "$MANIFEST_URL")"

cat > "$OUT_DIR/manifest.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>items</key><array><dict>
<key>assets</key><array><dict><key>kind</key><string>software-package</string><key>url</key><string>${ESC_IPA_URL}</string></dict></array>
<key>metadata</key><dict><key>bundle-identifier</key><string>${ESC_BUNDLE_ID}</string><key>bundle-version</key><string>${ESC_VERSION}</string><key>kind</key><string>software</string><key>title</key><string>${ESC_TITLE}</string></dict>
</dict></array></dict></plist>
EOF

cat > "$OUT_DIR/index.html" <<EOF
<!doctype html>
<html lang="en"><head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Install ${ESC_TITLE} (${ESC_VERSION})</title>
<style>body{font-family:-apple-system,BlinkMacSystemFont,sans-serif;background:#0b0d11;color:#f3f5f8;margin:0;padding:32px 20px;display:flex;justify-content:center}main{max-width:420px;width:100%;background:#151922;border:1px solid #262c3a;border-radius:16px;padding:24px}h1{margin:0 0 8px;font-size:22px}p{color:#b6c0d2;line-height:1.5;font-size:14px}.btn{display:block;text-align:center;background:#3b82f6;color:#fff;text-decoration:none;font-weight:600;padding:14px 18px;border-radius:12px;margin:20px 0}code{color:#dce4f2;word-break:break-all}</style>
</head><body><main>
<h1>${ESC_TITLE}</h1>
<p>Version <code>${ESC_VERSION}</code> &middot; <code>${ESC_BUNDLE_ID}</code></p>
<a class="btn" href="${ESC_ITMS_URL}">Install ${ESC_TITLE} on iPhone</a>
<p>Open in Safari on iPhone while connected to Tailscale. After installing, you can switch back to Surge or your regular VPN — daily Alan Anywhere usage runs directly over Iroh <code>aP</code> without Tailscale.</p>
<p>Manifest: <code>${ESC_MANIFEST_URL}</code></p>
</main></body></html>
EOF

printf 'Generated OTA bundle in %s\n  manifest: %s\n  install:  %s\n' "$OUT_DIR" "$MANIFEST_URL" "$PAGE_URL"
if (( GENERATE_ONLY == 1 )); then exit 0; fi
if (( NO_SERVE == 1 )); then
    printf 'Run to host over Tailscale Serve:\n  tailscale serve --bg %q\n' "$OUT_DIR"
    exit 0
fi
command -v tailscale >/dev/null 2>&1 || die "tailscale not found on PATH"
tailscale serve --bg "$OUT_DIR"
printf 'Tailscale Serve is live. Open on iPhone Safari: %s\nStop later with: tailscale serve reset\n' "$PAGE_URL"

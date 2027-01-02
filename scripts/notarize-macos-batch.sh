#!/usr/bin/env bash
# Submit signed macOS CLI, Host, and Alan.app artifacts to Apple notarytool in
# parallel, wait on all three submission IDs concurrently, staple Alan.app with
# exponential backoff (handling transient CloudKit exit code 65), verify all
# signatures/tickets, write signing-proof-*.txt + notary-*.json in the exact
# schema expected by `alan-release manifest` and `promote-stable.yml`, and
# package the stapled Alan.app zip + .sha256 sidecar.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

usage() {
    cat <<'EOF'
Usage: scripts/notarize-macos-batch.sh [options]

Required options:
  --cli-binary <path>           Signed standalone CLI Mach-O binary
  --cli-proof-out <path>        Output signing-proof-<target>.txt
  --cli-notary-json-out <path>  Output notary-<target>.json
  --host-binary <path>          Signed standalone Host Mach-O binary
  --host-proof-out <path>       Output signing-proof-host-<target>.txt
  --host-notary-json-out <path> Output notary-host-<target>.json
  --app-bundle <path>           Signed Alan.app bundle directory
  --app-version <X.Y.Z>         Channel-neutral base SemVer for Alan.app proof
  --app-bundle-version <N>      Numeric CFBundleVersion for Alan.app proof
  --app-target <triple>         Target triple (e.g. aarch64-apple-darwin)
  --app-proof-out <path>        Output signing-proof-app-<target>.txt
  --app-notary-json-out <path>  Output notary-app-<target>.json
  --app-zip-out <path>          Output stapled Alan-<version>-<target>.zip
  --identity <id>               Developer ID Application identity
  --notary-key <path>           App Store Connect API .p8 key file
  --notary-key-id <id>          App Store Connect API Key ID
  --notary-issuer <uuid>        App Store Connect Issuer ID

Optional:
  --dry-run                     Validate inputs and print commands without calling xcrun
  -h, --help                    Show this help message
EOF
}

fail() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

compute_sha256() {
    local target="$1"
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$target" | awk '{print tolower($1)}'
    else
        sha256sum "$target" | awk '{print tolower($1)}'
    fi
}

emit_sanitized_err() {
    local err_file="$1"
    if [[ -s "$err_file" ]]; then
        if grep -qi "agreement" "$err_file"; then
            printf 'Apple notarization refused: the Developer Program agreement is missing or expired.\n' >&2
            printf 'Sign the current agreement at https://developer.apple.com/account and rerun.\n' >&2
        fi
        grep -v -e "BEGIN " -e "PRIVATE KEY" "$err_file" >&2 || true
    fi
}

staple_with_retry() {
    local target="$1"
    local max_attempts="${ALAN_STAPLER_MAX_ATTEMPTS:-5}"
    local delay="${ALAN_STAPLER_RETRY_DELAY:-5}"
    local attempt=1
    while true; do
        local rc=0
        xcrun stapler staple "$target" && return 0 || rc=$?
        if [[ "$attempt" -ge "$max_attempts" ]]; then
            printf 'error: xcrun stapler staple failed after %d attempts (last exit=%d)\n' "$attempt" "$rc" >&2
            return "$rc"
        fi
        # Apple CloudKit ticket propagation frequently returns transient exit code 65
        # immediately after notarytool reports Accepted; retry with exponential backoff.
        printf 'warning: xcrun stapler staple exited %d on attempt %d/%d; retrying in %ds...\n' \
            "$rc" "$attempt" "$max_attempts" "$delay" >&2
        sleep "$delay"
        attempt=$((attempt + 1))
        delay=$((delay * 2))
    done
}

cli_binary=""
cli_proof_out=""
cli_notary_json_out=""
host_binary=""
host_proof_out=""
host_notary_json_out=""
app_bundle=""
app_version=""
app_bundle_version=""
app_target=""
app_proof_out=""
app_notary_json_out=""
app_zip_out=""
identity="${ALAN_SIGN_IDENTITY:-}"
notary_key="${ALAN_NOTARY_KEY:-}"
notary_key_id="${ALAN_NOTARY_KEY_ID:-${ASC_API_KEY_ID:-}}"
notary_issuer="${ALAN_NOTARY_ISSUER:-${ASC_API_ISSUER_ID:-}}"
dry_run=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --cli-binary) cli_binary="${2:?}"; shift 2 ;;
        --cli-proof-out) cli_proof_out="${2:?}"; shift 2 ;;
        --cli-notary-json-out) cli_notary_json_out="${2:?}"; shift 2 ;;
        --host-binary) host_binary="${2:?}"; shift 2 ;;
        --host-proof-out) host_proof_out="${2:?}"; shift 2 ;;
        --host-notary-json-out) host_notary_json_out="${2:?}"; shift 2 ;;
        --app-bundle) app_bundle="${2:?}"; shift 2 ;;
        --app-version) app_version="${2:?}"; shift 2 ;;
        --app-bundle-version) app_bundle_version="${2:?}"; shift 2 ;;
        --app-target) app_target="${2:?}"; shift 2 ;;
        --app-proof-out) app_proof_out="${2:?}"; shift 2 ;;
        --app-notary-json-out) app_notary_json_out="${2:?}"; shift 2 ;;
        --app-zip-out) app_zip_out="${2:?}"; shift 2 ;;
        --identity) identity="${2:?}"; shift 2 ;;
        --notary-key) notary_key="${2:?}"; shift 2 ;;
        --notary-key-id) notary_key_id="${2:?}"; shift 2 ;;
        --notary-issuer) notary_issuer="${2:?}"; shift 2 ;;
        --dry-run) dry_run=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) fail "unknown option: $1" ;;
    esac
done

for required in \
    cli_binary cli_proof_out cli_notary_json_out \
    host_binary host_proof_out host_notary_json_out \
    app_bundle app_version app_bundle_version app_target app_proof_out app_notary_json_out app_zip_out \
    identity notary_key notary_key_id notary_issuer; do
    [[ -n "${!required}" ]] || fail "missing required option: --${required//_/-}"
done

if [[ "$identity" == "-" ]]; then
    fail "ad-hoc identity '-' cannot be notarized"
fi
if [[ ! "$app_version" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
    fail "invalid --app-version '$app_version' (expected strict X.Y.Z)"
fi
if [[ ! "$app_bundle_version" =~ ^[0-9]+(\.[0-9]+){0,2}$ ]]; then
    fail "invalid --app-bundle-version '$app_bundle_version' (expected 1-3 dot-separated integers)"
fi

if [[ "$dry_run" -eq 1 ]]; then
    printf '[dry-run] parallel ditto + xcrun notarytool submit (--no-wait) for cli, host, app\n'
    printf '[dry-run] parallel xcrun notarytool wait for cli, host, app submission IDs\n'
    printf '[dry-run] staple_with_retry + xcrun stapler validate + spctl --assess %q\n' "$app_bundle"
    printf '[dry-run] package stapled zip %q + sidecar\n' "$app_zip_out"
    exit 0
fi

[[ -f "$cli_binary" && ! -L "$cli_binary" ]] || fail "cli binary must be a regular file: $cli_binary"
[[ -f "$host_binary" && ! -L "$host_binary" ]] || fail "host binary must be a regular file: $host_binary"
[[ -d "$app_bundle" && ! -L "$app_bundle" ]] || fail "app bundle must be a directory: $app_bundle"
[[ -f "$notary_key" ]] || fail "notary key file not found: $notary_key"

work_dir="$(mktemp -d)"
cleanup() {
    rm -rf "$work_dir"
}
trap cleanup EXIT

# 1. Verify existing Developer ID codesign signatures and compute binary digests.
cli_verify_out="$(codesign --verify --strict --verbose=2 "$cli_binary" 2>&1)"
cli_details_out="$(codesign -dv --verbose=4 "$cli_binary" 2>&1)"
cli_sha256="$(compute_sha256 "$cli_binary")"

host_verify_out="$(codesign --verify --strict --verbose=2 "$host_binary" 2>&1)"
host_details_out="$(codesign -dv --verbose=4 "$host_binary" 2>&1)"
host_sha256="$(compute_sha256 "$host_binary")"

app_verify_out="$(codesign --verify --deep --strict --verbose=2 "$app_bundle" 2>&1)"
app_details_out="$(codesign -dv --verbose=4 "$app_bundle" 2>&1)"

# 2. Zip all three artifacts in parallel for Apple notarytool submission.
cli_zip="$work_dir/cli.zip"
host_zip="$work_dir/host.zip"
app_submit_zip="$work_dir/app.zip"

ditto -c -k --keepParent "$cli_binary" "$cli_zip" &
pid_zip_cli=$!
ditto -c -k --keepParent "$host_binary" "$host_zip" &
pid_zip_host=$!
ditto -c -k --sequesterRsrc --keepParent "$app_bundle" "$app_submit_zip" &
pid_zip_app=$!

zip_failed=0
wait "$pid_zip_cli" || { printf 'error: failed to zip CLI binary for notarization\n' >&2; zip_failed=1; }
wait "$pid_zip_host" || { printf 'error: failed to zip Host binary for notarization\n' >&2; zip_failed=1; }
wait "$pid_zip_app" || { printf 'error: failed to zip Alan.app for notarization\n' >&2; zip_failed=1; }
[[ "$zip_failed" -eq 0 ]] || exit 1

# 3. Submit all three archives in parallel WITHOUT --wait.
submit_one() {
    local label="$1" zip_path="$2"
    xcrun notarytool submit "$zip_path" \
        --key "$notary_key" \
        --key-id "$notary_key_id" \
        --issuer "$notary_issuer" \
        --no-wait \
        --output-format json \
        >"$work_dir/submit-${label}.raw" \
        2>"$work_dir/submit-${label}.err"
}

echo "Submitting CLI, Host, and Alan.app to Apple notary service in parallel..."
submit_one cli "$cli_zip" &
pid_sub_cli=$!
submit_one host "$host_zip" &
pid_sub_host=$!
submit_one app "$app_submit_zip" &
pid_sub_app=$!

sub_rc_cli=0; wait "$pid_sub_cli" || sub_rc_cli=$?
sub_rc_host=0; wait "$pid_sub_host" || sub_rc_host=$?
sub_rc_app=0; wait "$pid_sub_app" || sub_rc_app=$?
rm -f "$cli_zip" "$host_zip" "$app_submit_zip"

extract_submission_id() {
    local label="$1" rc="$2"
    local raw="$work_dir/submit-${label}.raw"
    local err="$work_dir/submit-${label}.err"
    local clean="$work_dir/submit-${label}.json"
    if [[ "$rc" -ne 0 ]]; then
        emit_sanitized_err "$err"
        fail "${label} notarytool submit failed (exit=${rc})"
    fi
    local parsed
    if ! parsed="$(node "$SCRIPT_DIR/read-notary.mjs" "$raw" "$clean")"; then
        emit_sanitized_err "$err"
        fail "could not parse ${label} notarytool submit response"
    fi
    local id
    id="$(printf '%s\n' "$parsed" | sed -n '1p')"
    if [[ -z "$id" ]]; then
        emit_sanitized_err "$err"
        fail "${label} notarytool submit returned empty submission id"
    fi
    printf '%s' "$id"
}

cli_id="$(extract_submission_id cli "$sub_rc_cli")"
host_id="$(extract_submission_id host "$sub_rc_host")"
app_id="$(extract_submission_id app "$sub_rc_app")"
printf 'Submitted in parallel: cli=%s host=%s app=%s\n' "$cli_id" "$host_id" "$app_id"

# 4. Wait concurrently on all three submission IDs.
wait_one() {
    local label="$1" id="$2"
    xcrun notarytool wait "$id" \
        --key "$notary_key" \
        --key-id "$notary_key_id" \
        --issuer "$notary_issuer" \
        --output-format json \
        >"$work_dir/wait-${label}.raw" \
        2>"$work_dir/wait-${label}.err"
}

wait_one cli "$cli_id" &
pid_wait_cli=$!
wait_one host "$host_id" &
pid_wait_host=$!
wait_one app "$app_id" &
pid_wait_app=$!

wait_rc_cli=0; wait "$pid_wait_cli" || wait_rc_cli=$?
wait_rc_host=0; wait "$pid_wait_host" || wait_rc_host=$?
wait_rc_app=0; wait "$pid_wait_app" || wait_rc_app=$?

verify_notary_result() {
    local label="$1" expected_id="$2" wait_rc="$3" json_out="$4"
    local raw="$work_dir/wait-${label}.raw"
    local err="$work_dir/wait-${label}.err"
    local clean="$work_dir/wait-${label}.json"

    local parsed="" parse_rc=0
    parsed="$(node "$SCRIPT_DIR/read-notary.mjs" "$raw" "$clean")" || parse_rc=$?

    local actual_id="" status=""
    if [[ "$parse_rc" -eq 0 && -f "$clean" ]]; then
        mkdir -p "$(dirname "$json_out")"
        cp "$clean" "$json_out"
        actual_id="$(printf '%s\n' "$parsed" | sed -n '1p')"
        status="$(printf '%s\n' "$parsed" | sed -n '2p')"
    fi

    if [[ "$wait_rc" -ne 0 || "$parse_rc" -ne 0 || "$status" != "Accepted" || "$actual_id" != "$expected_id" ]]; then
        emit_sanitized_err "$err"
        fail "${label} notarization failed (exit=${wait_rc}, submitted_id=${expected_id}, returned_id=${actual_id:-unknown}, status=${status:-unknown})"
    fi
    printf 'Notarization accepted (%s id=%s)\n' "$label" "$actual_id"
}

verify_notary_result cli "$cli_id" "$wait_rc_cli" "$cli_notary_json_out"
verify_notary_result host "$host_id" "$wait_rc_host" "$host_notary_json_out"
verify_notary_result app "$app_id" "$wait_rc_app" "$app_notary_json_out"

# 5. Staple Alan.app with retry backoff, validate ticket + Gatekeeper, and package zip.
staple_with_retry "$app_bundle"
stapler_out="$(xcrun stapler validate "$app_bundle" 2>&1)"
printf '%s\n' "$stapler_out"
spctl_out="$(spctl --assess --type execute --verbose=4 "$app_bundle" 2>&1)"
printf '%s\n' "$spctl_out"

mkdir -p "$(dirname "$app_zip_out")"
rm -f "$app_zip_out" "${app_zip_out}.sha256"
ditto -c -k --sequesterRsrc --keepParent "$app_bundle" "$app_zip_out"
(
    cd "$(dirname "$app_zip_out")"
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$(basename "$app_zip_out")" >"$(basename "$app_zip_out").sha256"
    else
        sha256sum "$(basename "$app_zip_out")" >"$(basename "$app_zip_out").sha256"
    fi
)
printf 'Packaged stapled zip: %s\n' "$app_zip_out"

# 6. Write signing proofs in exact format required by `alan-release manifest` and `promote-stable.yml`.
write_binary_proof() {
    local out_path="$1" binary="$2" sha="$3" notary_id="$4" verify_out="$5" details_out="$6"
    mkdir -p "$(dirname "$out_path")"
    {
        printf 'binary=%s\n' "$binary"
        printf 'sha256=%s\n' "$sha"
        printf 'identity=%s\n' "$identity"
        printf 'signed=true\n'
        printf 'notarized=true\n'
        printf 'notary_id=%s\n' "$notary_id"
        printf 'notary_status=Accepted\n'
        printf 'codesign_verify:\n%s\n' "$verify_out"
        printf 'codesign_details:\n%s\n' "$details_out"
    } >"$out_path"
}

write_binary_proof "$cli_proof_out" "$cli_binary" "$cli_sha256" "$cli_id" "$cli_verify_out" "$cli_details_out"
write_binary_proof "$host_proof_out" "$host_binary" "$host_sha256" "$host_id" "$host_verify_out" "$host_details_out"

mkdir -p "$(dirname "$app_proof_out")"
{
    printf 'app=Alan.app\n'
    printf 'bundle_id=systems.thinksmart.alan\n'
    printf 'version=%s\n' "$app_version"
    printf 'bundle_version=%s\n' "$app_bundle_version"
    printf 'target=%s\n' "$app_target"
    printf 'identity=%s\n' "$identity"
    printf 'signed=true\n'
    printf 'notarized=true\n'
    printf 'notary_id=%s\n' "$app_id"
    printf 'notary_status=Accepted\n'
    printf 'codesign_verify:\n%s\n' "$app_verify_out"
    printf 'codesign_details:\n%s\n' "$app_details_out"
    printf 'stapler_validate:\n%s\n' "$stapler_out"
    printf 'spctl_assess:\n%s\n' "$spctl_out"
} >"$app_proof_out"

#!/usr/bin/env bash
set -euo pipefail

# Controlled atomic A/B update and rollback verification harness for AlanOS `bootc`
# deployments (ADR-0076).
#
# Phases:
#   - `status`             Read-only inspection of `bootc status --json` (+ optional `verify-host.sh`)
#   - `stage-switch`       Records current booted digest, runs `bootc switch <target-image>`,
#                          asserts staged digest != booted digest, persists optional state file
#   - `stage-upgrade`      Records current booted digest, runs `bootc upgrade`,
#                          asserts staged digest != booted digest, persists optional state file
#   - `verify-updated`     Post-reboot check: asserts booted digest == expected staged digest,
#                          booted digest != original digest, rollback slot == original digest,
#                          and runs `verify-host.sh`
#   - `stage-rollback`     Runs `bootc rollback` and verifies rollback deployment is queued
#   - `verify-rolled-back` Post-rollback reboot check: asserts booted digest == original digest
#                          and runs `verify-host.sh`
#
# Usage:
#   verify-bootc-update-rollback.sh \
#     [--mode host|inspect] \
#     [--phase status|stage-switch|stage-upgrade|verify-updated|stage-rollback|verify-rolled-back] \
#     [--target-image <oci-ref>] \
#     [--state-file <abs-path>] \
#     [--expected-digest <sha256:...>] \
#     [--previous-digest <sha256:...>] \
#     [--expect-sku workstation|desktop] \
#     [--allow-no-tpm2] \
#     [--allow-no-kvm] \
#     [--skip-verify-host] \
#     [--bootc-bin <abs-path>] \
#     [--verify-host-bin <abs-path>] \
#     [--dry-run] \
#     [--json]

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

MODE="host"
PHASE=""
TARGET_IMAGE=""
STATE_FILE=""
EXPECTED_DIGEST=""
PREVIOUS_DIGEST=""
EXPECT_SKU=""
ALLOW_NO_TPM2=0
ALLOW_NO_KVM=0
SKIP_VERIFY_HOST=0
BOOTC_BIN=""
VERIFY_HOST_BIN=""
DRY_RUN=0
JSON_OUT=0

usage() {
  sed -n '3,35p' "$0"
}

die() {
  printf 'verify-bootc-update-rollback: error: %s\n' "$*" >&2
  exit 1
}

is_safe_abs_path() {
  local value="$1"
  [[ -n "$value" ]] || return 1
  [[ "$value" == /* ]] || return 1
  [[ "$value" != *$'\n'* && "$value" != *$'\r'* ]] || return 1
  case "/$value/" in
    */../* | */./*) return 1 ;;
  esac
  return 0
}

validate_abs_path() {
  local label="$1"
  local value="$2"
  is_safe_abs_path "$value" || die "$label must be a clean absolute path without relative components or newlines: $value"
}

validate_image_ref() {
  local ref="$1"
  [[ -n "$ref" ]] || die "--target-image must not be empty"
  [[ "$ref" != -* ]] || die "--target-image must not start with '-': $ref"
  [[ ! "$ref" =~ [[:space:]] ]] || die "--target-image must not contain whitespace: $ref"
}

json_escape() {
  local s="$1"
  s="${s//\\/\\\\}"
  s="${s//\"/\\\"}"
  s="${s//$'\n'/\\n}"
  s="${s//$'\r'/\\r}"
  s="${s//$'\t'/\\t}"
  printf '%s' "$s"
}

read_state_key() {
  local file="$1"
  local wanted="$2"
  [[ -f "$file" && ! -L "$file" ]] || return 1
  local line key val
  while IFS= read -r line || [[ -n "$line" ]]; do
    line="${line%$'\r'}"
    [[ "$line" =~ ^[[:space:]]*(#|$) ]] && continue
    [[ "$line" == *"="* ]] || continue
    key="${line%%=*}"
    val="${line#*=}"
    if [[ "$key" == "$wanted" ]]; then
      printf '%s' "$val"
      return 0
    fi
  done <"$file"
  return 1
}

CHECK_NAMES=()
CHECK_STATUSES=()
CHECK_DETAILS=()
FAIL_COUNT=0

record_check() {
  local name="$1"
  local status="$2"
  local detail="$3"
  CHECK_NAMES+=("$name")
  CHECK_STATUSES+=("$status")
  CHECK_DETAILS+=("$detail")
  if [[ "$status" == "FAIL" ]]; then
    FAIL_COUNT=$((FAIL_COUNT + 1))
  fi
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --mode)
      MODE="${2:?missing value for --mode}"
      shift 2
      ;;
    --phase)
      PHASE="${2:?missing value for --phase}"
      shift 2
      ;;
    --target-image)
      TARGET_IMAGE="${2:?missing value for --target-image}"
      shift 2
      ;;
    --state-file)
      STATE_FILE="${2:?missing value for --state-file}"
      shift 2
      ;;
    --expected-digest)
      EXPECTED_DIGEST="${2:?missing value for --expected-digest}"
      shift 2
      ;;
    --previous-digest)
      PREVIOUS_DIGEST="${2:?missing value for --previous-digest}"
      shift 2
      ;;
    --expect-sku)
      EXPECT_SKU="${2:?missing value for --expect-sku}"
      shift 2
      ;;
    --allow-no-tpm2)
      ALLOW_NO_TPM2=1
      shift
      ;;
    --allow-no-kvm)
      ALLOW_NO_KVM=1
      shift
      ;;
    --skip-verify-host)
      SKIP_VERIFY_HOST=1
      shift
      ;;
    --bootc-bin)
      BOOTC_BIN="${2:?missing value for --bootc-bin}"
      shift 2
      ;;
    --verify-host-bin)
      VERIFY_HOST_BIN="${2:?missing value for --verify-host-bin}"
      shift 2
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    --json)
      JSON_OUT=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      die "unknown option: $1"
      ;;
  esac
done

case "$MODE" in
  host|inspect) ;;
  *) die "invalid --mode '$MODE' (expected host or inspect)" ;;
esac

if [[ -z "$PHASE" ]]; then
  if [[ "$MODE" == "inspect" ]]; then
    PHASE="status"
  elif [[ -n "$TARGET_IMAGE" ]]; then
    PHASE="stage-switch"
  else
    PHASE="status"
  fi
fi

case "$PHASE" in
  status|stage-switch|stage-upgrade|verify-updated|stage-rollback|verify-rolled-back) ;;
  *) die "invalid --phase '$PHASE'" ;;
esac

if [[ "$MODE" == "inspect" && "$PHASE" != "status" ]]; then
  die "--mode inspect only permits read-only --phase status (got '${PHASE}')"
fi

if [[ "$PHASE" == "stage-switch" ]]; then
  [[ -n "$TARGET_IMAGE" ]] || die "--target-image is required for --phase stage-switch"
fi
if [[ -n "$TARGET_IMAGE" ]]; then
  validate_image_ref "$TARGET_IMAGE"
fi
if [[ -n "$STATE_FILE" ]]; then
  validate_abs_path "--state-file" "$STATE_FILE"
  [[ ! -L "$STATE_FILE" ]] || die "refusing to use symlinked --state-file: ${STATE_FILE}"
fi
if [[ -n "$EXPECT_SKU" ]]; then
  case "$EXPECT_SKU" in
    workstation|desktop) ;;
    *) die "invalid --expect-sku '$EXPECT_SKU' (expected workstation or desktop)" ;;
  esac
fi
if [[ -n "$BOOTC_BIN" ]]; then
  validate_abs_path "--bootc-bin" "$BOOTC_BIN"
  [[ -x "$BOOTC_BIN" && ! -L "$BOOTC_BIN" ]] || die "--bootc-bin must be an executable non-symlink file: ${BOOTC_BIN}"
fi
if [[ -n "$VERIFY_HOST_BIN" ]]; then
  validate_abs_path "--verify-host-bin" "$VERIFY_HOST_BIN"
  [[ -x "$VERIFY_HOST_BIN" && ! -L "$VERIFY_HOST_BIN" ]] || die "--verify-host-bin must be an executable non-symlink file: ${VERIFY_HOST_BIN}"
fi

# Resolve bootc and verify-host binaries.
RESOLVED_BOOTC="$BOOTC_BIN"
if [[ -z "$RESOLVED_BOOTC" ]] && command -v bootc >/dev/null 2>&1; then
  RESOLVED_BOOTC="$(command -v bootc)"
fi

RESOLVED_VERIFY_HOST="$VERIFY_HOST_BIN"
if [[ -z "$RESOLVED_VERIFY_HOST" ]]; then
  if [[ -x "${SCRIPT_DIR}/verify-host.sh" ]]; then
    RESOLVED_VERIFY_HOST="${SCRIPT_DIR}/verify-host.sh"
  elif [[ -x "/usr/libexec/alan-os/verify-host.sh" ]]; then
    RESOLVED_VERIFY_HOST="/usr/libexec/alan-os/verify-host.sh"
  fi
fi

BOOTED_IMAGE=""
BOOTED_DIGEST=""
STAGED_IMAGE=""
STAGED_DIGEST=""
ROLLBACK_IMAGE=""
ROLLBACK_DIGEST=""
ROLLBACK_QUEUED="false"

read_bootc_status() {
  [[ -n "$RESOLVED_BOOTC" ]] || return 1
  command -v jq >/dev/null 2>&1 || die "jq is required to parse 'bootc status --json'"
  local raw
  raw="$("$RESOLVED_BOOTC" status --json)"
  BOOTED_IMAGE="$(printf '%s\n' "$raw" | jq -r '(.status.booted.image.image | if type == "object" then (.image | if type == "string" then . else "" end) elif type == "string" then . else "" end)')"
  BOOTED_DIGEST="$(printf '%s\n' "$raw" | jq -r '(.status.booted.image.imageDigest | if type == "string" then . else "" end)')"
  STAGED_IMAGE="$(printf '%s\n' "$raw" | jq -r '(.status.staged.image.image | if type == "object" then (.image | if type == "string" then . else "" end) elif type == "string" then . else "" end)')"
  STAGED_DIGEST="$(printf '%s\n' "$raw" | jq -r '(.status.staged.image.imageDigest | if type == "string" then . else "" end)')"
  ROLLBACK_IMAGE="$(printf '%s\n' "$raw" | jq -r '(.status.rollback.image.image | if type == "object" then (.image | if type == "string" then . else "" end) elif type == "string" then . else "" end)')"
  ROLLBACK_DIGEST="$(printf '%s\n' "$raw" | jq -r '(.status.rollback.image.imageDigest | if type == "string" then . else "" end)')"
  ROLLBACK_QUEUED="$(printf '%s\n' "$raw" | jq -r 'if .status.rollbackQueued == true then "true" else "false" end')"
  return 0
}

write_state_file() {
  local orig_image="$1"
  local orig_digest="$2"
  local target_img="$3"
  local staged_dig="$4"
  [[ -n "$STATE_FILE" ]] || return 0
  local state_dir
  state_dir="$(dirname "$STATE_FILE")"
  [[ ! -L "$state_dir" ]] || die "refusing to write state inside symlinked directory: ${state_dir}"
  if [[ -e "$state_dir" ]]; then
    [[ -d "$state_dir" ]] || die "state parent path exists and is not a directory: ${state_dir}"
  else
    install -d -m 0700 "$state_dir"
  fi
  local tmp_state
  tmp_state="$(
    umask 077
    mktemp "${state_dir}/.bootc-verify-state.XXXXXX"
  )"
  trap 'rm -f "${tmp_state:-}"' EXIT
  cat >"$tmp_state" <<EOF
ORIGINAL_IMAGE=${orig_image}
ORIGINAL_DIGEST=${orig_digest}
TARGET_IMAGE=${target_img}
STAGED_DIGEST=${staged_dig}
EOF
  chmod 0600 "$tmp_state"
  mv "$tmp_state" "$STATE_FILE"
  trap - EXIT
}

run_verify_host_check() {
  if [[ "$SKIP_VERIFY_HOST" -eq 1 ]]; then
    record_check "verify_host" "SKIP" "skipped via --skip-verify-host"
    return 0
  fi
  if [[ -z "$RESOLVED_VERIFY_HOST" || ! -x "$RESOLVED_VERIFY_HOST" ]]; then
    record_check "verify_host" "FAIL" "verify-host.sh not found or not executable"
    return 0
  fi
  local vh_args=(--json)
  if [[ -n "$EXPECT_SKU" ]]; then
    vh_args+=(--expect-sku "$EXPECT_SKU")
  fi
  if [[ "$ALLOW_NO_TPM2" -eq 1 ]]; then
    vh_args+=(--allow-no-tpm2)
  fi
  if [[ "$ALLOW_NO_KVM" -eq 1 ]]; then
    vh_args+=(--allow-no-kvm)
  fi
  if [[ "$DRY_RUN" -eq 1 ]]; then
    record_check "verify_host" "DRY_RUN" "would run: ${RESOLVED_VERIFY_HOST} ${vh_args[*]}"
    return 0
  fi
  local vh_out
  if vh_out="$("$RESOLVED_VERIFY_HOST" "${vh_args[@]}" 2>&1)"; then
    record_check "verify_host" "PASS" "verify-host.sh passed (${vh_args[*]})"
  else
    local summary
    summary="$(printf '%s\n' "$vh_out" | tr '\n' ' ' | cut -c1-240)"
    record_check "verify_host" "FAIL" "verify-host.sh failed: ${summary}"
  fi
}

# Load persisted state values when available and not explicitly overridden.
STATE_ORIGINAL_DIGEST=""
STATE_STAGED_DIGEST=""
if [[ -n "$STATE_FILE" && -f "$STATE_FILE" ]]; then
  STATE_ORIGINAL_DIGEST="$(read_state_key "$STATE_FILE" ORIGINAL_DIGEST || true)"
  STATE_STAGED_DIGEST="$(read_state_key "$STATE_FILE" STAGED_DIGEST || true)"
fi

if [[ "$DRY_RUN" -eq 1 ]]; then
  if [[ -n "$RESOLVED_BOOTC" ]] && read_bootc_status 2>/dev/null; then
    record_check "bootc_status" "PASS" "booted=${BOOTED_IMAGE:-none} (${BOOTED_DIGEST:-none}) staged=${STAGED_DIGEST:-none} rollback=${ROLLBACK_DIGEST:-none}"
  else
    record_check "bootc_status" "DRY_RUN" "would inspect live deployment via: bootc status --json"
  fi
  case "$PHASE" in
    status)
      record_check "bootc_action" "DRY_RUN" "read-only status inspection (no mutations)"
      ;;
    stage-switch)
      record_check "bootc_action" "DRY_RUN" "would run: bootc switch ${TARGET_IMAGE}; then verify staged.imageDigest != booted.imageDigest"
      ;;
    stage-upgrade)
      record_check "bootc_action" "DRY_RUN" "would run: bootc upgrade; then verify staged.imageDigest != booted.imageDigest"
      ;;
    verify-updated)
      record_check "bootc_action" "DRY_RUN" "would verify booted.imageDigest == ${EXPECTED_DIGEST:-${STATE_STAGED_DIGEST:-<staged_digest>}}, != ${PREVIOUS_DIGEST:-${STATE_ORIGINAL_DIGEST:-<original_digest>}}, and rollback.imageDigest == ${PREVIOUS_DIGEST:-${STATE_ORIGINAL_DIGEST:-<original_digest>}}"
      ;;
    stage-rollback)
      record_check "bootc_action" "DRY_RUN" "would run: bootc rollback; then verify rollback deployment is queued for next boot"
      ;;
    verify-rolled-back)
      record_check "bootc_action" "DRY_RUN" "would verify booted.imageDigest == ${EXPECTED_DIGEST:-${STATE_ORIGINAL_DIGEST:-<original_digest>}}"
      ;;
  esac
  run_verify_host_check
else
  [[ -n "$RESOLVED_BOOTC" ]] || die "bootc binary not found (required outside --dry-run)"
  if ! read_bootc_status; then
    die "failed to read 'bootc status --json'"
  fi
  if [[ -z "$BOOTED_DIGEST" ]]; then
    record_check "bootc_status" "FAIL" "bootc status --json returned empty booted.imageDigest"
  else
    record_check "bootc_status" "PASS" "booted=${BOOTED_IMAGE:-unknown} (${BOOTED_DIGEST}) staged=${STAGED_DIGEST:-none} rollback=${ROLLBACK_DIGEST:-none}"
  fi

  case "$PHASE" in
    status)
      run_verify_host_check
      ;;
    stage-switch|stage-upgrade)
      orig_image="$BOOTED_IMAGE"
      orig_digest="$BOOTED_DIGEST"
      if [[ -z "$orig_digest" ]]; then
        record_check "bootc_stage" "FAIL" "cannot stage update without a valid booted digest"
      else
        if [[ "$PHASE" == "stage-switch" ]]; then
          if ! "$RESOLVED_BOOTC" switch "$TARGET_IMAGE"; then
            record_check "bootc_stage" "FAIL" "bootc switch ${TARGET_IMAGE} failed"
          fi
        else
          if ! "$RESOLVED_BOOTC" upgrade; then
            record_check "bootc_stage" "FAIL" "bootc upgrade failed"
          fi
        fi
        if (( FAIL_COUNT == 0 )); then
          read_bootc_status || die "failed to re-read 'bootc status --json' after staging"
          if [[ -z "$STAGED_DIGEST" ]]; then
            record_check "bootc_stage" "FAIL" "no staged deployment reported after ${PHASE}"
          elif [[ "$STAGED_DIGEST" == "$orig_digest" ]]; then
            record_check "bootc_stage" "FAIL" "staged digest (${STAGED_DIGEST}) is identical to booted digest (${orig_digest})"
          else
            write_state_file "$orig_image" "$orig_digest" "${TARGET_IMAGE:-$STAGED_IMAGE}" "$STAGED_DIGEST"
            record_check "bootc_stage" "PASS" "staged distinct deployment ${STAGED_IMAGE:-$TARGET_IMAGE} (${STAGED_DIGEST}) over booted (${orig_digest}); ready for reboot"
          fi
        fi
      fi
      run_verify_host_check
      ;;
    verify-updated)
      want_digest="${EXPECTED_DIGEST:-$STATE_STAGED_DIGEST}"
      prev_digest="${PREVIOUS_DIGEST:-$STATE_ORIGINAL_DIGEST}"
      if [[ -z "$want_digest" || -z "$prev_digest" ]]; then
        record_check "bootc_updated" "FAIL" "verify-updated requires --state-file (with ORIGINAL_DIGEST/STAGED_DIGEST) or both --expected-digest and --previous-digest"
      elif [[ "$BOOTED_DIGEST" != "$want_digest" ]]; then
        record_check "bootc_updated" "FAIL" "booted digest (${BOOTED_DIGEST:-unset}) != expected staged digest (${want_digest})"
      elif [[ "$BOOTED_DIGEST" == "$prev_digest" ]]; then
        record_check "bootc_updated" "FAIL" "booted digest (${BOOTED_DIGEST}) did not advance past original digest (${prev_digest})"
      elif [[ "$ROLLBACK_DIGEST" != "$prev_digest" ]]; then
        record_check "bootc_updated" "FAIL" "rollback digest (${ROLLBACK_DIGEST:-unset}) does not preserve original digest (${prev_digest})"
      else
        record_check "bootc_updated" "PASS" "booted into updated digest ${BOOTED_DIGEST}; rollback slot preserves ${ROLLBACK_DIGEST}"
      fi
      run_verify_host_check
      ;;
    stage-rollback)
      prev_digest="${PREVIOUS_DIGEST:-$STATE_ORIGINAL_DIGEST}"
      if [[ -z "$ROLLBACK_DIGEST" ]]; then
        record_check "bootc_rollback_stage" "FAIL" "no rollback deployment present in bootc status --json"
      elif [[ -n "$prev_digest" && "$ROLLBACK_DIGEST" != "$prev_digest" ]]; then
        record_check "bootc_rollback_stage" "FAIL" "rollback digest (${ROLLBACK_DIGEST}) != expected original digest (${prev_digest})"
      else
        target_rb_digest="$ROLLBACK_DIGEST"
        if ! "$RESOLVED_BOOTC" rollback; then
          record_check "bootc_rollback_stage" "FAIL" "bootc rollback command failed"
        else
          read_bootc_status || die "failed to re-read 'bootc status --json' after rollback"
          if [[ "$ROLLBACK_QUEUED" == "true" && "$ROLLBACK_DIGEST" == "$target_rb_digest" ]] || [[ "$STAGED_DIGEST" == "$target_rb_digest" ]]; then
            record_check "bootc_rollback_stage" "PASS" "rollback queued toward ${target_rb_digest} (rollbackQueued=${ROLLBACK_QUEUED}); ready for reboot"
          else
            record_check "bootc_rollback_stage" "FAIL" "bootc rollback did not queue target rollback digest ${target_rb_digest} (rollbackQueued=${ROLLBACK_QUEUED}, staged=${STAGED_DIGEST:-none})"
          fi
        fi
      fi
      run_verify_host_check
      ;;
    verify-rolled-back)
      want_orig="${EXPECTED_DIGEST:-$STATE_ORIGINAL_DIGEST}"
      if [[ -z "$want_orig" ]]; then
        record_check "bootc_rolled_back" "FAIL" "verify-rolled-back requires --state-file (with ORIGINAL_DIGEST) or --expected-digest"
      elif [[ "$BOOTED_DIGEST" != "$want_orig" ]]; then
        record_check "bootc_rolled_back" "FAIL" "booted digest (${BOOTED_DIGEST:-unset}) != expected original digest (${want_orig})"
      else
        record_check "bootc_rolled_back" "PASS" "atomic rollback restored exact original booted digest ${BOOTED_DIGEST}"
      fi
      run_verify_host_check
      ;;
  esac
fi

OVERALL="PASS"
if (( FAIL_COUNT > 0 )); then
  OVERALL="FAIL"
fi

if [[ "$JSON_OUT" -eq 1 ]]; then
  printf '{\n'
  printf '  "schema_version": 1,\n'
  printf '  "mode": "%s",\n' "$(json_escape "$MODE")"
  printf '  "phase": "%s",\n' "$(json_escape "$PHASE")"
  printf '  "dry_run": %s,\n' "$([[ "$DRY_RUN" -eq 1 ]] && echo true || echo false)"
  printf '  "overall": "%s",\n' "$OVERALL"
  printf '  "booted": {"image": "%s", "digest": "%s"},\n' "$(json_escape "$BOOTED_IMAGE")" "$(json_escape "$BOOTED_DIGEST")"
  printf '  "staged": {"image": "%s", "digest": "%s"},\n' "$(json_escape "$STAGED_IMAGE")" "$(json_escape "$STAGED_DIGEST")"
  printf '  "rollback": {"image": "%s", "digest": "%s", "queued": %s},\n' "$(json_escape "$ROLLBACK_IMAGE")" "$(json_escape "$ROLLBACK_DIGEST")" "$ROLLBACK_QUEUED"
  printf '  "checks": [\n'
  for i in "${!CHECK_NAMES[@]}"; do
    comma=","
    if (( i + 1 == ${#CHECK_NAMES[@]} )); then
      comma=""
    fi
    printf '    {"name": "%s", "status": "%s", "detail": "%s"}%s\n' \
      "$(json_escape "${CHECK_NAMES[$i]}")" \
      "$(json_escape "${CHECK_STATUSES[$i]}")" \
      "$(json_escape "${CHECK_DETAILS[$i]}")" \
      "$comma"
  done
  printf '  ]\n'
  printf '}\n'
else
  printf 'AlanOS bootc Update/Rollback Verification (%s)\n' "$OVERALL"
  printf '  mode:     %s (phase=%s, dry_run=%s)\n' "$MODE" "$PHASE" "$([[ "$DRY_RUN" -eq 1 ]] && echo true || echo false)"
  printf '  booted:   %s (%s)\n' "${BOOTED_IMAGE:-none}" "${BOOTED_DIGEST:-none}"
  printf '  staged:   %s (%s)\n' "${STAGED_IMAGE:-none}" "${STAGED_DIGEST:-none}"
  printf '  rollback: %s (%s, queued=%s)\n' "${ROLLBACK_IMAGE:-none}" "${ROLLBACK_DIGEST:-none}" "$ROLLBACK_QUEUED"
  printf '\nChecks:\n'
  for i in "${!CHECK_NAMES[@]}"; do
    printf '  [%-10s] %-24s %s\n' "${CHECK_STATUSES[$i]}" "${CHECK_NAMES[$i]}" "${CHECK_DETAILS[$i]}"
  done
fi

if (( FAIL_COUNT > 0 )); then
  exit 1
fi

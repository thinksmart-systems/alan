#!/usr/bin/env bash
set -euo pipefail

# AlanOS LUKS2 disk and Host credential enrollment helper (ADR-0076).
#
# Configures fail-closed at-rest disk and credential protection on live or staged hosts:
#   - TPM2 present (`required`, or `auto` with /dev/tpmrm0):
#       * Enrolls mandatory LUKS2 --recovery-key + --tpm2-device=auto --tpm2-pcrs=7
#       * Configures ALAN_CREDENTIAL_BACKEND=systemd-creds + ALAN_SYSTEMD_CREDS_KEY_MODE=tpm2
#         (HardwareSealed; never generates a static key file)
#   - No TPM2 (`disabled`, or `auto` without /dev/tpmrm0, e.g. Apple Silicon M1 Pro / Asahi):
#       * Keeps LUKS2 passphrase + enrolls mandatory --recovery-key slot
#       * Generates a Host-private 0600 >=32-byte random key file (NEVER in image builds)
#       * Configures ALAN_CREDENTIAL_BACKEND=envelope + ALAN_CREDENTIAL_KEY_FILE=<path> +
#         ALAN_OS_TPM2_POSTURE=absent_session_envelope (SessionEnvelope)
#       * NEVER fakes HardwareSealed and NEVER falls back to org.freedesktop.secrets
#
# Usage:
#   enroll-disk-and-creds.sh \
#     [--tpm2-mode auto|required|disabled] \
#     [--luks-device /dev/nvme0n1p3] \
#     [--unlock-key-file /path/to/existing-luks-passphrase] \
#     [--credential-env /etc/alan-os/credential.env] \
#     [--key-file /var/lib/alan/credentials/secrets.key] \
#     [--tpm-device /dev/tpmrm0] \
#     [--root <dir>] \
#     [--dry-run]

TPM2_MODE="auto"
LUKS_DEVICE=""
UNLOCK_KEY_FILE=""
CREDENTIAL_ENV="/etc/alan-os/credential.env"
KEY_FILE="/var/lib/alan/credentials/secrets.key"
TPM_DEVICE=""
ROOT_DIR=""
DRY_RUN=0

usage() {
  sed -n '3,27p' "$0"
}

die() {
  printf 'enroll-disk-and-creds: error: %s\n' "$*" >&2
  exit 1
}

validate_abs_path() {
  local label="$1"
  local value="$2"
  [[ -n "$value" ]] || die "$label must not be empty"
  [[ "$value" == /* ]] || die "$label must be an absolute path: $value"
  [[ "$value" != *$'\n'* && "$value" != *$'\r'* ]] || die "$label must not contain newlines"
  case "/$value/" in
    */../* | */./*) die "$label must not contain relative path components: $value" ;;
  esac
}

file_mode_octal() {
  local target="$1"
  if stat -c '%a' "$target" >/dev/null 2>&1; then
    stat -c '%a' "$target"
  else
    stat -f '%Lp' "$target"
  fi
}

file_size_bytes() {
  local target="$1"
  if stat -c '%s' "$target" >/dev/null 2>&1; then
    stat -c '%s' "$target"
  else
    stat -f '%z' "$target"
  fi
}

is_private_key_file_mode() {
  local mode_octal="$1"
  [[ "$mode_octal" =~ ^[0-7]{3,4}$ ]] || return 1
  local mode_dec=$(( 8#${mode_octal} ))
  (( mode_dec == 8#600 || mode_dec == 8#400 ))
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --tpm2-mode)
      TPM2_MODE="${2:?missing value for --tpm2-mode}"
      shift 2
      ;;
    --luks-device)
      LUKS_DEVICE="${2:?missing value for --luks-device}"
      shift 2
      ;;
    --unlock-key-file)
      UNLOCK_KEY_FILE="${2:?missing value for --unlock-key-file}"
      shift 2
      ;;
    --credential-env)
      CREDENTIAL_ENV="${2:?missing value for --credential-env}"
      shift 2
      ;;
    --key-file)
      KEY_FILE="${2:?missing value for --key-file}"
      shift 2
      ;;
    --tpm-device)
      TPM_DEVICE="${2:?missing value for --tpm-device}"
      shift 2
      ;;
    --root)
      ROOT_DIR="${2:?missing value for --root}"
      shift 2
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      die "unknown argument: $1"
      ;;
  esac
done

case "$TPM2_MODE" in
  auto|required|disabled) ;;
  *) die "invalid --tpm2-mode '$TPM2_MODE' (expected auto, required, or disabled)" ;;
esac

if [[ -n "$ROOT_DIR" ]]; then
  validate_abs_path "--root" "$ROOT_DIR"
  ROOT_DIR="${ROOT_DIR%/}"
fi

validate_abs_path "--credential-env" "$CREDENTIAL_ENV"
validate_abs_path "--key-file" "$KEY_FILE"
if [[ -n "$LUKS_DEVICE" ]]; then
  validate_abs_path "--luks-device" "$LUKS_DEVICE"
fi
if [[ -n "$UNLOCK_KEY_FILE" ]]; then
  validate_abs_path "--unlock-key-file" "$UNLOCK_KEY_FILE"
fi
if [[ -n "$TPM_DEVICE" ]]; then
  validate_abs_path "--tpm-device" "$TPM_DEVICE"
fi

# Resolve runtime path (written inside credential.env) vs host filesystem path (prefixed by --root).
resolve_paths() {
  local raw="$1"
  local runtime_path="$raw"
  local staged_path="$raw"
  if [[ -n "$ROOT_DIR" ]]; then
    if [[ "$raw" == "${ROOT_DIR}/"* ]]; then
      staged_path="$raw"
      runtime_path="${raw#"$ROOT_DIR"}"
    else
      runtime_path="$raw"
      staged_path="${ROOT_DIR}${raw}"
    fi
  fi
  printf '%s\n%s\n' "$runtime_path" "$staged_path"
}

{
  IFS= read -r RUNTIME_CRED_ENV
  IFS= read -r STAGED_CRED_ENV
} < <(resolve_paths "$CREDENTIAL_ENV")

{
  IFS= read -r RUNTIME_KEY_FILE
  IFS= read -r STAGED_KEY_FILE
} < <(resolve_paths "$KEY_FILE")

# Probe TPM2 resource manager device. On live hosts require a real character device (-c);
# under non-root --root staging accept an existing node (-e) at <root>/dev/tpmrm0.
if [[ -n "$TPM_DEVICE" ]]; then
  PROBE_TPM_PATH="$TPM_DEVICE"
elif [[ -n "$ROOT_DIR" ]]; then
  PROBE_TPM_PATH="${ROOT_DIR}/dev/tpmrm0"
else
  PROBE_TPM_PATH="/dev/tpmrm0"
fi

TPM2_PRESENT=0
if [[ -n "$ROOT_DIR" ]]; then
  if [[ -c "$PROBE_TPM_PATH" || -e "$PROBE_TPM_PATH" ]]; then
    TPM2_PRESENT=1
  fi
else
  if [[ -c "$PROBE_TPM_PATH" ]]; then
    TPM2_PRESENT=1
  fi
fi

# Decide effective enrollment posture (strictly fail-closed for --tpm2-mode required).
EFFECTIVE_POSTURE=""
case "$TPM2_MODE" in
  required)
    if [[ "$TPM2_PRESENT" -ne 1 ]]; then
      die "TPM2 mode is 'required', but TPM2 device '${PROBE_TPM_PATH}' is absent; refusing to silently downgrade from HardwareSealed. Pass --tpm2-mode disabled only if you explicitly accept SessionEnvelope posture."
    fi
    EFFECTIVE_POSTURE="tpm2_hardware_sealed"
    ;;
  auto)
    if [[ "$TPM2_PRESENT" -eq 1 ]]; then
      EFFECTIVE_POSTURE="tpm2_hardware_sealed"
    else
      EFFECTIVE_POSTURE="absent_session_envelope"
    fi
    ;;
  disabled)
    EFFECTIVE_POSTURE="absent_session_envelope"
    ;;
esac

if [[ "$EFFECTIVE_POSTURE" == "absent_session_envelope" && "${ALAN_OS_IMAGE_BUILD:-0}" == "1" ]]; then
  die "refusing to generate or enroll a host SessionEnvelope key file during container image build (ALAN_OS_IMAGE_BUILD=1)"
fi

if [[ -L "$STAGED_CRED_ENV" ]]; then
  die "refusing to write symlinked credential env path: ${STAGED_CRED_ENV}"
fi
if [[ "$EFFECTIVE_POSTURE" == "absent_session_envelope" && -L "$STAGED_KEY_FILE" ]]; then
  die "refusing to use symlinked credential key file path: ${STAGED_KEY_FILE}"
fi

# Validate LUKS device on live execution (non-dry-run).
if [[ -n "$LUKS_DEVICE" && "$DRY_RUN" -eq 0 ]]; then
  [[ -z "$ROOT_DIR" ]] || die "--luks-device cannot be mutated alongside --root without --dry-run"
  [[ -b "$LUKS_DEVICE" ]] || die "LUKS2 target is not a block device: ${LUKS_DEVICE}"
  command -v systemd-cryptenroll >/dev/null 2>&1 || die "systemd-cryptenroll is required to enroll ${LUKS_DEVICE}"
  if [[ -n "$UNLOCK_KEY_FILE" ]]; then
    [[ -f "$UNLOCK_KEY_FILE" && ! -L "$UNLOCK_KEY_FILE" ]] || die "--unlock-key-file must be a regular non-symlink file: ${UNLOCK_KEY_FILE}"
  fi
fi

# Build credential.env payload.
if [[ "$EFFECTIVE_POSTURE" == "tpm2_hardware_sealed" ]]; then
  CRED_ENV_BODY="$(cat <<'EOF'
# Managed by /usr/libexec/alan-os/enroll-disk-and-creds.sh (ADR-0076)
# Trust posture: HardwareSealed via systemd-creds (--with-key=tpm2)
ALAN_CREDENTIAL_BACKEND=systemd-creds
ALAN_SYSTEMD_CREDS_KEY_MODE=tpm2
ALAN_OS_TPM2_POSTURE=tpm2_hardware_sealed
EOF
)"
else
  CRED_ENV_BODY="$(cat <<EOF
# Managed by /usr/libexec/alan-os/enroll-disk-and-creds.sh (ADR-0076)
# Trust posture: SessionEnvelope (No-TPM2 fallback; never fakes HardwareSealed; never uses org.freedesktop.secrets)
ALAN_CREDENTIAL_BACKEND=envelope
ALAN_CREDENTIAL_KEY_FILE=${RUNTIME_KEY_FILE}
ALAN_OS_TPM2_POSTURE=absent_session_envelope
EOF
)"
fi

if [[ "$DRY_RUN" -eq 1 ]]; then
  printf '[dry-run] tpm2_mode=%s tpm2_device=%s tpm2_present=%s posture=%s\n' \
    "$TPM2_MODE" "$PROBE_TPM_PATH" "$TPM2_PRESENT" "$EFFECTIVE_POSTURE"
  if [[ -n "$LUKS_DEVICE" ]]; then
    local_unlock_note=""
    if [[ -n "$UNLOCK_KEY_FILE" ]]; then
      local_unlock_note=" --unlock-key-file=${UNLOCK_KEY_FILE}"
    fi
    printf '[dry-run] would run: systemd-cryptenroll%s --recovery-key %s\n' "$local_unlock_note" "$LUKS_DEVICE"
    if [[ "$EFFECTIVE_POSTURE" == "tpm2_hardware_sealed" ]]; then
      printf '[dry-run] would run: systemd-cryptenroll%s --tpm2-device=auto --tpm2-pcrs=7 %s\n' "$local_unlock_note" "$LUKS_DEVICE"
    else
      printf '[dry-run] keeping LUKS2 passphrase + recovery-key slot only (no TPM2 enrollment)\n'
    fi
  else
    printf '[dry-run] --luks-device omitted; skipping LUKS2 slot enrollment\n'
  fi
  if [[ "$EFFECTIVE_POSTURE" == "absent_session_envelope" ]]; then
    printf '[dry-run] would ensure 0600 >=32-byte envelope key file at %s (runtime: %s)\n' \
      "$STAGED_KEY_FILE" "$RUNTIME_KEY_FILE"
  else
    printf '[dry-run] hardware-sealed systemd-creds selected; no static key file created\n'
  fi
  printf '[dry-run] would write %s:\n%s\n' "$STAGED_CRED_ENV" "$CRED_ENV_BODY"
  if [[ "$EFFECTIVE_POSTURE" == "tpm2_hardware_sealed" ]]; then
    printf '[dry-run] next step: confirm HardwareSealed posture with `alan doctor --json` (expect backend_id="systemd_creds", trust_level="hardware_sealed")\n'
  else
    printf '[dry-run] next step: confirm SessionEnvelope posture with `alan doctor --json` (expect backend_id="secrets_enc", trust_level="session_envelope", shared_with_same_uid_session=false)\n'
  fi
  exit 0
fi

# 1. Optional LUKS2 enrollment on live host.
if [[ -n "$LUKS_DEVICE" ]]; then
  CRYPTENROLL_UNLOCK_ARGS=()
  if [[ -n "$UNLOCK_KEY_FILE" ]]; then
    CRYPTENROLL_UNLOCK_ARGS+=("--unlock-key-file=${UNLOCK_KEY_FILE}")
  fi
  printf 'Enrolling mandatory LUKS2 recovery key slot on %s...\n' "$LUKS_DEVICE"
  systemd-cryptenroll "${CRYPTENROLL_UNLOCK_ARGS[@]}" --recovery-key "$LUKS_DEVICE"
  if [[ "$EFFECTIVE_POSTURE" == "tpm2_hardware_sealed" ]]; then
    printf 'Enrolling TPM2 PCR 7 unlock slot on %s...\n' "$LUKS_DEVICE"
    systemd-cryptenroll "${CRYPTENROLL_UNLOCK_ARGS[@]}" --tpm2-device=auto --tpm2-pcrs=7 "$LUKS_DEVICE"
  else
    printf 'No-TPM2 posture: keeping LUKS2 passphrase + mandatory recovery key slot on %s.\n' "$LUKS_DEVICE"
  fi
fi

# 2. For No-TPM2 SessionEnvelope, ensure a Host-private 0600 >=32-byte key file exists.
KEY_DIR=""
if [[ "$EFFECTIVE_POSTURE" == "absent_session_envelope" ]]; then
  if [[ "$RUNTIME_KEY_FILE" == /var/lib/alan/* ]]; then
    alan_state_dir="${ROOT_DIR}/var/lib/alan"
    [[ ! -L "$alan_state_dir" ]] || die "refusing to use symlinked Alan state directory: ${alan_state_dir}"
    install -d -m 0700 "$alan_state_dir"
    chmod 0700 "$alan_state_dir"
  fi
  KEY_DIR="$(dirname "$STAGED_KEY_FILE")"
  [[ ! -L "$KEY_DIR" ]] || die "refusing to use symlinked credential key directory: ${KEY_DIR}"
  install -d -m 0700 "$KEY_DIR"
  chmod 0700 "$KEY_DIR"
  if [[ -e "$STAGED_KEY_FILE" ]]; then
    [[ -f "$STAGED_KEY_FILE" && ! -L "$STAGED_KEY_FILE" ]] || die "existing key path is not a regular file: ${STAGED_KEY_FILE}"
    existing_mode="$(file_mode_octal "$STAGED_KEY_FILE")"
    is_private_key_file_mode "$existing_mode" || die "existing key file ${STAGED_KEY_FILE} has invalid permissions (${existing_mode}); expected 0600 or 0400 (non-executable, no special/group/other bits)"
    existing_size="$(file_size_bytes "$STAGED_KEY_FILE")"
    (( existing_size >= 32 )) || die "existing key file ${STAGED_KEY_FILE} is shorter than 32 bytes (${existing_size} bytes)"
    printf 'Preserving existing 0%s envelope key file (%s bytes): %s\n' "$existing_mode" "$existing_size" "$STAGED_KEY_FILE"
  else
    tmp_key="$(
      umask 077
      mktemp "${KEY_DIR}/.secrets.key.XXXXXX"
    )"
    cleanup_key() { rm -f "${tmp_key:-}"; }
    trap cleanup_key EXIT
    (
      umask 077
      head -c 48 /dev/urandom >"$tmp_key"
      chmod 0600 "$tmp_key"
    )
    gen_size="$(file_size_bytes "$tmp_key")"
    (( gen_size >= 32 )) || die "failed to generate >=32 bytes of key material"
    mv "$tmp_key" "$STAGED_KEY_FILE"
    trap - EXIT
    if [[ -z "$ROOT_DIR" && "$(id -u)" -eq 0 && "$RUNTIME_KEY_FILE" == /var/lib/alan/* ]] && id -u alan >/dev/null 2>&1; then
      chown alan:alan /var/lib/alan "$KEY_DIR" "$STAGED_KEY_FILE"
    fi
    printf 'Generated 0600 %s-byte SessionEnvelope key file: %s\n' "$gen_size" "$STAGED_KEY_FILE"
  fi
fi

# 3. Atomically write credential.env without widening any existing private directory.
cred_dir="$(dirname "$STAGED_CRED_ENV")"
[[ ! -L "$cred_dir" ]] || die "refusing to use symlinked credential env directory: ${cred_dir}"
cred_env_mode="0644"
if [[ -n "$KEY_DIR" && "$cred_dir" == "$KEY_DIR" ]]; then
  cred_env_mode="0600"
  chmod 0700 "$cred_dir"
elif [[ ! -d "$cred_dir" ]]; then
  install -d -m 0755 "$cred_dir"
fi
tmp_env="$(
  umask 077
  mktemp "${cred_dir}/.credential.env.XXXXXX"
)"
trap 'rm -f "${tmp_env:-}"' EXIT
printf '%s\n' "$CRED_ENV_BODY" >"$tmp_env"
chmod "$cred_env_mode" "$tmp_env"
mv "$tmp_env" "$STAGED_CRED_ENV"
trap - EXIT

printf 'Configured %s (posture=%s).\n' "$STAGED_CRED_ENV" "$EFFECTIVE_POSTURE"
if [[ "$EFFECTIVE_POSTURE" == "tpm2_hardware_sealed" ]]; then
  printf 'Verify hardware-sealed backend with: alan doctor --json\n'
  printf 'Expected: environment.credential_backend.backend_id="systemd_creds", trust_level="hardware_sealed"\n'
else
  printf 'Verify SessionEnvelope backend with: alan doctor --json\n'
  printf 'Expected: environment.credential_backend.backend_id="secrets_enc", trust_level="session_envelope", shared_with_same_uid_session=false\n'
fi

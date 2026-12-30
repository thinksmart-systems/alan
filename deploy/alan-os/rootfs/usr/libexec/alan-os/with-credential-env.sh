#!/usr/bin/env bash
set -euo pipefail

# Execute a command with AlanOS Host credential environment variables safely loaded
# from `/etc/alan-os/credential.env` and optional per-user
# `${XDG_CONFIG_HOME:-$HOME/.config}/alan-os/credential.env` (ADR-0076).
#
# Security invariants:
#   - Never `source`s or `eval`s credential env files (zero arbitrary shell execution).
#   - Refuses symlinks fail-closed.
#   - Exports ONLY the 4 allowlisted credential env keys:
#       ALAN_CREDENTIAL_BACKEND, ALAN_CREDENTIAL_KEY_FILE,
#       ALAN_SYSTEMD_CREDS_KEY_MODE, ALAN_OS_TPM2_POSTURE
#   - Clears stale keys from the system file whenever a per-user override file applies.
#
# Usage:
#   with-credential-env.sh [--system-env <path>] [--user-env <path>] [--] <command> [args...]

SYSTEM_ENV="/etc/alan-os/credential.env"
USER_ENV=""
USER_ENV_EXPLICIT=0

die() {
  printf 'with-credential-env: error: %s\n' "$*" >&2
  exit 1
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --system-env)
      SYSTEM_ENV="${2:?missing value for --system-env}"
      shift 2
      ;;
    --user-env)
      USER_ENV="${2:?missing value for --user-env}"
      USER_ENV_EXPLICIT=1
      shift 2
      ;;
    --)
      shift
      break
      ;;
    *)
      break
      ;;
  esac
done

(( $# > 0 )) || die "missing command to execute"

if [[ "$USER_ENV_EXPLICIT" -eq 0 ]]; then
  if [[ -n "${XDG_CONFIG_HOME:-}" && "${XDG_CONFIG_HOME}" == /* ]]; then
    USER_ENV="${XDG_CONFIG_HOME%/}/alan-os/credential.env"
  elif [[ -n "${HOME:-}" && "${HOME}" == /* ]]; then
    USER_ENV="${HOME%/}/.config/alan-os/credential.env"
  fi
fi

clear_cred_vars() {
  unset ALAN_CREDENTIAL_BACKEND ALAN_CREDENTIAL_KEY_FILE ALAN_SYSTEMD_CREDS_KEY_MODE ALAN_OS_TPM2_POSTURE
}

apply_env_file() {
  local file="$1"
  local clear_before="$2"
  [[ -n "$file" ]] || return 0
  if [[ -L "$file" ]]; then
    die "refusing to load symlinked credential env file: ${file}"
  fi
  if [[ ! -e "$file" ]]; then
    return 0
  fi
  if [[ ! -f "$file" ]]; then
    die "credential env path is not a regular file: ${file}"
  fi
  if [[ ! -r "$file" ]]; then
    return 0
  fi

  local found=0
  local has_backend=0 val_backend=""
  local has_key_file=0 val_key_file=""
  local has_key_mode=0 val_key_mode=""
  local has_posture=0 val_posture=""

  local line key val
  while IFS= read -r line || [[ -n "$line" ]]; do
    line="${line%$'\r'}"
    [[ "$line" =~ ^[[:space:]]*(#|$) ]] && continue
    [[ "$line" == *"="* ]] || continue
    key="${line%%=*}"
    val="${line#*=}"
    key="${key#"${key%%[![:space:]]*}"}"
    key="${key%"${key##*[![:space:]]}"}"
    val="${val#"${val%%[![:space:]]*}"}"
    val="${val%"${val##*[![:space:]]}"}"
    if [[ "$val" == \"*\" && "$val" == *\" && ${#val} -ge 2 ]]; then
      val="${val:1:${#val}-2}"
    elif [[ "$val" == \'*\' && "$val" == *\' && ${#val} -ge 2 ]]; then
      val="${val:1:${#val}-2}"
    fi
    case "$key" in
      ALAN_CREDENTIAL_BACKEND)
        has_backend=1; val_backend="$val"; found=1
        ;;
      ALAN_CREDENTIAL_KEY_FILE)
        has_key_file=1; val_key_file="$val"; found=1
        ;;
      ALAN_SYSTEMD_CREDS_KEY_MODE)
        has_key_mode=1; val_key_mode="$val"; found=1
        ;;
      ALAN_OS_TPM2_POSTURE)
        has_posture=1; val_posture="$val"; found=1
        ;;
    esac
  done <"$file"

  if [[ "$found" -eq 1 ]]; then
    if [[ "$clear_before" -eq 1 ]]; then
      clear_cred_vars
    fi
    if [[ "$has_backend" -eq 1 ]]; then export ALAN_CREDENTIAL_BACKEND="$val_backend"; fi
    if [[ "$has_key_file" -eq 1 ]]; then export ALAN_CREDENTIAL_KEY_FILE="$val_key_file"; fi
    if [[ "$has_key_mode" -eq 1 ]]; then export ALAN_SYSTEMD_CREDS_KEY_MODE="$val_key_mode"; fi
    if [[ "$has_posture" -eq 1 ]]; then export ALAN_OS_TPM2_POSTURE="$val_posture"; fi
  fi
  return 0
}

apply_env_file "$SYSTEM_ENV" 1
if [[ -n "$USER_ENV" && "$USER_ENV" != "$SYSTEM_ENV" ]]; then
  apply_env_file "$USER_ENV" 1
fi

exec "$@"

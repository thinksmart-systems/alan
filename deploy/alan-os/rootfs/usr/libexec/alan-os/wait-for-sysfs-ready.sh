#!/usr/bin/env bash
set -euo pipefail

# Wait for `alan-sys-compositor.service` to bind `sys-security.sock` and `sys-win.sock`
# before `alan-gui` probes `/mnt/sys/*` (avoiding one-shot OnceLock fallback on startup race).
#
# Usage:
#   wait-for-sysfs-ready.sh [--dir <abs-dir>] [--timeout-ms <ms>] [--interval-ms <ms>]

SYSFS_DIR=""
TIMEOUT_MS=10000
INTERVAL_MS=100

usage() {
  sed -n '3,7p' "$0"
}

die() {
  printf 'wait-for-sysfs-ready: error: %s\n' "$*" >&2
  exit 1
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dir)
      SYSFS_DIR="${2:?missing value for --dir}"
      shift 2
      ;;
    --timeout-ms)
      TIMEOUT_MS="${2:?missing value for --timeout-ms}"
      shift 2
      ;;
    --interval-ms)
      INTERVAL_MS="${2:?missing value for --interval-ms}"
      shift 2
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

if [[ -z "$SYSFS_DIR" ]]; then
  if [[ -n "${ALAN_SYSFS_DIR:-}" ]]; then
    SYSFS_DIR="$ALAN_SYSFS_DIR"
  elif [[ -n "${XDG_RUNTIME_DIR:-}" ]]; then
    SYSFS_DIR="${XDG_RUNTIME_DIR}/alan/sys"
  else
    die "no sysfs directory specified; pass --dir or set ALAN_SYSFS_DIR / XDG_RUNTIME_DIR"
  fi
fi

[[ "$SYSFS_DIR" == /* ]] || die "--dir must be an absolute path: $SYSFS_DIR"
[[ "$TIMEOUT_MS" =~ ^[0-9]+$ ]] || die "--timeout-ms must be a non-negative integer: $TIMEOUT_MS"
[[ "$INTERVAL_MS" =~ ^[0-9]+$ ]] && (( INTERVAL_MS >= 10 )) || die "--interval-ms must be an integer >= 10: $INTERVAL_MS"

SYSFS_DIR="${SYSFS_DIR%/}"
SEC_SOCK="${SYSFS_DIR}/sys-security.sock"
WIN_SOCK="${SYSFS_DIR}/sys-win.sock"

is_ready() {
  [[ -S "$SEC_SOCK" && ! -L "$SEC_SOCK" && -S "$WIN_SOCK" && ! -L "$WIN_SOCK" ]]
}

if is_ready; then
  exit 0
fi

sleep_secs="$(awk -v ms="$INTERVAL_MS" 'BEGIN { printf "%.3f", ms / 1000 }')"
elapsed=0
while (( elapsed < TIMEOUT_MS )); do
  sleep "$sleep_secs"
  elapsed=$((elapsed + INTERVAL_MS))
  if is_ready; then
    exit 0
  fi
done

die "timed out after ${TIMEOUT_MS}ms waiting for ${SEC_SOCK} and ${WIN_SOCK}"

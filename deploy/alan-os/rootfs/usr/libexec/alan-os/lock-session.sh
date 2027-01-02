#!/usr/bin/env bash
set -euo pipefail

# Argv-only, flock-guarded single-instance AlanOS Wayland session locker (ADR-0076).
#
# Prevents duplicate `ext-session-lock-v1` clients via a non-blocking exclusive `flock` on
# `$XDG_RUNTIME_DIR/alan/lock.flock` and fails closed if `alan-greeter` is missing or symlinked.
#
# Usage:
#   lock-session.sh \
#     [--dry-run] \
#     [--alan-greeter-bin <abs-path>] \
#     [--lock-file <abs-path>] \
#     [--flock-bin <abs-path>]

DRY_RUN=0
ALAN_GREETER_BIN=""
LOCK_FILE=""
FLOCK_BIN=""

usage() {
  sed -n '3,14p' "$0"
}

die() {
  printf 'lock-session: error: %s\n' "$*" >&2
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

ensure_private_dir() {
  local dir="$1"
  [[ ! -L "$dir" ]] || die "refusing to use symlinked runtime directory: ${dir}"
  if [[ -e "$dir" ]]; then
    [[ -d "$dir" ]] || die "runtime path exists and is not a directory: ${dir}"
    chmod 0700 "$dir"
  else
    install -d -m 0700 "$dir"
  fi
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    --alan-greeter-bin)
      ALAN_GREETER_BIN="${2:?missing value for --alan-greeter-bin}"
      shift 2
      ;;
    --lock-file)
      LOCK_FILE="${2:?missing value for --lock-file}"
      shift 2
      ;;
    --flock-bin)
      FLOCK_BIN="${2:?missing value for --flock-bin}"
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

if [[ -n "$ALAN_GREETER_BIN" ]]; then
  validate_abs_path "--alan-greeter-bin" "$ALAN_GREETER_BIN"
fi
if [[ -n "$LOCK_FILE" ]]; then
  validate_abs_path "--lock-file" "$LOCK_FILE"
fi
if [[ -n "$FLOCK_BIN" ]]; then
  validate_abs_path "--flock-bin" "$FLOCK_BIN"
fi

# Resolve `alan-greeter` fail-closed: immutable `/usr/bin` -> `/usr/local/bin`.
resolved_greeter="$ALAN_GREETER_BIN"
if [[ -z "$resolved_greeter" ]]; then
  if [[ -e "/usr/bin/alan-greeter" || -L "/usr/bin/alan-greeter" ]]; then
    resolved_greeter="/usr/bin/alan-greeter"
  elif [[ -e "/usr/local/bin/alan-greeter" || -L "/usr/local/bin/alan-greeter" ]]; then
    resolved_greeter="/usr/local/bin/alan-greeter"
  else
    die "alan-greeter binary is not installed at /usr/bin/alan-greeter (or /usr/local/bin/alan-greeter); cannot lock session fail-closed"
  fi
elif [[ ! -e "$resolved_greeter" && ! -L "$resolved_greeter" ]]; then
  die "alan-greeter binary is not installed at ${resolved_greeter}; cannot lock session fail-closed"
fi
if [[ -L "$resolved_greeter" || ! -f "$resolved_greeter" || ! -x "$resolved_greeter" ]]; then
  die "alan-greeter binary must be an executable non-symlink regular file: ${resolved_greeter}"
fi

if [[ -z "$LOCK_FILE" ]]; then
  [[ -n "${XDG_RUNTIME_DIR:-}" ]] || die "XDG_RUNTIME_DIR is unset and --lock-file was not provided"
  validate_abs_path "XDG_RUNTIME_DIR" "$XDG_RUNTIME_DIR"
  runtime_base="${XDG_RUNTIME_DIR%/}"
  if [[ "$DRY_RUN" -eq 0 ]]; then
    ensure_private_dir "${runtime_base}/alan"
  fi
  LOCK_FILE="${runtime_base}/alan/lock.flock"
else
  lock_parent="$(dirname "$LOCK_FILE")"
  [[ ! -L "$lock_parent" ]] || die "refusing to use symlinked lock directory: ${lock_parent}"
  if [[ "$DRY_RUN" -eq 0 && ! -e "$lock_parent" ]]; then
    install -d -m 0700 "$lock_parent"
  fi
fi

if [[ -L "$LOCK_FILE" ]]; then
  die "refusing to use symlinked lock file: ${LOCK_FILE}"
fi

if [[ "$DRY_RUN" -eq 1 ]]; then
  printf '[dry-run] lock-session flock=%q exec: %q --mode lock\n' "$LOCK_FILE" "$resolved_greeter"
  exit 0
fi

resolved_flock="$FLOCK_BIN"
if [[ -z "$resolved_flock" ]]; then
  if command -v flock >/dev/null 2>&1; then
    resolved_flock="$(command -v flock)"
  else
    die "flock utility is required for single-instance session locking"
  fi
fi
if [[ -L "$resolved_flock" || ! -f "$resolved_flock" || ! -x "$resolved_flock" ]]; then
  die "flock binary must be an executable non-symlink regular file: ${resolved_flock}"
fi

umask 077
exec 9>"$LOCK_FILE"
if ! "$resolved_flock" -n 9; then
  printf 'lock-session: session lock is already active (%s)\n' "$LOCK_FILE" >&2
  exit 0
fi

exec "$resolved_greeter" --mode lock

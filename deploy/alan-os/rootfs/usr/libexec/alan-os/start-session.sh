#!/usr/bin/env bash
set -euo pipefail

# Safe argv-only AlanOS Wayland session launcher for greetd / wayland-sessions (ADR-0076).
#
# Supports dual-session desktop operation (`niri` and `alan-comp`):
#   - `niri`:      loads enrolled AlanOS credential env via `with-credential-env.sh` and
#                  execs `/usr/bin/niri --config /etc/alan-os/niri/config.kdl` (preserving
#                  existing AlanOS niri behavior where `niri/config.kdl` exports `NIRI_SOCKET`
#                  and starts `alan-sys-compositor.service` + host/gui units).
#   - `alan-comp`: prevents same-boot `niri -> alan-comp` socket races by stopping any lingering
#                  `alan-sys-compositor.service` and unsetting `NIRI_SOCKET` in `systemd --user`,
#                  ensures `0700` `$XDG_RUNTIME_DIR/alan/sys`, loads enrolled credential env via
#                  `with-credential-env.sh`, and execs `alan-comp --privileged-shell --config /etc/alan-os/alan-comp.toml`
#                  (resolving immutable `/usr/bin/alan-comp` first, falling back to `/usr/local/bin/alan-comp`,
#                  and failing closed with a clear diagnostic if neither is installed).
#
# Usage:
#   start-session.sh \
#     [--dry-run] \
#     [--niri-bin <abs-path>] \
#     [--niri-config <abs-path>] \
#     [--alan-comp-bin <abs-path>] \
#     [--alan-comp-config <abs-path>] \
#     [--with-cred-bin <abs-path>] \
#     [--systemctl-bin <abs-path>] \
#     <niri|alan-comp>

DRY_RUN=0
NIRI_BIN="/usr/bin/niri"
NIRI_CONFIG="/etc/alan-os/niri/config.kdl"
ALAN_COMP_BIN=""
ALAN_COMP_CONFIG="/etc/alan-os/alan-comp.toml"
WITH_CRED_BIN="/usr/libexec/alan-os/with-credential-env.sh"
SYSTEMCTL_BIN=""
SESSION=""

usage() {
  sed -n '3,27p' "$0"
}

die() {
  printf 'start-session: error: %s\n' "$*" >&2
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
    --niri-bin)
      NIRI_BIN="${2:?missing value for --niri-bin}"
      shift 2
      ;;
    --niri-config)
      NIRI_CONFIG="${2:?missing value for --niri-config}"
      shift 2
      ;;
    --alan-comp-bin)
      ALAN_COMP_BIN="${2:?missing value for --alan-comp-bin}"
      shift 2
      ;;
    --alan-comp-config)
      ALAN_COMP_CONFIG="${2:?missing value for --alan-comp-config}"
      shift 2
      ;;
    --with-cred-bin)
      WITH_CRED_BIN="${2:?missing value for --with-cred-bin}"
      shift 2
      ;;
    --systemctl-bin)
      SYSTEMCTL_BIN="${2:?missing value for --systemctl-bin}"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    -*)
      die "unknown option: $1"
      ;;
    *)
      if [[ -n "$SESSION" ]]; then
        die "unexpected extra argument: $1"
      fi
      SESSION="$1"
      shift
      ;;
  esac
done

case "$SESSION" in
  niri|alan-comp) ;;
  "") die "session argument is required (expected 'niri' or 'alan-comp')" ;;
  *) die "unknown session '${SESSION}' (expected 'niri' or 'alan-comp')" ;;
esac

validate_abs_path "--niri-bin" "$NIRI_BIN"
validate_abs_path "--niri-config" "$NIRI_CONFIG"
if [[ -n "$ALAN_COMP_BIN" ]]; then
  validate_abs_path "--alan-comp-bin" "$ALAN_COMP_BIN"
fi
validate_abs_path "--alan-comp-config" "$ALAN_COMP_CONFIG"
validate_abs_path "--with-cred-bin" "$WITH_CRED_BIN"
if [[ -n "$SYSTEMCTL_BIN" ]]; then
  validate_abs_path "--systemctl-bin" "$SYSTEMCTL_BIN"
fi

if [[ "$DRY_RUN" -eq 0 ]]; then
  [[ -f "$WITH_CRED_BIN" && ! -L "$WITH_CRED_BIN" && -x "$WITH_CRED_BIN" ]] \
    || die "credential wrapper is missing or not executable: ${WITH_CRED_BIN}"
fi

if [[ "$SESSION" == "niri" ]]; then
  if [[ "$DRY_RUN" -eq 1 ]]; then
    printf '[dry-run] session=niri exec: %q %q --config %q\n' \
      "$WITH_CRED_BIN" "$NIRI_BIN" "$NIRI_CONFIG"
    exit 0
  fi
  [[ -f "$NIRI_BIN" && ! -L "$NIRI_BIN" && -x "$NIRI_BIN" ]] \
    || die "niri compositor binary is not installed or not executable: ${NIRI_BIN}"
  [[ -f "$NIRI_CONFIG" && ! -L "$NIRI_CONFIG" ]] \
    || die "niri config is missing or symlinked: ${NIRI_CONFIG}"

  export XDG_SESSION_TYPE=wayland
  export XDG_CURRENT_DESKTOP="AlanOS:niri"
  export GDK_BACKEND=wayland
  exec "$WITH_CRED_BIN" "$NIRI_BIN" --config "$NIRI_CONFIG"
fi

# alan-comp session path: prefer immutable /usr/bin/alan-comp, fall back to
# /usr/local/bin/alan-comp for local dev installs, and fail closed cleanly if absent.
resolved_alan_comp="$ALAN_COMP_BIN"
if [[ -z "$resolved_alan_comp" ]]; then
  if [[ -e "/usr/bin/alan-comp" || -L "/usr/bin/alan-comp" ]]; then
    resolved_alan_comp="/usr/bin/alan-comp"
  elif [[ -e "/usr/local/bin/alan-comp" || -L "/usr/local/bin/alan-comp" ]]; then
    resolved_alan_comp="/usr/local/bin/alan-comp"
  else
    die "alan-comp binary is not installed at /usr/bin/alan-comp (or /usr/local/bin/alan-comp); install apps/alan-comp (e.g. assemble-alan-os.sh --local-alan-comp-bin /path/to/alan-comp) or select 'AlanOS (niri)' in tuigreet"
  fi
elif [[ ! -e "$resolved_alan_comp" && ! -L "$resolved_alan_comp" ]]; then
  die "alan-comp binary is not installed at ${resolved_alan_comp}; install apps/alan-comp (e.g. assemble-alan-os.sh --local-alan-comp-bin /path/to/alan-comp) or select 'AlanOS (niri)' in tuigreet"
fi
if [[ -L "$resolved_alan_comp" || ! -f "$resolved_alan_comp" || ! -x "$resolved_alan_comp" ]]; then
  die "alan-comp binary must be an executable non-symlink regular file: ${resolved_alan_comp}"
fi

if [[ "$DRY_RUN" -eq 0 ]]; then
  [[ -f "$ALAN_COMP_CONFIG" && ! -L "$ALAN_COMP_CONFIG" ]] \
    || die "alan-comp config is missing or symlinked: ${ALAN_COMP_CONFIG}"
fi

resolved_systemctl="$SYSTEMCTL_BIN"
if [[ -z "$resolved_systemctl" ]] && command -v systemctl >/dev/null 2>&1; then
  resolved_systemctl="$(command -v systemctl)"
fi

if [[ "$DRY_RUN" -eq 1 ]]; then
  printf '[dry-run] session=alan-comp preflight: systemctl --user stop alan-sys-compositor.service; systemctl --user unset-environment NIRI_SOCKET\n'
  printf '[dry-run] session=alan-comp exec: %q %q --privileged-shell --config %q\n' \
    "$WITH_CRED_BIN" "$resolved_alan_comp" "$ALAN_COMP_CONFIG"
  exit 0
fi

# Prevent same-boot `niri -> alan-comp` socket ownership races on /srv/sys-*.sock.
if [[ -n "$resolved_systemctl" && -x "$resolved_systemctl" ]]; then
  "$resolved_systemctl" --user stop alan-sys-compositor.service >/dev/null 2>&1 || true
  "$resolved_systemctl" --user unset-environment NIRI_SOCKET >/dev/null 2>&1 || true
fi
unset NIRI_SOCKET

if [[ -n "${XDG_RUNTIME_DIR:-}" ]]; then
  validate_abs_path "XDG_RUNTIME_DIR" "$XDG_RUNTIME_DIR"
  runtime_base="${XDG_RUNTIME_DIR%/}"
  ensure_private_dir "${runtime_base}/alan"
  ensure_private_dir "${runtime_base}/alan/sys"
  if [[ -z "${ALAN_SYSFS_DIR:-}" ]]; then
    export ALAN_SYSFS_DIR="${runtime_base}/alan/sys"
  fi
fi

export XDG_SESSION_TYPE=wayland
export XDG_CURRENT_DESKTOP="AlanOS:alan-comp"
export GDK_BACKEND=wayland
exec "$WITH_CRED_BIN" "$resolved_alan_comp" --privileged-shell --config "$ALAN_COMP_CONFIG"

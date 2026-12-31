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
#                  `alan-sys-compositor.service` and unsetting `NIRI_SOCKET` / `WAYLAND_DISPLAY`
#                  in `systemd --user`, ensures `0700` `$XDG_RUNTIME_DIR/alan/sys`, loads enrolled
#                  credential env via `with-credential-env.sh`, supervises `alan-comp
#                  --privileged-shell --config /etc/alan-os/alan-comp.toml` (resolving immutable
#                  `/usr/bin/alan-comp` first, falling back to `/usr/local/bin/alan-comp`, and
#                  failing closed if neither is installed), and once `sys-win.sock`,
#                  `sys-security.sock`, and a live Wayland socket bind, imports session env into
#                  `systemd --user` + D-Bus and starts `alan-sys-host.service`,
#                  `alan-host.service`, and `alan-gui.service` (never `alan-sys-compositor.service`).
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
#     [--dbus-update-bin <abs-path>] \
#     [--ready-timeout-ms <ms>] \
#     [--ready-interval-ms <ms>] \
#     <niri|alan-comp>

DRY_RUN=0
NIRI_BIN="/usr/bin/niri"
NIRI_CONFIG="/etc/alan-os/niri/config.kdl"
ALAN_COMP_BIN=""
ALAN_COMP_CONFIG="/etc/alan-os/alan-comp.toml"
WITH_CRED_BIN="/usr/libexec/alan-os/with-credential-env.sh"
SYSTEMCTL_BIN=""
DBUS_UPDATE_BIN=""
READY_TIMEOUT_MS=15000
READY_INTERVAL_MS=100
SESSION=""

usage() {
  sed -n '3,34p' "$0"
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
    --dbus-update-bin)
      DBUS_UPDATE_BIN="${2:?missing value for --dbus-update-bin}"
      shift 2
      ;;
    --ready-timeout-ms)
      READY_TIMEOUT_MS="${2:?missing value for --ready-timeout-ms}"
      shift 2
      ;;
    --ready-interval-ms)
      READY_INTERVAL_MS="${2:?missing value for --ready-interval-ms}"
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
if [[ -n "$DBUS_UPDATE_BIN" ]]; then
  validate_abs_path "--dbus-update-bin" "$DBUS_UPDATE_BIN"
fi
[[ "$READY_TIMEOUT_MS" =~ ^[0-9]+$ ]] \
  || die "--ready-timeout-ms must be a non-negative integer: ${READY_TIMEOUT_MS}"
if ! [[ "$READY_INTERVAL_MS" =~ ^[0-9]+$ ]] || (( READY_INTERVAL_MS < 10 )); then
  die "--ready-interval-ms must be an integer >= 10: ${READY_INTERVAL_MS}"
fi

socket_identity() {
  local sock="$1"
  if [[ -S "$sock" && ! -L "$sock" ]]; then
    stat -c '%d:%i' "$sock" 2>/dev/null || stat -f '%d:%i' "$sock" 2>/dev/null || printf 'present'
  fi
}

snapshot_wayland_sockets() {
  local dir="$1"
  local cand name id
  [[ -n "$dir" && -d "$dir" ]] || return 0
  for cand in "${dir}"/wayland-[0-9]*; do
    [[ -S "$cand" && ! -L "$cand" ]] || continue
    name="${cand##*/}"
    [[ "$name" =~ ^wayland-[0-9]+$ ]] || continue
    id="$(socket_identity "$cand")"
    printf '%s=%s\n' "$name" "$id"
  done
}

was_preexisting_wayland_socket() {
  local snapshot="$1"
  local entry="$2"
  local line
  [[ -n "$snapshot" ]] || return 1
  while IFS= read -r line; do
    if [[ "$line" == "$entry" ]]; then
      return 0
    fi
  done <<< "$snapshot"
  return 1
}

sysfs_sockets_ready() {
  local sysfs_dir="$1"
  local pre_win_id="$2"
  local pre_sec_id="$3"
  local win_sock="${sysfs_dir}/sys-win.sock"
  local sec_sock="${sysfs_dir}/sys-security.sock"
  local cur_win_id cur_sec_id

  [[ -S "$win_sock" && ! -L "$win_sock" && -S "$sec_sock" && ! -L "$sec_sock" ]] || return 1
  if [[ -n "$pre_win_id" ]]; then
    cur_win_id="$(socket_identity "$win_sock")"
    [[ "$cur_win_id" != "$pre_win_id" ]] || return 1
  fi
  if [[ -n "$pre_sec_id" ]]; then
    cur_sec_id="$(socket_identity "$sec_sock")"
    [[ "$cur_sec_id" != "$pre_sec_id" ]] || return 1
  fi
  return 0
}

detect_wayland_display() {
  local dir="$1"
  local preset="$2"
  local snapshot="$3"
  local sock_path cand name id

  if [[ -n "$preset" ]]; then
    sock_path="$preset"
    if [[ "$preset" != /* ]]; then
      [[ -n "$dir" ]] || return 1
      sock_path="${dir}/${preset}"
    fi
    if [[ -S "$sock_path" && ! -L "$sock_path" ]]; then
      printf '%s\n' "$preset"
      return 0
    fi
    return 1
  fi

  [[ -n "$dir" && -d "$dir" ]] || return 1
  for cand in "${dir}"/wayland-[0-9]*; do
    [[ -S "$cand" && ! -L "$cand" ]] || continue
    name="${cand##*/}"
    [[ "$name" =~ ^wayland-[0-9]+$ ]] || continue
    id="$(socket_identity "$cand")"
    if ! was_preexisting_wayland_socket "$snapshot" "${name}=${id}"; then
      printf '%s\n' "$name"
      return 0
    fi
  done
  return 1
}

bootstrap_alan_comp_session() {
  local comp_pid="$1"
  local runtime_dir="$2"
  local sysfs_dir="$3"
  local preset_wayland="$4"
  local pre_win_id="$5"
  local pre_sec_id="$6"
  local pre_wayland_snapshot="$7"
  local systemctl_bin="$8"
  local dbus_update_bin="$9"
  local timeout_ms="${10}"
  local interval_ms="${11}"

  local sleep_pid=""
  trap 'if [[ -n "${sleep_pid:-}" ]]; then kill "$sleep_pid" 2>/dev/null || true; fi; exit 0' TERM INT

  local sleep_secs elapsed detected_wayland
  sleep_secs="$(awk -v ms="$interval_ms" 'BEGIN { printf "%.3f", ms / 1000 }')"
  elapsed=0
  detected_wayland=""

  while true; do
    kill -0 "$comp_pid" 2>/dev/null || return 0
    if sysfs_sockets_ready "$sysfs_dir" "$pre_win_id" "$pre_sec_id"; then
      if detected_wayland="$(detect_wayland_display "$runtime_dir" "$preset_wayland" "$pre_wayland_snapshot")"; then
        break
      fi
    fi
    if (( elapsed >= timeout_ms )); then
      printf 'start-session: warning: timed out after %sms waiting for alan-comp readiness (%s/sys-{win,security}.sock + Wayland socket)\n' \
        "$timeout_ms" "$sysfs_dir" >&2
      return 0
    fi
    sleep "$sleep_secs" &
    sleep_pid=$!
    wait "$sleep_pid" 2>/dev/null || true
    sleep_pid=""
    elapsed=$((elapsed + interval_ms))
  done

  kill -0 "$comp_pid" 2>/dev/null || return 0

  export WAYLAND_DISPLAY="$detected_wayland"
  unset NIRI_SOCKET

  if [[ -n "$systemctl_bin" && -x "$systemctl_bin" ]]; then
    if ! "$systemctl_bin" --user import-environment \
      WAYLAND_DISPLAY XDG_CURRENT_DESKTOP XDG_SESSION_TYPE GDK_BACKEND ALAN_SYSFS_DIR >/dev/null 2>&1; then
      printf 'start-session: warning: systemctl --user import-environment failed\n' >&2
    fi
  fi

  if [[ -n "$dbus_update_bin" && -x "$dbus_update_bin" ]]; then
    "$dbus_update_bin" --systemd \
      WAYLAND_DISPLAY XDG_CURRENT_DESKTOP XDG_SESSION_TYPE GDK_BACKEND ALAN_SYSFS_DIR >/dev/null 2>&1 || true
  fi

  kill -0 "$comp_pid" 2>/dev/null || return 0

  if [[ -n "$systemctl_bin" && -x "$systemctl_bin" ]]; then
    if ! "$systemctl_bin" --user start --no-block \
      alan-sys-host.service alan-host.service alan-gui.service >/dev/null 2>&1; then
      printf 'start-session: warning: systemctl --user start failed for AlanOS desktop units\n' >&2
    fi
  fi
}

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

resolved_dbus_update="$DBUS_UPDATE_BIN"
if [[ -z "$resolved_dbus_update" ]] && command -v dbus-update-activation-environment >/dev/null 2>&1; then
  resolved_dbus_update="$(command -v dbus-update-activation-environment)"
fi

if [[ "$DRY_RUN" -eq 1 ]]; then
  printf '[dry-run] session=alan-comp preflight: systemctl --user stop alan-sys-compositor.service; systemctl --user unset-environment NIRI_SOCKET WAYLAND_DISPLAY\n'
  printf '[dry-run] session=alan-comp exec: %q %q --privileged-shell --config %q\n' \
    "$WITH_CRED_BIN" "$resolved_alan_comp" "$ALAN_COMP_CONFIG"
  printf '[dry-run] session=alan-comp bootstrap (timeout=%sms interval=%sms): wait for sys-win.sock + sys-security.sock + Wayland socket; systemctl --user import-environment WAYLAND_DISPLAY XDG_CURRENT_DESKTOP XDG_SESSION_TYPE GDK_BACKEND ALAN_SYSFS_DIR; dbus-update-activation-environment --systemd WAYLAND_DISPLAY XDG_CURRENT_DESKTOP XDG_SESSION_TYPE GDK_BACKEND ALAN_SYSFS_DIR; systemctl --user start --no-block alan-sys-host.service alan-host.service alan-gui.service\n' \
    "$READY_TIMEOUT_MS" "$READY_INTERVAL_MS"
  exit 0
fi

# Prevent same-boot `niri -> alan-comp` socket ownership races on /srv/sys-*.sock
# and clear stale Wayland session variables before alan-comp binds its own socket.
if [[ -n "$resolved_systemctl" && -x "$resolved_systemctl" ]]; then
  "$resolved_systemctl" --user stop alan-sys-compositor.service >/dev/null 2>&1 || true
  "$resolved_systemctl" --user unset-environment NIRI_SOCKET WAYLAND_DISPLAY >/dev/null 2>&1 || true
fi
unset NIRI_SOCKET

preset_wayland_display="${WAYLAND_DISPLAY:-}"
if [[ -n "$preset_wayland_display" ]]; then
  [[ "$preset_wayland_display" != *$'\n'* && "$preset_wayland_display" != *$'\r'* ]] \
    || die "WAYLAND_DISPLAY must not contain newlines"
  if [[ "$preset_wayland_display" == /* ]]; then
    validate_abs_path "WAYLAND_DISPLAY" "$preset_wayland_display"
  else
    [[ "$preset_wayland_display" != */* && "$preset_wayland_display" != "." && "$preset_wayland_display" != ".." ]] \
      || die "WAYLAND_DISPLAY must be a socket name or absolute path: ${preset_wayland_display}"
  fi
fi

runtime_base=""
if [[ -n "${XDG_RUNTIME_DIR:-}" ]]; then
  validate_abs_path "XDG_RUNTIME_DIR" "$XDG_RUNTIME_DIR"
  runtime_base="${XDG_RUNTIME_DIR%/}"
  ensure_private_dir "${runtime_base}/alan"
  ensure_private_dir "${runtime_base}/alan/sys"
  if [[ -z "${ALAN_SYSFS_DIR:-}" ]]; then
    export ALAN_SYSFS_DIR="${runtime_base}/alan/sys"
  fi
fi
if [[ -n "${ALAN_SYSFS_DIR:-}" ]]; then
  validate_abs_path "ALAN_SYSFS_DIR" "$ALAN_SYSFS_DIR"
  ALAN_SYSFS_DIR="${ALAN_SYSFS_DIR%/}"
  export ALAN_SYSFS_DIR
fi

pre_win_id=""
pre_sec_id=""
pre_wayland_snapshot=""
if [[ -n "${ALAN_SYSFS_DIR:-}" ]]; then
  pre_win_id="$(socket_identity "${ALAN_SYSFS_DIR}/sys-win.sock")"
  pre_sec_id="$(socket_identity "${ALAN_SYSFS_DIR}/sys-security.sock")"
fi
if [[ -n "$runtime_base" ]]; then
  pre_wayland_snapshot="$(snapshot_wayland_sockets "$runtime_base")"
fi

export XDG_SESSION_TYPE=wayland
export XDG_CURRENT_DESKTOP="AlanOS:alan-comp"
export GDK_BACKEND=wayland

comp_pid=""
helper_pid=""

cleanup_helper() {
  if [[ -n "${helper_pid:-}" ]]; then
    if kill -0 "$helper_pid" 2>/dev/null; then
      kill "$helper_pid" 2>/dev/null || true
    fi
    wait "$helper_pid" 2>/dev/null || true
    helper_pid=""
  fi
}

# Invoked indirectly via TERM/INT traps below.
# shellcheck disable=SC2329
forward_signal() {
  local sig="$1"
  if [[ -n "${comp_pid:-}" ]] && kill -0 "$comp_pid" 2>/dev/null; then
    kill "-${sig}" "$comp_pid" 2>/dev/null || true
  fi
}

trap cleanup_helper EXIT
trap 'forward_signal TERM' TERM
trap 'forward_signal INT' INT

"$WITH_CRED_BIN" "$resolved_alan_comp" --privileged-shell --config "$ALAN_COMP_CONFIG" &
comp_pid=$!

if [[ -n "${ALAN_SYSFS_DIR:-}" && ( -n "$runtime_base" || "$preset_wayland_display" == /* ) ]]; then
  bootstrap_alan_comp_session \
    "$comp_pid" \
    "$runtime_base" \
    "$ALAN_SYSFS_DIR" \
    "$preset_wayland_display" \
    "$pre_win_id" \
    "$pre_sec_id" \
    "$pre_wayland_snapshot" \
    "$resolved_systemctl" \
    "$resolved_dbus_update" \
    "$READY_TIMEOUT_MS" \
    "$READY_INTERVAL_MS" </dev/null >/dev/null &
  helper_pid=$!
fi

comp_status=0
while true; do
  if wait "$comp_pid"; then
    comp_status=0
    break
  else
    rc=$?
    if kill -0 "$comp_pid" 2>/dev/null; then
      continue
    fi
    comp_status=$rc
    break
  fi
done

cleanup_helper
exit "$comp_status"

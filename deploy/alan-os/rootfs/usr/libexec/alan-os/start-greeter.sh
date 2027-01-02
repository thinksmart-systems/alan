#!/usr/bin/env bash
set -euo pipefail

# Argv-only AlanOS greetd greeter launcher with clean tuigreet fallback (ADR-0076).
#
# Launches the unified #0c0e11 graphical greeter stack:
#   alan-comp --greeter --plymouth-handover -- \
#     alan-greeter --mode greeter --default-compositor <alan-comp|niri> \
#     --session-launcher /usr/libexec/alan-os/start-session.sh
# whenever both `alan-comp` and `alan-greeter` are installed as executable non-symlink
# regular files (`/usr/bin` -> `/usr/local/bin`). Cleanly falls back to `tuigreet` ONLY
# if either binary is absent.
#
# Usage:
#   start-greeter.sh \
#     [--dry-run] \
#     [--default-compositor <alan-comp|niri>] \
#     [--alan-comp-bin <abs-path>] \
#     [--alan-greeter-bin <abs-path>] \
#     [--tuigreet-bin <abs-path>] \
#     [--session-launcher <abs-path>] \
#     [--assembly-env <abs-path>]

DRY_RUN=0
DEFAULT_COMPOSITOR=""
ALAN_COMP_BIN=""
ALAN_GREETER_BIN=""
TUIGREET_BIN="/usr/bin/tuigreet"
SESSION_LAUNCHER="/usr/libexec/alan-os/start-session.sh"
ASSEMBLY_ENV="/etc/alan-os/assembly.env"

usage() {
  sed -n '3,22p' "$0"
}

die() {
  printf 'start-greeter: error: %s\n' "$*" >&2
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

# Safe KEY=VALUE reader without executing shell code.
read_env_key() {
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
    key="${key#"${key%%[![:space:]]*}"}"
    key="${key%"${key##*[![:space:]]}"}"
    if [[ "$key" == "$wanted" ]]; then
      val="${val#"${val%%[![:space:]]*}"}"
      val="${val%"${val##*[![:space:]]}"}"
      if [[ "$val" == \"*\" && "$val" == *\" && ${#val} -ge 2 ]]; then
        val="${val:1:${#val}-2}"
      elif [[ "$val" == \'*\' && "$val" == *\' && ${#val} -ge 2 ]]; then
        val="${val:1:${#val}-2}"
      fi
      printf '%s' "$val"
      return 0
    fi
  done <"$file"
  return 1
}

# Resolve a binary from an explicit override or immutable `/usr/bin` -> `/usr/local/bin`.
# Sets RESOLVED_BIN and returns 0 if installed; returns 1 if absent; exits fail-closed
# (in the current shell, never inside a subshell) if a path exists but is symlinked or
# not an executable regular file.
RESOLVED_BIN=""
resolve_optional_bin() {
  local name="$1"
  local explicit="$2"
  local cand=""
  RESOLVED_BIN=""

  if [[ -n "$explicit" ]]; then
    if [[ ! -e "$explicit" && ! -L "$explicit" ]]; then
      return 1
    fi
    cand="$explicit"
  else
    if [[ -e "/usr/bin/${name}" || -L "/usr/bin/${name}" ]]; then
      cand="/usr/bin/${name}"
    elif [[ -e "/usr/local/bin/${name}" || -L "/usr/local/bin/${name}" ]]; then
      cand="/usr/local/bin/${name}"
    else
      return 1
    fi
  fi

  if [[ -L "$cand" || ! -f "$cand" || ! -x "$cand" ]]; then
    die "${name} binary must be an executable non-symlink regular file: ${cand}"
  fi
  RESOLVED_BIN="$cand"
  return 0
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    --default-compositor)
      DEFAULT_COMPOSITOR="${2:?missing value for --default-compositor}"
      shift 2
      ;;
    --alan-comp-bin)
      ALAN_COMP_BIN="${2:?missing value for --alan-comp-bin}"
      shift 2
      ;;
    --alan-greeter-bin)
      ALAN_GREETER_BIN="${2:?missing value for --alan-greeter-bin}"
      shift 2
      ;;
    --tuigreet-bin)
      TUIGREET_BIN="${2:?missing value for --tuigreet-bin}"
      shift 2
      ;;
    --session-launcher)
      SESSION_LAUNCHER="${2:?missing value for --session-launcher}"
      shift 2
      ;;
    --assembly-env)
      ASSEMBLY_ENV="${2:?missing value for --assembly-env}"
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

if [[ -n "$ALAN_COMP_BIN" ]]; then
  validate_abs_path "--alan-comp-bin" "$ALAN_COMP_BIN"
fi
if [[ -n "$ALAN_GREETER_BIN" ]]; then
  validate_abs_path "--alan-greeter-bin" "$ALAN_GREETER_BIN"
fi
validate_abs_path "--tuigreet-bin" "$TUIGREET_BIN"
validate_abs_path "--session-launcher" "$SESSION_LAUNCHER"
validate_abs_path "--assembly-env" "$ASSEMBLY_ENV"

if [[ -z "$DEFAULT_COMPOSITOR" ]]; then
  asm_comp="$(read_env_key "$ASSEMBLY_ENV" ALAN_OS_DEFAULT_COMPOSITOR || true)"
  if [[ "$asm_comp" == "alan-comp" || "$asm_comp" == "niri" ]]; then
    DEFAULT_COMPOSITOR="$asm_comp"
  else
    DEFAULT_COMPOSITOR="alan-comp"
  fi
fi

case "$DEFAULT_COMPOSITOR" in
  alan-comp|niri) ;;
  *) die "invalid --default-compositor '${DEFAULT_COMPOSITOR}' (expected alan-comp or niri)" ;;
esac

resolved_comp=""
resolved_greeter=""
has_comp=0
has_greeter=0
if resolve_optional_bin "alan-comp" "$ALAN_COMP_BIN"; then
  resolved_comp="$RESOLVED_BIN"
  has_comp=1
fi
if resolve_optional_bin "alan-greeter" "$ALAN_GREETER_BIN"; then
  resolved_greeter="$RESOLVED_BIN"
  has_greeter=1
fi

if [[ "$has_comp" -eq 1 && "$has_greeter" -eq 1 ]]; then
  greeter_cmd=(
    "$resolved_comp"
    --greeter
    --plymouth-handover
    --
    "$resolved_greeter"
    --mode greeter
    --default-compositor "$DEFAULT_COMPOSITOR"
    --session-launcher "$SESSION_LAUNCHER"
  )
  if [[ "$DRY_RUN" -eq 1 ]]; then
    printf '[dry-run] greeter=alan-greeter exec:'
    printf ' %q' "${greeter_cmd[@]}"
    printf '\n'
    exit 0
  fi
  exec "${greeter_cmd[@]}"
fi

# Fallback path: cleanly fall back to tuigreet ONLY when alan-comp or alan-greeter is absent.
missing_reason="missing"
if [[ "$has_comp" -eq 0 && "$has_greeter" -eq 0 ]]; then
  missing_reason="alan-comp and alan-greeter absent"
elif [[ "$has_comp" -eq 0 ]]; then
  missing_reason="alan-comp absent"
else
  missing_reason="alan-greeter absent"
fi

fallback_comp="$DEFAULT_COMPOSITOR"
if [[ "$fallback_comp" == "alan-comp" && "$has_comp" -eq 0 ]]; then
  fallback_comp="niri"
fi

if [[ "$DRY_RUN" -eq 0 ]]; then
  if [[ ! -e "$TUIGREET_BIN" && ! -L "$TUIGREET_BIN" ]]; then
    die "tuigreet fallback binary is not installed at ${TUIGREET_BIN} (${missing_reason})"
  fi
  if [[ -L "$TUIGREET_BIN" || ! -f "$TUIGREET_BIN" || ! -x "$TUIGREET_BIN" ]]; then
    die "tuigreet binary must be an executable non-symlink regular file: ${TUIGREET_BIN}"
  fi
fi

tuigreet_cmd=(
  "$TUIGREET_BIN"
  --time
  --remember
  --remember-session
  --asterisks
  --sessions /usr/share/wayland-sessions
  --cmd "${SESSION_LAUNCHER} ${fallback_comp}"
)

if [[ "$DRY_RUN" -eq 1 ]]; then
  printf '[dry-run] greeter=tuigreet fallback (%s) exec:' "$missing_reason"
  printf ' %q' "${tuigreet_cmd[@]}"
  printf '\n'
  exit 0
fi

exec "${tuigreet_cmd[@]}"

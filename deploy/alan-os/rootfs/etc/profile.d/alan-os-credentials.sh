# AlanOS login-shell credential environment loader (ADR-0076).
# Sourced by POSIX login shells (`/etc/profile.d/*`).
#
# Safely parses `/etc/alan-os/credential.env` and optional per-user
# `${XDG_CONFIG_HOME:-$HOME/.config}/alan-os/credential.env` without ever
# sourcing/evaluating arbitrary shell syntax, skipping symlinks fail-closed,
# and exporting ONLY the 4 allowlisted Alan credential keys.

_alan_load_cred_env_file() {
  _alan_file="$1"
  [ -n "$_alan_file" ] || return 0
  if [ -L "$_alan_file" ]; then
    return 0
  fi
  [ -f "$_alan_file" ] && [ -r "$_alan_file" ] || return 0

  _alan_found=0
  _alan_has_backend=0; _alan_val_backend=""
  _alan_has_key_file=0; _alan_val_key_file=""
  _alan_has_key_mode=0; _alan_val_key_mode=""
  _alan_has_posture=0; _alan_val_posture=""
  _alan_cr="$(printf '\r')"

  while IFS= read -r _alan_line || [ -n "$_alan_line" ]; do
    _alan_line="${_alan_line%"$_alan_cr"}"
    while :; do
      case "$_alan_line" in
        [[:space:]]*) _alan_line="${_alan_line#?}" ;;
        *) break ;;
      esac
    done
    case "$_alan_line" in
      ''|'#'*) continue ;;
      *=*) ;;
      *) continue ;;
    esac

    _alan_key="${_alan_line%%=*}"
    _alan_val="${_alan_line#*=}"

    while :; do
      case "$_alan_key" in
        *[[:space:]]) _alan_key="${_alan_key%?}" ;;
        *) break ;;
      esac
    done
    while :; do
      case "$_alan_val" in
        [[:space:]]*) _alan_val="${_alan_val#?}" ;;
        *) break ;;
      esac
    done
    while :; do
      case "$_alan_val" in
        *[[:space:]]) _alan_val="${_alan_val%?}" ;;
        *) break ;;
      esac
    done

    case "$_alan_val" in
      \"*\")
        _alan_val="${_alan_val#\"}"
        _alan_val="${_alan_val%\"}"
        ;;
      \'*\')
        _alan_val="${_alan_val#\'}"
        _alan_val="${_alan_val%\'}"
        ;;
    esac

    case "$_alan_key" in
      ALAN_CREDENTIAL_BACKEND)
        _alan_has_backend=1; _alan_val_backend="$_alan_val"; _alan_found=1
        ;;
      ALAN_CREDENTIAL_KEY_FILE)
        _alan_has_key_file=1; _alan_val_key_file="$_alan_val"; _alan_found=1
        ;;
      ALAN_SYSTEMD_CREDS_KEY_MODE)
        _alan_has_key_mode=1; _alan_val_key_mode="$_alan_val"; _alan_found=1
        ;;
      ALAN_OS_TPM2_POSTURE)
        _alan_has_posture=1; _alan_val_posture="$_alan_val"; _alan_found=1
        ;;
    esac
  done <"$_alan_file"

  if [ "$_alan_found" -eq 1 ]; then
    unset ALAN_CREDENTIAL_BACKEND ALAN_CREDENTIAL_KEY_FILE ALAN_SYSTEMD_CREDS_KEY_MODE ALAN_OS_TPM2_POSTURE
    if [ "$_alan_has_backend" -eq 1 ]; then export ALAN_CREDENTIAL_BACKEND="$_alan_val_backend"; fi
    if [ "$_alan_has_key_file" -eq 1 ]; then export ALAN_CREDENTIAL_KEY_FILE="$_alan_val_key_file"; fi
    if [ "$_alan_has_key_mode" -eq 1 ]; then export ALAN_SYSTEMD_CREDS_KEY_MODE="$_alan_val_key_mode"; fi
    if [ "$_alan_has_posture" -eq 1 ]; then export ALAN_OS_TPM2_POSTURE="$_alan_val_posture"; fi
  fi
  return 0
}

_alan_sys_env="/etc/alan-os/credential.env"
_alan_user_env=""
if [ -n "${XDG_CONFIG_HOME:-}" ]; then
  case "$XDG_CONFIG_HOME" in
    /*) _alan_user_env="${XDG_CONFIG_HOME%/}/alan-os/credential.env" ;;
  esac
elif [ -n "${HOME:-}" ]; then
  case "$HOME" in
    /*) _alan_user_env="${HOME%/}/.config/alan-os/credential.env" ;;
  esac
fi

_alan_load_cred_env_file "$_alan_sys_env"
if [ -n "$_alan_user_env" ] && [ "$_alan_user_env" != "$_alan_sys_env" ]; then
  _alan_load_cred_env_file "$_alan_user_env"
fi

unset -f _alan_load_cred_env_file
unset _alan_file _alan_found _alan_cr _alan_line _alan_key _alan_val \
  _alan_has_backend _alan_val_backend \
  _alan_has_key_file _alan_val_key_file \
  _alan_has_key_mode _alan_val_key_mode \
  _alan_has_posture _alan_val_posture \
  _alan_sys_env _alan_user_env

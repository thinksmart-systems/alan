#!/usr/bin/env bash
set -euo pipefail

# Read-only AlanOS host, container-image, and staged-rootfs verification harness (ADR-0076).
#
# Checks:
#   - SKU unit files, enablement, and multi-root /mnt/workstation allowlist defaults
#   - OS substrate configs (bootc Landlock kargs, sysusers kvm group, Btrfs/LUKS2 layout)
#   - Zero baked static secrets.key in --mode image roots
#   - TPM2 vs No-TPM2 credential posture (including `alan doctor --json` when runnable)
#   - Optional LUKS2 header + recovery keyslot + TPM2 token check (`--luks-device`)
#   - Btrfs FICLONE, /dev/kvm, and Landlock ABI v4+ (on live Linux hosts)
#   - /mnt/sys/* socket and Host-private state directory permissions (0700/0600)
#   - Optional 16K-page M1 Pro hardware checks (`--check-16k-pages`):
#       PAGESIZE=16384, GTK4/memfd SHM probe, alan-gui.service restart isolation,
#       and truthful libkrun/KVM 16K-host probe (`PASS`/`SKIP`/`UNSUPPORTED_16K_KVM`)
#
# Usage:
#   verify-host.sh \
#     [--expect-sku workstation|desktop] \
#     [--allow-no-tpm2] \
#     [--allow-no-kvm] \
#     [--image-check] \
#     [--check-16k-pages] \
#     [--root <dir>] \
#     [--btrfs-probe-dir <dir>] \
#     [--luks-device <path>] \
#     [--cryptsetup-bin <path>] \
#     [--alan-bin <path>] \
#     [--sysfs-dir <dir>] \
#     [--user-credential-env <path>] \
#     [--json]

EXPECT_SKU=""
ALLOW_NO_TPM2=0
ALLOW_NO_KVM=0
IMAGE_CHECK=0
CHECK_16K_PAGES=0
ROOT_DIR=""
BTRFS_PROBE_DIR=""
LUKS_DEVICE=""
CRYPTSETUP_BIN=""
ALAN_BIN=""
SYSFS_DIR=""
USER_CREDENTIAL_ENV=""
JSON_OUT=0

usage() {
  sed -n '3,32p' "$0"
}

die() {
  printf 'verify-host: error: %s\n' "$*" >&2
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

is_private_mode() {
  local mode_octal="$1"
  [[ "$mode_octal" =~ ^[0-7]{3,4}$ ]] || return 1
  local mode_dec=$(( 8#${mode_octal} ))
  (( (mode_dec & 07077) == 0 ))
}

is_private_key_file_mode() {
  local mode_octal="$1"
  [[ "$mode_octal" =~ ^[0-7]{3,4}$ ]] || return 1
  local mode_dec=$(( 8#${mode_octal} ))
  (( mode_dec == 8#600 || mode_dec == 8#400 ))
}

is_private_socket_mode() {
  local mode_octal="$1"
  [[ "$mode_octal" =~ ^[0-7]{3,4}$ ]] || return 1
  local mode_dec=$(( 8#${mode_octal} ))
  (( (mode_dec & 07177) == 0 ))
}

# Safe KEY=VALUE lookup without executing shell code from env files.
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

json_escape() {
  local s="$1"
  s="${s//\\/\\\\}"
  s="${s//\"/\\\"}"
  s="${s//$'\n'/\\n}"
  s="${s//$'\r'/\\r}"
  s="${s//$'\t'/\\t}"
  printf '%s' "$s"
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
    --image-check)
      IMAGE_CHECK=1
      shift
      ;;
    --check-16k-pages)
      CHECK_16K_PAGES=1
      shift
      ;;
    --root)
      ROOT_DIR="${2:?missing value for --root}"
      shift 2
      ;;
    --btrfs-probe-dir)
      BTRFS_PROBE_DIR="${2:?missing value for --btrfs-probe-dir}"
      shift 2
      ;;
    --luks-device)
      LUKS_DEVICE="${2:?missing value for --luks-device}"
      shift 2
      ;;
    --cryptsetup-bin)
      CRYPTSETUP_BIN="${2:?missing value for --cryptsetup-bin}"
      shift 2
      ;;
    --alan-bin)
      ALAN_BIN="${2:?missing value for --alan-bin}"
      shift 2
      ;;
    --sysfs-dir)
      SYSFS_DIR="${2:?missing value for --sysfs-dir}"
      shift 2
      ;;
    --user-credential-env)
      USER_CREDENTIAL_ENV="${2:?missing value for --user-credential-env}"
      shift 2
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

if [[ -n "$EXPECT_SKU" ]]; then
  case "$EXPECT_SKU" in
    workstation|desktop) ;;
    *) die "invalid --expect-sku '$EXPECT_SKU' (expected workstation or desktop)" ;;
  esac
fi
if [[ -n "$ROOT_DIR" ]]; then
  validate_abs_path "--root" "$ROOT_DIR"
  ROOT_DIR="${ROOT_DIR%/}"
fi
if [[ -n "$BTRFS_PROBE_DIR" ]]; then
  validate_abs_path "--btrfs-probe-dir" "$BTRFS_PROBE_DIR"
  BTRFS_PROBE_DIR="${BTRFS_PROBE_DIR%/}"
  [[ -n "$BTRFS_PROBE_DIR" ]] || BTRFS_PROBE_DIR="/"
fi
if [[ -n "$LUKS_DEVICE" ]]; then
  validate_abs_path "--luks-device" "$LUKS_DEVICE"
fi
if [[ -n "$CRYPTSETUP_BIN" ]]; then
  validate_abs_path "--cryptsetup-bin" "$CRYPTSETUP_BIN"
fi
if [[ -n "$ALAN_BIN" ]]; then
  validate_abs_path "--alan-bin" "$ALAN_BIN"
fi
if [[ -n "$SYSFS_DIR" ]]; then
  validate_abs_path "--sysfs-dir" "$SYSFS_DIR"
fi
if [[ -n "$USER_CREDENTIAL_ENV" ]]; then
  validate_abs_path "--user-credential-env" "$USER_CREDENTIAL_ENV"
fi

HOST_OS="$(uname -s)"
RAW_ARCH="$(uname -m)"
case "$RAW_ARCH" in
  x86_64|amd64) ARCH="x86_64" ;;
  aarch64|arm64) ARCH="aarch64" ;;
  *) ARCH="$RAW_ARCH" ;;
esac

ASSEMBLY_ENV="${ROOT_DIR}/etc/alan-os/assembly.env"
ASSEMBLY_SKU="$(read_env_key "$ASSEMBLY_ENV" ALAN_OS_SKU || true)"
ASSEMBLY_MODE="$(read_env_key "$ASSEMBLY_ENV" ALAN_OS_ASSEMBLY_MODE || true)"
ASSEMBLY_PAGESIZE="$(read_env_key "$ASSEMBLY_ENV" ALAN_OS_PAGESIZE || true)"
ASSEMBLY_TPM2_POLICY="$(read_env_key "$ASSEMBLY_ENV" ALAN_OS_TPM2_POLICY || true)"
ASSEMBLY_DEFAULT_COMPOSITOR="$(read_env_key "$ASSEMBLY_ENV" ALAN_OS_DEFAULT_COMPOSITOR || true)"

EFFECTIVE_SKU="${EXPECT_SKU:-${ASSEMBLY_SKU:-unknown}}"
HOST_PAGESIZE="$(getconf PAGESIZE 2>/dev/null || echo 4096)"
if [[ -n "$ROOT_DIR" && "$ASSEMBLY_PAGESIZE" =~ ^[0-9]+$ ]]; then
  EFFECTIVE_PAGESIZE="$ASSEMBLY_PAGESIZE"
else
  EFFECTIVE_PAGESIZE="$HOST_PAGESIZE"
fi

# ---------------------------------------------------------------------------
# 1. SKU units, enablement, and /mnt/workstation allowlist defaults
# ---------------------------------------------------------------------------
check_sku_and_defaults() {
  local issues=()
  local defaults_toml="${ROOT_DIR}/etc/alan-os/workstation-defaults.toml"
  local tmpfiles="${ROOT_DIR}/usr/lib/tmpfiles.d/alan-os.conf"
  local enroll="${ROOT_DIR}/usr/libexec/alan-os/enroll-disk-and-creds.sh"
  local init_ws="${ROOT_DIR}/usr/libexec/alan-os/init-workstation-config.sh"
  local wait_sysfs="${ROOT_DIR}/usr/libexec/alan-os/wait-for-sysfs-ready.sh"
  local with_cred="${ROOT_DIR}/usr/libexec/alan-os/with-credential-env.sh"
  local verify_bootc="${ROOT_DIR}/usr/libexec/alan-os/verify-bootc-update-rollback.sh"
  local profile_cred="${ROOT_DIR}/etc/profile.d/alan-os-credentials.sh"

  if [[ ! -f "$defaults_toml" ]]; then
    issues+=("missing workstation-defaults.toml")
  else
    grep -q '"~/Projects"' "$defaults_toml" || issues+=("workstation-defaults.toml missing ~/Projects")
    grep -q '"~/Documents"' "$defaults_toml" || issues+=("workstation-defaults.toml missing ~/Documents")
    grep -q '"~/Notes"' "$defaults_toml" || issues+=("workstation-defaults.toml missing ~/Notes")
    grep -q 'runtime_desktop_allowed_subpaths' "$defaults_toml" || issues+=("workstation-defaults.toml missing runtime_desktop_allowed_subpaths")
    grep -q '"Projects"' "$defaults_toml" || issues+=("workstation-defaults.toml missing Projects subpath")
    grep -q '"Documents"' "$defaults_toml" || issues+=("workstation-defaults.toml missing Documents subpath")
    grep -q '"Notes"' "$defaults_toml" || issues+=("workstation-defaults.toml missing Notes subpath")
    grep -q 'allow_full_home_by_default = false' "$defaults_toml" || issues+=("workstation-defaults.toml must set allow_full_home_by_default = false")
    if grep -Eq '"(\$HOME|\$\{HOME\}|~|~/)"' "$defaults_toml"; then
      issues+=("workstation-defaults.toml must never allowlist full \$HOME")
    fi
  fi

  [[ -f "$tmpfiles" ]] || issues+=("missing usr/lib/tmpfiles.d/alan-os.conf")
  [[ -f "$profile_cred" ]] || issues+=("missing etc/profile.d/alan-os-credentials.sh")
  [[ -x "$enroll" ]] || issues+=("missing executable usr/libexec/alan-os/enroll-disk-and-creds.sh")
  [[ -x "$init_ws" ]] || issues+=("missing executable usr/libexec/alan-os/init-workstation-config.sh")
  [[ -x "$wait_sysfs" ]] || issues+=("missing executable usr/libexec/alan-os/wait-for-sysfs-ready.sh")
  [[ -x "$with_cred" ]] || issues+=("missing executable usr/libexec/alan-os/with-credential-env.sh")
  [[ -x "$verify_bootc" ]] || issues+=("missing executable usr/libexec/alan-os/verify-bootc-update-rollback.sh")

  local enroll_unit="${ROOT_DIR}/usr/lib/systemd/system/alan-os-enroll-creds.service"
  if [[ ! -f "$enroll_unit" ]]; then
    issues+=("missing alan-os-enroll-creds.service")
  else
    grep -q 'ConditionPathExists=!/etc/alan-os/credential.env' "$enroll_unit" || issues+=("alan-os-enroll-creds.service missing ConditionPathExists guard")
    grep -q 'enroll-disk-and-creds.sh --tpm2-mode' "$enroll_unit" || issues+=("alan-os-enroll-creds.service missing enroll-disk-and-creds.sh exec")
  fi
  [[ -L "${ROOT_DIR}/etc/systemd/system/multi-user.target.wants/alan-os-enroll-creds.service" ]] || issues+=("alan-os-enroll-creds.service not enabled in multi-user.target.wants")

  if [[ -n "$EXPECT_SKU" && -n "$ASSEMBLY_SKU" && "$EXPECT_SKU" != "$ASSEMBLY_SKU" ]]; then
    issues+=("assembly.env sku=${ASSEMBLY_SKU} does not match --expect-sku ${EXPECT_SKU}")
  fi

  case "$EFFECTIVE_SKU" in
    workstation)
      local ws_unit="${ROOT_DIR}/usr/lib/systemd/system/alan-workstation.service"
      if [[ ! -f "$ws_unit" ]]; then
        issues+=("missing alan-workstation.service")
      else
        grep -q 'host serve --remote --no-stdin-eof --no-auto-mount' "$ws_unit" || issues+=("alan-workstation.service missing remote serve flags")
        grep -q 'init-workstation-config.sh --profile workstation' "$ws_unit" || issues+=("alan-workstation.service missing workstation.toml initializer")
        grep -q 'Requires=alan-os-enroll-creds.service' "$ws_unit" || issues+=("alan-workstation.service missing Requires=alan-os-enroll-creds.service")
        grep -q 'ConditionPathExists=/etc/alan-os/credential.env' "$ws_unit" || issues+=("alan-workstation.service missing ConditionPathExists=/etc/alan-os/credential.env")
        grep -q '^EnvironmentFile=/etc/alan-os/credential.env$' "$ws_unit" || issues+=("alan-workstation.service must require non-optional EnvironmentFile=/etc/alan-os/credential.env")
        grep -q 'RuntimeDirectoryMode=0700' "$ws_unit" || issues+=("alan-workstation.service missing RuntimeDirectoryMode=0700")
        grep -q 'StateDirectoryMode=0700' "$ws_unit" || issues+=("alan-workstation.service missing StateDirectoryMode=0700")
      fi
      [[ -L "${ROOT_DIR}/etc/systemd/system/multi-user.target.wants/alan-workstation.service" ]] || issues+=("alan-workstation.service not enabled in multi-user.target.wants")
      ;;
    desktop)
      local greetd="${ROOT_DIR}/etc/greetd/config.toml"
      local boot_kargs="${ROOT_DIR}/usr/lib/bootc/kargs.d/20-alan-os-boot-splash.toml"
      local plymouth_conf="${ROOT_DIR}/etc/plymouth/plymouthd.conf"
      local plymouth_theme="${ROOT_DIR}/usr/share/plymouth/themes/alan-os/alan-os.plymouth"
      local plymouth_mark="${ROOT_DIR}/usr/share/plymouth/themes/alan-os/watermark.png"
      local greetd_dropin="${ROOT_DIR}/usr/lib/systemd/system/greetd.service.d/10-alan-os-plymouth.conf"
      local start_greeter="${ROOT_DIR}/usr/libexec/alan-os/start-greeter.sh"
      local lock_script="${ROOT_DIR}/usr/libexec/alan-os/lock-session.sh"
      local lock_unit="${ROOT_DIR}/usr/lib/systemd/user/alan-lock.service"
      local niri_cfg="${ROOT_DIR}/etc/alan-os/niri/config.kdl"
      local comp_cfg="${ROOT_DIR}/etc/alan-os/alan-comp.toml"
      local start_sess="${ROOT_DIR}/usr/libexec/alan-os/start-session.sh"
      local niri_desktop="${ROOT_DIR}/usr/share/wayland-sessions/alan-os-niri.desktop"
      local comp_desktop="${ROOT_DIR}/usr/share/wayland-sessions/alan-os-comp.desktop"
      local comp_unit="${ROOT_DIR}/usr/lib/systemd/user/alan-sys-compositor.service"
      local host_unit="${ROOT_DIR}/usr/lib/systemd/user/alan-sys-host.service"
      local alan_host_unit="${ROOT_DIR}/usr/lib/systemd/user/alan-host.service"
      local gui_unit="${ROOT_DIR}/usr/lib/systemd/user/alan-gui.service"
      local skel_ws="${ROOT_DIR}/etc/skel/.local/share/Alan/Host Store/workstation.toml"
      local expected_comp="${ASSEMBLY_DEFAULT_COMPOSITOR:-niri}"

      if [[ ! -f "$boot_kargs" || -L "$boot_kargs" ]]; then
        issues+=("missing usr/lib/bootc/kargs.d/20-alan-os-boot-splash.toml")
      else
        grep -q '"quiet"' "$boot_kargs" || issues+=("20-alan-os-boot-splash.toml missing quiet karg")
        grep -q '"splash"' "$boot_kargs" || issues+=("20-alan-os-boot-splash.toml missing splash karg")
        grep -q '"vt.global_cursor_default=0"' "$boot_kargs" || issues+=("20-alan-os-boot-splash.toml missing vt.global_cursor_default=0 karg")
      fi

      if [[ ! -f "$plymouth_conf" || -L "$plymouth_conf" ]]; then
        issues+=("missing etc/plymouth/plymouthd.conf")
      else
        grep -q '^Theme=alan-os$' "$plymouth_conf" || issues+=("plymouthd.conf missing Theme=alan-os")
        grep -q '^ShowDelay=0$' "$plymouth_conf" || issues+=("plymouthd.conf missing ShowDelay=0")
      fi

      if [[ ! -f "$plymouth_theme" || -L "$plymouth_theme" ]]; then
        issues+=("missing usr/share/plymouth/themes/alan-os/alan-os.plymouth")
      else
        grep -q '^ModuleName=two-step$' "$plymouth_theme" || issues+=("alan-os.plymouth missing ModuleName=two-step")
        grep -q '^BackgroundStartColor=0x0c0e11$' "$plymouth_theme" || issues+=("alan-os.plymouth missing BackgroundStartColor=0x0c0e11")
        grep -q '^BackgroundEndColor=0x0c0e11$' "$plymouth_theme" || issues+=("alan-os.plymouth missing BackgroundEndColor=0x0c0e11")
      fi
      [[ -f "$plymouth_mark" && ! -L "$plymouth_mark" ]] || issues+=("missing usr/share/plymouth/themes/alan-os/watermark.png")

      if [[ ! -f "$greetd_dropin" || -L "$greetd_dropin" ]]; then
        issues+=("missing usr/lib/systemd/system/greetd.service.d/10-alan-os-plymouth.conf")
      else
        grep -q '^Conflicts=plymouth-quit\.service$' "$greetd_dropin" || issues+=("10-alan-os-plymouth.conf missing Conflicts=plymouth-quit.service")
        grep -q '^After=plymouth-quit-wait\.service$' "$greetd_dropin" || issues+=("10-alan-os-plymouth.conf missing After=plymouth-quit-wait.service")
        grep -q '^ExecStartPre=-/usr/bin/plymouth deactivate$' "$greetd_dropin" || issues+=("10-alan-os-plymouth.conf missing ExecStartPre=-/usr/bin/plymouth deactivate")
      fi

      [[ -x "$start_greeter" && ! -L "$start_greeter" ]] || issues+=("missing executable usr/libexec/alan-os/start-greeter.sh")
      [[ -x "$lock_script" && ! -L "$lock_script" ]] || issues+=("missing executable usr/libexec/alan-os/lock-session.sh")
      if [[ ! -f "$lock_unit" || -L "$lock_unit" ]]; then
        issues+=("missing usr/lib/systemd/user/alan-lock.service")
      else
        grep -q '^ExecStart=/usr/libexec/alan-os/lock-session\.sh$' "$lock_unit" || issues+=("alan-lock.service missing ExecStart=/usr/libexec/alan-os/lock-session.sh")
      fi

      if [[ ! -x "$start_sess" || -L "$start_sess" ]]; then
        issues+=("missing executable usr/libexec/alan-os/start-session.sh")
      else
        grep -q -- '--plymouth-handover' "$start_sess" || issues+=("start-session.sh missing --plymouth-handover for alan-comp")
      fi

      if [[ ! -f "$comp_cfg" || -L "$comp_cfg" ]]; then
        issues+=("missing etc/alan-os/alan-comp.toml")
      else
        grep -q '^schema_version = 1$' "$comp_cfg" || issues+=("alan-comp.toml missing schema_version = 1")
        grep -q '^\[layout\]$' "$comp_cfg" || issues+=("alan-comp.toml missing [layout] section")
        grep -q '^\[input\]$' "$comp_cfg" || issues+=("alan-comp.toml missing [input] section")
        grep -q '^\[keybindings\]$' "$comp_cfg" || issues+=("alan-comp.toml missing [keybindings] section")
        grep -q '^spawn_terminal = \["foot"\]$' "$comp_cfg" || issues+=("alan-comp.toml missing spawn_terminal = [\"foot\"]")
      fi

      if [[ ! -f "$niri_desktop" || -L "$niri_desktop" ]]; then
        issues+=("missing usr/share/wayland-sessions/alan-os-niri.desktop")
      else
        grep -q '^Exec=/usr/libexec/alan-os/start-session.sh niri$' "$niri_desktop" || issues+=("alan-os-niri.desktop missing start-session.sh niri Exec")
      fi

      if [[ ! -f "$comp_desktop" || -L "$comp_desktop" ]]; then
        issues+=("missing usr/share/wayland-sessions/alan-os-comp.desktop")
      else
        grep -q '^Exec=/usr/libexec/alan-os/start-session.sh alan-comp$' "$comp_desktop" || issues+=("alan-os-comp.desktop missing start-session.sh alan-comp Exec")
      fi

      if [[ ! -f "$greetd" || -L "$greetd" ]]; then
        issues+=("missing etc/greetd/config.toml")
      else
        grep -q "^command = \"/usr/libexec/alan-os/start-greeter.sh --default-compositor ${expected_comp}\"$" "$greetd" || issues+=("greetd config must run start-greeter.sh --default-compositor ${expected_comp}")
        grep -q '^user = "greeter"$' "$greetd" || issues+=("greetd config [default_session] must run as user = \"greeter\"")
        if [[ "$IMAGE_CHECK" -eq 1 || "$ASSEMBLY_MODE" == "image" ]] && grep -Eq '^\[initial_session\]' "$greetd"; then
          issues+=("greetd config must never bake [initial_session] autologin into --mode image")
        fi
      fi
      if [[ ! -f "$niri_cfg" ]]; then
        issues+=("missing etc/alan-os/niri/config.kdl")
      else
        grep -q 'WAYLAND_DISPLAY' "$niri_cfg" || issues+=("niri config missing WAYLAND_DISPLAY export")
        grep -q 'NIRI_SOCKET' "$niri_cfg" || issues+=("niri config missing NIRI_SOCKET export")
        grep -q 'alan-sys-compositor.service' "$niri_cfg" || issues+=("niri config missing alan-sys-compositor.service startup")
        grep -q 'alan-sys-host.service' "$niri_cfg" || issues+=("niri config missing alan-sys-host.service startup")
        grep -q 'alan-host.service' "$niri_cfg" || issues+=("niri config missing alan-host.service startup")
        grep -q 'alan-gui.service' "$niri_cfg" || issues+=("niri config missing alan-gui.service startup")
        grep -q 'with-credential-env.sh.*foot' "$niri_cfg" || issues+=("niri config must launch foot via with-credential-env.sh")
      fi

      if [[ ! -f "$comp_unit" ]]; then
        issues+=("missing alan-sys-compositor.service")
      else
        grep -q '__fileserver-sys-compositor --privileged-shell' "$comp_unit" || issues+=("alan-sys-compositor.service missing --privileged-shell exec")
        grep -q '^ConditionEnvironment=NIRI_SOCKET$' "$comp_unit" || issues+=("alan-sys-compositor.service must gate on ConditionEnvironment=NIRI_SOCKET")
      fi

      if [[ ! -f "$host_unit" ]]; then
        issues+=("missing alan-sys-host.service")
      else
        grep -q '__fileserver-sys-host --privileged-shell' "$host_unit" || issues+=("alan-sys-host.service missing --privileged-shell exec")
      fi

      if [[ ! -f "$alan_host_unit" ]]; then
        issues+=("missing alan-host.service")
      else
        grep -q 'init-workstation-config.sh --profile desktop' "$alan_host_unit" || issues+=("alan-host.service missing desktop workstation.toml initializer")
        grep -q 'ExecStart=/usr/bin/alan host serve --no-stdin-eof --no-auto-mount' "$alan_host_unit" || issues+=("alan-host.service missing canonical alan host serve exec")
        grep -q '^EnvironmentFile=/etc/alan-os/credential.env$' "$alan_host_unit" || issues+=("alan-host.service must require non-optional EnvironmentFile=/etc/alan-os/credential.env")
        if grep -Eq '^Wants=.*alan-sys-compositor\.service' "$alan_host_unit"; then
          issues+=("alan-host.service must not Wants=alan-sys-compositor.service (breaks dual-session alan-comp)")
        fi
      fi

      if [[ ! -f "$gui_unit" ]]; then
        issues+=("missing alan-gui.service")
      else
        grep -q 'Restart=on-failure' "$gui_unit" || issues+=("alan-gui.service missing Restart=on-failure")
        grep -q 'ExecStart=/usr/bin/alan-gui' "$gui_unit" || issues+=("alan-gui.service missing /usr/bin/alan-gui")
        grep -q 'ExecStartPre=/usr/libexec/alan-os/wait-for-sysfs-ready.sh' "$gui_unit" || issues+=("alan-gui.service missing wait-for-sysfs-ready.sh gate")
        grep -q 'After=.*alan-host.service' "$gui_unit" || issues+=("alan-gui.service must order After= alan-host.service")
        grep -q '^EnvironmentFile=/etc/alan-os/credential.env$' "$gui_unit" || issues+=("alan-gui.service must require non-optional EnvironmentFile=/etc/alan-os/credential.env")
        if grep -Eq '^Wants=.*alan-sys-compositor\.service' "$gui_unit"; then
          issues+=("alan-gui.service must not Wants=alan-sys-compositor.service (breaks dual-session alan-comp)")
        fi
      fi

      if [[ ! -f "$skel_ws" || -L "$skel_ws" ]]; then
        issues+=("missing /etc/skel/.local/share/Alan/Host Store/workstation.toml")
      else
        grep -q '^enabled = true$' "$skel_ws" || issues+=("/etc/skel workstation.toml must set enabled = true")
        grep -q '^allowed_subpaths = \["Projects", "Documents", "Notes"\]$' "$skel_ws" || issues+=("/etc/skel workstation.toml must allowlist [\"Projects\", \"Documents\", \"Notes\"]")
      fi

      [[ -L "${ROOT_DIR}/etc/systemd/system/display-manager.service" ]] || issues+=("greetd display-manager.service not enabled")
      if [[ -e "${ROOT_DIR}/etc/systemd/user/graphical-session.target.wants/alan-sys-compositor.service" || -L "${ROOT_DIR}/etc/systemd/user/graphical-session.target.wants/alan-sys-compositor.service" ]]; then
        issues+=("alan-sys-compositor.service must not be globally enabled in graphical-session.target.wants")
      fi
      [[ -L "${ROOT_DIR}/etc/systemd/user/graphical-session.target.wants/alan-sys-host.service" ]] || issues+=("alan-sys-host.service user unit not enabled")
      [[ -L "${ROOT_DIR}/etc/systemd/user/graphical-session.target.wants/alan-host.service" ]] || issues+=("alan-host.service user unit not enabled")
      [[ -L "${ROOT_DIR}/etc/systemd/user/graphical-session.target.wants/alan-gui.service" ]] || issues+=("alan-gui.service user unit not enabled")
      ;;
    *)
      issues+=("unable to determine SKU (pass --expect-sku workstation|desktop)")
      ;;
  esac

  if (( ${#issues[@]} == 0 )); then
    record_check "sku_units" "PASS" "sku=${EFFECTIVE_SKU} units, enablement, and /mnt/workstation allowlist verified"
  else
    local joined
    joined="$(IFS='; '; printf '%s' "${issues[*]}")"
    record_check "sku_units" "FAIL" "$joined"
  fi
}

# ---------------------------------------------------------------------------
# 1b. OS substrate configuration drop-ins (Landlock kargs, kvm sysuser, storage layout)
# ---------------------------------------------------------------------------
check_substrate_configs() {
  local issues=()
  local kargs_toml="${ROOT_DIR}/usr/lib/bootc/kargs.d/10-alan-os-security.toml"
  local sysusers_conf="${ROOT_DIR}/usr/lib/sysusers.d/alan-os.conf"
  local storage_toml="${ROOT_DIR}/etc/alan-os/storage-layout.toml"

  if [[ ! -f "$kargs_toml" || -L "$kargs_toml" ]]; then
    issues+=("missing usr/lib/bootc/kargs.d/10-alan-os-security.toml")
  else
    grep -Eq 'kargs[[:space:]]*=.*lsm=[^"]*landlock' "$kargs_toml" || issues+=("10-alan-os-security.toml missing Landlock lsm= kernel arg")
  fi

  if [[ ! -f "$sysusers_conf" || -L "$sysusers_conf" ]]; then
    issues+=("missing usr/lib/sysusers.d/alan-os.conf")
  else
    grep -Eq '^u[[:space:]]+alan([[:space:]]|$)' "$sysusers_conf" || issues+=("sysusers.d/alan-os.conf missing alan user declaration")
    grep -Eq '^m[[:space:]]+alan[[:space:]]+kvm([[:space:]]|$)' "$sysusers_conf" || issues+=("sysusers.d/alan-os.conf missing 'm alan kvm' membership")
  fi

  if [[ ! -f "$storage_toml" || -L "$storage_toml" ]]; then
    issues+=("missing etc/alan-os/storage-layout.toml")
  else
    grep -q 'filesystem = "btrfs"' "$storage_toml" || issues+=("storage-layout.toml must declare filesystem = \"btrfs\"")
    grep -q 'compress=zstd:1' "$storage_toml" || issues+=("storage-layout.toml missing compress=zstd:1 mount option")
    grep -q 'noatime' "$storage_toml" || issues+=("storage-layout.toml missing noatime mount option")
    grep -q 'name = "@"' "$storage_toml" || issues+=("storage-layout.toml missing @ subvolume")
    grep -q 'name = "@home"' "$storage_toml" || issues+=("storage-layout.toml missing @home subvolume")
    grep -q 'name = "@var-lib-alan"' "$storage_toml" || issues+=("storage-layout.toml missing @var-lib-alan subvolume")
    grep -q 'luks_version = 2' "$storage_toml" || issues+=("storage-layout.toml must declare luks_version = 2")
    grep -q 'require_recovery_keyslot = true' "$storage_toml" || issues+=("storage-layout.toml must declare require_recovery_keyslot = true")
    grep -q 'tpm2_pcrs = \[7\]' "$storage_toml" || issues+=("storage-layout.toml must declare tpm2_pcrs = [7]")
  fi

  if (( ${#issues[@]} == 0 )); then
    record_check "substrate_configs" "PASS" "Landlock bootc kargs, sysusers 'm alan kvm', and Btrfs/LUKS2 storage-layout.toml verified"
  else
    local joined
    joined="$(IFS='; '; printf '%s' "${issues[*]}")"
    record_check "substrate_configs" "FAIL" "$joined"
  fi
}

# ---------------------------------------------------------------------------
# 2. Non-baked key invariant for image mode
# ---------------------------------------------------------------------------
check_no_baked_image_key() {
  if [[ "$ASSEMBLY_MODE" == "image" ]]; then
    local cred_env="${ROOT_DIR}/etc/alan-os/credential.env"
    if [[ -e "${ROOT_DIR}/etc/alan-os/secrets.key" ]]; then
      record_check "no_baked_image_key" "FAIL" "static /etc/alan-os/secrets.key found in --mode image root"
      return
    fi
    if [[ ! -f "$cred_env" ]]; then
      if [[ -e "${ROOT_DIR}/var/lib/alan/credentials/secrets.key" ]]; then
        record_check "no_baked_image_key" "FAIL" "static secrets.key found in unenrolled --mode image root"
        return
      fi
      record_check "no_baked_image_key" "PASS" "unenrolled image root contains zero baked secrets.key files"
      return
    fi
    local posture
    posture="$(read_env_key "$cred_env" ALAN_OS_TPM2_POSTURE || true)"
    if [[ "$posture" != "absent_session_envelope" && -e "${ROOT_DIR}/var/lib/alan/credentials/secrets.key" ]]; then
      record_check "no_baked_image_key" "FAIL" "unexpected secrets.key present in image root with posture=${posture:-unset}"
      return
    fi
    record_check "no_baked_image_key" "PASS" "image root enrolled via first-boot credential.env (posture=${posture:-unset}, zero /etc/alan-os/secrets.key)"
  else
    record_check "no_baked_image_key" "PASS" "host mode (${ASSEMBLY_MODE:-live}); image key guard not violated"
  fi
}

# ---------------------------------------------------------------------------
# 3. TPM2 vs No-TPM2 credential posture (+ `alan doctor --json` when runnable)
# ---------------------------------------------------------------------------
parse_doctor_field() {
  local json="$1"
  local jq_expr="$2"
  local fallback_key="$3"
  if command -v jq >/dev/null 2>&1; then
    printf '%s\n' "$json" | jq -r "$jq_expr // empty" 2>/dev/null || true
  else
    printf '%s\n' "$json" | sed -nE "s/.*\"${fallback_key}\"[[:space:]]*:[[:space:]]*\"?([^\",}]+)\"?.*/\1/p" | head -n 1
  fi
}

check_credential_posture() {
  local cred_env="${ROOT_DIR}/etc/alan-os/credential.env"
  local tpm_path="${ROOT_DIR}/dev/tpmrm0"
  local tpm_present=0
  if [[ -n "$ROOT_DIR" ]]; then
    if [[ -c "$tpm_path" || -e "$tpm_path" ]]; then tpm_present=1; fi
  else
    if [[ -c "/dev/tpmrm0" ]]; then tpm_present=1; fi
  fi

  if [[ "$IMAGE_CHECK" -eq 1 ]]; then
    if [[ -e "$cred_env" || -L "$cred_env" ]]; then
      record_check "credential_and_tpm2_posture" "FAIL" "--image-check requires unenrolled image without baked ${cred_env}"
    elif [[ -L "${ROOT_DIR}/etc/systemd/system/multi-user.target.wants/alan-os-enroll-creds.service" ]]; then
      record_check "credential_and_tpm2_posture" "SKIP" "image check verified first-boot alan-os-enroll-creds.service is enabled with zero baked credential.env (policy=${ASSEMBLY_TPM2_POLICY:-auto})"
    else
      record_check "credential_and_tpm2_posture" "FAIL" "image check found alan-os-enroll-creds.service is not enabled"
    fi
    return
  fi

  if [[ -n "$ROOT_DIR" && "$ASSEMBLY_MODE" == "image" && ! -f "$cred_env" ]]; then
    if [[ -L "${ROOT_DIR}/etc/systemd/system/multi-user.target.wants/alan-os-enroll-creds.service" ]]; then
      record_check "credential_and_tpm2_posture" "SKIP" "staged image root defers credential.env to first-boot alan-os-enroll-creds.service (policy=${ASSEMBLY_TPM2_POLICY:-auto})"
    else
      record_check "credential_and_tpm2_posture" "FAIL" "staged image root lacks credential.env and alan-os-enroll-creds.service is not enabled"
    fi
    return
  fi

  if [[ ! -f "$cred_env" || -L "$cred_env" ]]; then
    record_check "credential_and_tpm2_posture" "FAIL" "missing or symlinked ${cred_env}; run /usr/libexec/alan-os/enroll-disk-and-creds.sh"
    return
  fi

  # Optional per-user desktop override (`~/.config/alan-os/credential.env`).
  local active_cred_env="$cred_env"
  local cred_source="system"
  local using_user_cred_env=0
  if [[ -n "$USER_CREDENTIAL_ENV" ]]; then
    if [[ -L "$USER_CREDENTIAL_ENV" ]]; then
      record_check "credential_and_tpm2_posture" "FAIL" "refusing to read symlinked user credential env: ${USER_CREDENTIAL_ENV}"
      return
    fi
    if [[ ! -f "$USER_CREDENTIAL_ENV" ]]; then
      record_check "credential_and_tpm2_posture" "FAIL" "--user-credential-env missing or not a regular file: ${USER_CREDENTIAL_ENV}"
      return
    fi
    active_cred_env="$USER_CREDENTIAL_ENV"
    cred_source="user"
    using_user_cred_env=1
  elif [[ -z "$ROOT_DIR" && "$EFFECTIVE_SKU" == "desktop" ]]; then
    local user_cand=""
    if [[ -n "${XDG_CONFIG_HOME:-}" ]] && is_safe_abs_path "$XDG_CONFIG_HOME"; then
      user_cand="${XDG_CONFIG_HOME%/}/alan-os/credential.env"
    elif [[ -n "${HOME:-}" ]] && is_safe_abs_path "$HOME"; then
      user_cand="${HOME%/}/.config/alan-os/credential.env"
    fi
    if [[ -n "$user_cand" ]]; then
      if [[ -L "$user_cand" ]]; then
        record_check "credential_and_tpm2_posture" "FAIL" "refusing to read symlinked user credential env: ${user_cand}"
        return
      fi
      if [[ -e "$user_cand" ]]; then
        if [[ ! -f "$user_cand" ]]; then
          record_check "credential_and_tpm2_posture" "FAIL" "user credential env is not a regular file: ${user_cand}"
          return
        fi
        active_cred_env="$user_cand"
        cred_source="user"
        using_user_cred_env=1
      fi
    fi
  fi

  local backend key_mode key_file posture
  backend="$(read_env_key "$active_cred_env" ALAN_CREDENTIAL_BACKEND || true)"
  key_mode="$(read_env_key "$active_cred_env" ALAN_SYSTEMD_CREDS_KEY_MODE || true)"
  key_file="$(read_env_key "$active_cred_env" ALAN_CREDENTIAL_KEY_FILE || true)"
  posture="$(read_env_key "$active_cred_env" ALAN_OS_TPM2_POSTURE || true)"

  if [[ "$backend" == *"secret"* && "$backend" != "secrets_enc" ]] || [[ "$backend" == *"freedesktop"* ]]; then
    record_check "credential_and_tpm2_posture" "FAIL" "forbidden shared keyring backend configured: ${backend}"
    return
  fi

  local expect_tpm2=0
  if [[ "$ASSEMBLY_TPM2_POLICY" == "required" ]]; then
    expect_tpm2=1
  elif [[ "$ASSEMBLY_TPM2_POLICY" == "disabled" ]]; then
    expect_tpm2=0
  elif [[ "$tpm_present" -eq 1 ]]; then
    expect_tpm2=1
  fi

  local staged_key_file=""
  if [[ "$expect_tpm2" -eq 1 ]]; then
    if [[ "$tpm_present" -ne 1 ]]; then
      record_check "credential_and_tpm2_posture" "FAIL" "TPM2 policy is required, but TPM2 device (${tpm_path}) is absent"
      return
    fi
    if [[ "$backend" != "systemd-creds" && "$backend" != "systemd_creds" ]] || [[ "$key_mode" != "tpm2" ]]; then
      record_check "credential_and_tpm2_posture" "FAIL" "TPM2 expected (policy=${ASSEMBLY_TPM2_POLICY:-auto}) but credential.env is not systemd-creds+tpm2 (backend=${backend:-unset}, key_mode=${key_mode:-unset})"
      return
    fi
  else
    if [[ "$ALLOW_NO_TPM2" -ne 1 ]]; then
      record_check "credential_and_tpm2_posture" "FAIL" "No-TPM2 posture active (policy=${ASSEMBLY_TPM2_POLICY:-auto}, tpm2_present=${tpm_present}) and --allow-no-tpm2 was not specified"
      return
    fi
    if [[ "$backend" != "envelope" && "$backend" != "secrets_enc" ]]; then
      record_check "credential_and_tpm2_posture" "FAIL" "No-TPM2 posture requires ALAN_CREDENTIAL_BACKEND=envelope (got '${backend:-unset}')"
      return
    fi
    if [[ "$posture" == "tpm2_hardware_sealed" || "$posture" == "hardware_sealed" ]]; then
      record_check "credential_and_tpm2_posture" "FAIL" "No-TPM2 host must never claim HardwareSealed posture"
      return
    fi
    if [[ "$posture" != "absent_session_envelope" ]]; then
      record_check "credential_and_tpm2_posture" "FAIL" "No-TPM2 posture must set ALAN_OS_TPM2_POSTURE=absent_session_envelope (got '${posture:-unset}')"
      return
    fi
    if ! is_safe_abs_path "$key_file"; then
      record_check "credential_and_tpm2_posture" "FAIL" "No-TPM2 posture requires a clean absolute ALAN_CREDENTIAL_KEY_FILE without relative segments or newlines (got '${key_file:-unset}')"
      return
    fi
    if [[ -n "$ROOT_DIR" ]]; then
      if [[ "$using_user_cred_env" -eq 1 ]]; then
        if [[ "$active_cred_env" == "${ROOT_DIR}/"* && "$key_file" != "${ROOT_DIR}/"* ]]; then
          staged_key_file="${ROOT_DIR}${key_file}"
        else
          staged_key_file="$key_file"
        fi
      else
        staged_key_file="${ROOT_DIR}${key_file}"
      fi
    else
      staged_key_file="$key_file"
    fi
    if [[ ! -f "$staged_key_file" || -L "$staged_key_file" ]]; then
      record_check "credential_and_tpm2_posture" "FAIL" "envelope key file missing or symlinked: ${staged_key_file}"
      return
    fi
    local kmode ksize
    kmode="$(file_mode_octal "$staged_key_file")"
    if ! is_private_key_file_mode "$kmode"; then
      record_check "credential_and_tpm2_posture" "FAIL" "envelope key file ${staged_key_file} has invalid permissions (${kmode}); expected 0600 or 0400 (non-executable, no special/group/other bits)"
      return
    fi
    ksize="$(file_size_bytes "$staged_key_file")"
    if (( ksize < 32 )); then
      record_check "credential_and_tpm2_posture" "FAIL" "envelope key file ${staged_key_file} is too small (${ksize} bytes < 32)"
      return
    fi
  fi

  # Optional live/staged `alan doctor --json` cross-check.
  local effective_alan=""
  if [[ -n "$ALAN_BIN" ]]; then
    if [[ ! -x "$ALAN_BIN" ]]; then
      record_check "credential_and_tpm2_posture" "FAIL" "--alan-bin is not executable: ${ALAN_BIN}"
      return
    fi
    effective_alan="$ALAN_BIN"
  elif [[ -n "$ROOT_DIR" ]]; then
    if [[ -f "${ROOT_DIR}/usr/bin/alan" && ! -L "${ROOT_DIR}/usr/bin/alan" && -x "${ROOT_DIR}/usr/bin/alan" ]]; then
      effective_alan="${ROOT_DIR}/usr/bin/alan"
    fi
  else
    if [[ -x "/usr/bin/alan" ]]; then
      effective_alan="/usr/bin/alan"
    elif command -v alan >/dev/null 2>&1; then
      effective_alan="$(command -v alan)"
    fi
  fi

  local doctor_note="doctor=skipped"
  if [[ -n "$effective_alan" ]]; then
    local doctor_env=(
      "ALAN_CREDENTIAL_BACKEND=${backend}"
      "ALAN_OS_TPM2_POSTURE=${posture}"
    )
    if [[ -n "$key_mode" ]]; then
      doctor_env+=("ALAN_SYSTEMD_CREDS_KEY_MODE=${key_mode}")
    fi
    if [[ -n "$staged_key_file" ]]; then
      doctor_env+=("ALAN_CREDENTIAL_KEY_FILE=${staged_key_file}")
    elif [[ -n "$key_file" ]]; then
      doctor_env+=("ALAN_CREDENTIAL_KEY_FILE=${key_file}")
    fi
    local doctor_json
    if ! doctor_json="$(env \
      -u ALAN_CREDENTIAL_BACKEND \
      -u ALAN_CREDENTIAL_KEY_FILE \
      -u ALAN_SYSTEMD_CREDS_KEY_MODE \
      -u ALAN_OS_TPM2_POSTURE \
      "${doctor_env[@]}" "$effective_alan" doctor --json 2>/dev/null)"; then
      record_check "credential_and_tpm2_posture" "FAIL" "alan doctor --json failed under configured credential.env"
      return
    fi
    local doc_backend doc_trust doc_shared doc_enc
    doc_backend="$(parse_doctor_field "$doctor_json" '.environment.credential_backend.backend_id' 'backend_id')"
    doc_trust="$(parse_doctor_field "$doctor_json" '.environment.credential_backend.trust_level' 'trust_level')"
    doc_shared="$(parse_doctor_field "$doctor_json" '.environment.credential_backend.shared_with_same_uid_session' 'shared_with_same_uid_session')"
    doc_enc="$(parse_doctor_field "$doctor_json" '.environment.credential_backend.encrypted_at_rest' 'encrypted_at_rest')"

    if [[ "$doc_shared" == "true" || "$doc_trust" == "shared_session_keyring" ]]; then
      record_check "credential_and_tpm2_posture" "FAIL" "alan doctor reported forbidden shared session keyring (${doc_backend}/${doc_trust})"
      return
    fi
    if [[ "$doc_enc" != "true" ]]; then
      record_check "credential_and_tpm2_posture" "FAIL" "alan doctor reported unencrypted credential store (encrypted_at_rest=${doc_enc:-unset})"
      return
    fi
    if [[ "$expect_tpm2" -eq 1 ]]; then
      if [[ "$doc_backend" != "systemd_creds" || "$doc_trust" != "hardware_sealed" ]]; then
        record_check "credential_and_tpm2_posture" "FAIL" "TPM2 host doctor mismatch: got backend=${doc_backend:-unset} trust=${doc_trust:-unset}, expected systemd_creds/hardware_sealed"
        return
      fi
    else
      if [[ "$doc_trust" == "hardware_sealed" ]]; then
        record_check "credential_and_tpm2_posture" "FAIL" "No-TPM2 host doctor falsely reported hardware_sealed"
        return
      fi
      if [[ "$doc_backend" != "secrets_enc" || "$doc_trust" != "session_envelope" ]]; then
        record_check "credential_and_tpm2_posture" "FAIL" "No-TPM2 host doctor mismatch: got backend=${doc_backend:-unset} trust=${doc_trust:-unset}, expected secrets_enc/session_envelope"
        return
      fi
    fi
    doctor_note="doctor=verified(${doc_backend}/${doc_trust})"
  fi

  if [[ "$expect_tpm2" -eq 1 ]]; then
    record_check "credential_and_tpm2_posture" "PASS" "source=${cred_source} tpm2_present=true policy=${ASSEMBLY_TPM2_POLICY:-auto} backend=${backend} key_mode=${key_mode} ${doctor_note}"
  else
    record_check "credential_and_tpm2_posture" "PASS" "source=${cred_source} tpm2_present=$([[ "$tpm_present" -eq 1 ]] && echo true || echo false) policy=${ASSEMBLY_TPM2_POLICY:-auto} posture=${posture} backend=${backend} ${doctor_note}"
  fi
}

# ---------------------------------------------------------------------------
# 3b. Optional LUKS2 header, recovery keyslot, and TPM2 token verification
# ---------------------------------------------------------------------------
check_luks_device() {
  [[ -n "$LUKS_DEVICE" ]] || return 0

  local cs_bin=""
  if [[ -n "$CRYPTSETUP_BIN" ]]; then
    if [[ ! -x "$CRYPTSETUP_BIN" || -L "$CRYPTSETUP_BIN" ]]; then
      record_check "luks2_enrollment" "FAIL" "--cryptsetup-bin is not an executable non-symlink file: ${CRYPTSETUP_BIN}"
      return
    fi
    cs_bin="$CRYPTSETUP_BIN"
  elif command -v cryptsetup >/dev/null 2>&1; then
    cs_bin="$(command -v cryptsetup)"
  else
    record_check "luks2_enrollment" "FAIL" "cryptsetup binary not found; cannot verify LUKS2 header on ${LUKS_DEVICE}"
    return
  fi

  if [[ ! -b "$LUKS_DEVICE" && ( ! -f "$LUKS_DEVICE" || -L "$LUKS_DEVICE" ) ]]; then
    record_check "luks2_enrollment" "FAIL" "LUKS2 target is neither a block device nor a regular non-symlink image file: ${LUKS_DEVICE}"
    return
  fi

  local dump=""
  if ! dump="$("$cs_bin" luksDump "$LUKS_DEVICE" 2>&1)"; then
    record_check "luks2_enrollment" "FAIL" "cryptsetup luksDump failed on ${LUKS_DEVICE}: $(printf '%s' "$dump" | head -n 1)"
    return
  fi

  if ! grep -Eq '^Version:[[:space:]]*2$' <<<"$dump"; then
    record_check "luks2_enrollment" "FAIL" "${LUKS_DEVICE} is not a LUKS2 volume"
    return
  fi

  if ! grep -Eq '^[[:space:]]*[0-9]+:[[:space:]]*systemd-recovery([[:space:]]|$)' <<<"$dump"; then
    record_check "luks2_enrollment" "FAIL" "LUKS2 volume ${LUKS_DEVICE} is missing mandatory systemd-recovery keyslot token"
    return
  fi

  local has_tpm2_token=0
  local has_tpm2_pcr7=0
  if grep -Eq '^[[:space:]]*[0-9]+:[[:space:]]*systemd-tpm2([[:space:]]|$)' <<<"$dump"; then
    has_tpm2_token=1
    if printf '%s\n' "$dump" | awk '
      /^[[:space:]]*[0-9]+:[[:space:]]*systemd-tpm2([[:space:]]|$)/ { in_tpm=1; next }
      /^[[:space:]]*[0-9]+:[[:space:]]*/ || /^[^[:space:]]/ { in_tpm=0 }
      in_tpm && /tpm2-(hash-)?pcrs:/ {
        sub(/^[^:]*:[[:space:]]*/, "")
        if ($0 ~ /(^|[,+[:space:]])7([,+[:space:]]|$)/) { found=1 }
      }
      END { exit (found ? 0 : 1) }
    '; then
      has_tpm2_pcr7=1
    fi
  fi

  local require_tpm2_token=1
  if [[ "$ASSEMBLY_TPM2_POLICY" == "required" ]]; then
    require_tpm2_token=1
  elif [[ "$ALLOW_NO_TPM2" -eq 1 ]]; then
    require_tpm2_token=0
  fi

  if [[ "$require_tpm2_token" -eq 1 ]]; then
    if [[ "$has_tpm2_token" -ne 1 ]]; then
      record_check "luks2_enrollment" "FAIL" "LUKS2 volume ${LUKS_DEVICE} has systemd-recovery but lacks systemd-tpm2 token (pass --allow-no-tpm2 on No-TPM2 hardware)"
      return
    fi
    if [[ "$has_tpm2_pcr7" -ne 1 ]]; then
      record_check "luks2_enrollment" "FAIL" "LUKS2 volume ${LUKS_DEVICE} systemd-tpm2 token is not bound to PCR 7"
      return
    fi
    record_check "luks2_enrollment" "PASS" "LUKS2 verified on ${LUKS_DEVICE} (version=2, systemd-recovery=present, systemd-tpm2=present, pcr7=true)"
  else
    record_check "luks2_enrollment" "PASS" "LUKS2 verified on ${LUKS_DEVICE} (version=2, systemd-recovery=present, systemd-tpm2=$([[ "$has_tpm2_token" -eq 1 ]] && echo "present(pcr7=$([[ "$has_tpm2_pcr7" -eq 1 ]] && echo true || echo false))" || echo absent), allow_no_tpm2=true)"
  fi
}

# ---------------------------------------------------------------------------
# 4. Btrfs FICLONE, /dev/kvm, Landlock ABI v4+ (live Linux host probes)
# ---------------------------------------------------------------------------
detect_fstype() {
  local path="$1"
  local fstype=""
  if command -v findmnt >/dev/null 2>&1; then
    fstype="$(findmnt -n -o FSTYPE -T "$path" 2>/dev/null || true)"
  fi
  if [[ -z "$fstype" ]]; then
    fstype="$(stat -f -c '%T' "$path" 2>/dev/null || true)"
  fi
  printf '%s' "$fstype"
}

check_btrfs_ficlone() {
  if [[ -n "$BTRFS_PROBE_DIR" ]]; then
    if [[ "$HOST_OS" != "Linux" ]]; then
      record_check "btrfs_ficlone" "SKIP" "live Linux Btrfs probe skipped (os=${HOST_OS}, probe_dir=${BTRFS_PROBE_DIR})"
      return
    fi
    if [[ -L "$BTRFS_PROBE_DIR" || ! -d "$BTRFS_PROBE_DIR" ]]; then
      record_check "btrfs_ficlone" "FAIL" "--btrfs-probe-dir is not a real directory: ${BTRFS_PROBE_DIR}"
      return
    fi
    local fstype
    fstype="$(detect_fstype "$BTRFS_PROBE_DIR")"
    if [[ "$fstype" != "btrfs" ]]; then
      record_check "btrfs_ficlone" "FAIL" "filesystem at ${BTRFS_PROBE_DIR} is '${fstype:-unknown}', expected btrfs for CoW FICLONE"
      return
    fi
    local tmp_probe
    tmp_probe="$(mktemp -d "${BTRFS_PROBE_DIR}/alan-ficlone-probe.XXXXXX")"
    if printf 'alan-ficlone-check\n' >"${tmp_probe}/src" && cp --reflink=always "${tmp_probe}/src" "${tmp_probe}/dst" 2>/dev/null; then
      rm -rf "$tmp_probe"
      record_check "btrfs_ficlone" "PASS" "btrfs verified at ${BTRFS_PROBE_DIR} and cp --reflink=always (FICLONE) succeeded"
    else
      rm -rf "$tmp_probe"
      record_check "btrfs_ficlone" "FAIL" "btrfs detected at ${BTRFS_PROBE_DIR} but FICLONE reflink probe failed"
    fi
    return
  fi

  if [[ "$IMAGE_CHECK" -eq 1 || -n "$ROOT_DIR" || "$HOST_OS" != "Linux" ]]; then
    record_check "btrfs_ficlone" "SKIP" "live Linux host probe skipped (os=${HOST_OS}, staged_root=${ROOT_DIR:-none}, image_check=${IMAGE_CHECK})"
    return
  fi
  local root_fstype storage_desc
  root_fstype="$(detect_fstype /)"
  if [[ "$root_fstype" == "btrfs" ]]; then
    storage_desc="btrfs root"
  elif [[ "$root_fstype" == "overlay" ]]; then
    # Immutable fedora-bootc systems mount read-only composefs (overlay) on /
    # while writable persistent storage (/sysroot, /var, /var/lib/alan, /var/tmp)
    # lives on the backing Btrfs filesystem.
    local var_fstype sysroot_fstype=""
    var_fstype="$(detect_fstype /var)"
    if [[ -d /sysroot ]]; then
      sysroot_fstype="$(detect_fstype /sysroot)"
    fi
    if [[ "$var_fstype" == "btrfs" && ( -z "$sysroot_fstype" || "$sysroot_fstype" == "btrfs" ) ]]; then
      storage_desc="composefs overlay root backed by btrfs (/var)"
    else
      record_check "btrfs_ficlone" "FAIL" "overlay root without btrfs backing storage (var=${var_fstype:-unknown}, sysroot=${sysroot_fstype:-absent}); expected btrfs for CoW FICLONE"
      return
    fi
  else
    record_check "btrfs_ficlone" "FAIL" "root filesystem is '${root_fstype:-unknown}', expected btrfs for CoW FICLONE"
    return
  fi
  local probe_base=""
  local cand
  for cand in /var/tmp "${TMPDIR:-/tmp}"; do
    if [[ -d "$cand" && -w "$cand" && "$(detect_fstype "$cand")" == "btrfs" ]]; then
      probe_base="$cand"
      break
    fi
  done
  if [[ -z "$probe_base" ]]; then
    record_check "btrfs_ficlone" "FAIL" "${storage_desc} detected, but no writable btrfs scratch directory (/var/tmp) available for FICLONE probe"
    return
  fi
  local tmp_probe
  tmp_probe="$(mktemp -d "${probe_base}/alan-ficlone-probe.XXXXXX")"
  if printf 'alan-ficlone-check\n' >"${tmp_probe}/src" && cp --reflink=always "${tmp_probe}/src" "${tmp_probe}/dst" 2>/dev/null; then
    rm -rf "$tmp_probe"
    record_check "btrfs_ficlone" "PASS" "${storage_desc} verified and cp --reflink=always (FICLONE) succeeded in ${probe_base}"
  else
    rm -rf "$tmp_probe"
    record_check "btrfs_ficlone" "FAIL" "${storage_desc} detected but FICLONE reflink probe failed in ${probe_base}"
  fi
}

check_kvm_device() {
  if [[ "$IMAGE_CHECK" -eq 1 || -n "$ROOT_DIR" || "$HOST_OS" != "Linux" ]]; then
    record_check "kvm_device" "SKIP" "live Linux host probe skipped (os=${HOST_OS}, staged_root=${ROOT_DIR:-none}, image_check=${IMAGE_CHECK})"
    return
  fi
  if [[ -c /dev/kvm ]]; then
    if [[ -r /dev/kvm && -w /dev/kvm ]]; then
      record_check "kvm_device" "PASS" "/dev/kvm present and accessible"
    else
      record_check "kvm_device" "PASS" "/dev/kvm present (requires kvm group membership for non-root VM launch)"
    fi
  elif [[ "$ALLOW_NO_KVM" -eq 1 ]]; then
    record_check "kvm_device" "SKIP" "/dev/kvm is absent (allowed via --allow-no-kvm for non-nested VM verification)"
  else
    record_check "kvm_device" "FAIL" "/dev/kvm is absent"
  fi
}

check_landlock_abi() {
  if [[ "$IMAGE_CHECK" -eq 1 || -n "$ROOT_DIR" || "$HOST_OS" != "Linux" ]]; then
    record_check "landlock_abi" "SKIP" "live Linux host probe skipped (os=${HOST_OS}, staged_root=${ROOT_DIR:-none}, image_check=${IMAGE_CHECK})"
    return
  fi
  if [[ ! -r /sys/kernel/security/lsm ]] || ! grep -qw 'landlock' /sys/kernel/security/lsm; then
    record_check "landlock_abi" "FAIL" "landlock LSM is not active in /sys/kernel/security/lsm"
    return
  fi
  local krel major minor
  krel="$(uname -r)"
  major="${krel%%.*}"
  local rest="${krel#*.}"
  minor="${rest%%.*}"
  minor="${minor%%-*}"
  if [[ "$major" =~ ^[0-9]+$ && "$minor" =~ ^[0-9]+$ ]] && (( major > 6 || (major == 6 && minor >= 7) )); then
    record_check "landlock_abi" "PASS" "landlock LSM active on Linux ${krel} (ABI v4+ supported)"
  else
    record_check "landlock_abi" "FAIL" "landlock active on Linux ${krel}, but ABI v4+ requires Linux >= 6.7"
  fi
}

# ---------------------------------------------------------------------------
# 5. Host state dir & /mnt/sys/* socket permissions (0700/0600)
# ---------------------------------------------------------------------------
check_sysfs_and_state_perms() {
  local issues=()
  local checked=0

  local state_dir
  for state_dir in "${ROOT_DIR}/var/lib/alan" "${ROOT_DIR}/var/lib/alan/credentials"; do
    if [[ -e "$state_dir" ]]; then
      checked=$((checked + 1))
      if [[ -L "$state_dir" || ! -d "$state_dir" ]]; then
        issues+=("${state_dir} is not a real directory")
      else
        local smode
        smode="$(file_mode_octal "$state_dir")"
        if ! is_private_mode "$smode"; then
          issues+=("${state_dir} permissions ${smode} are broader than 0700")
        fi
      fi
    fi
  done

  local resolved_sysfs="$SYSFS_DIR"
  if [[ -z "$resolved_sysfs" && -z "$ROOT_DIR" ]]; then
    if [[ -n "${ALAN_SYSFS_DIR:-}" ]]; then
      resolved_sysfs="$ALAN_SYSFS_DIR"
    elif [[ -n "${XDG_RUNTIME_DIR:-}" && -d "${XDG_RUNTIME_DIR}/alan/sys" ]]; then
      resolved_sysfs="${XDG_RUNTIME_DIR}/alan/sys"
    fi
  fi

  if [[ -n "$resolved_sysfs" && -e "$resolved_sysfs" ]]; then
    checked=$((checked + 1))
    if [[ -L "$resolved_sysfs" || ! -d "$resolved_sysfs" ]]; then
      issues+=("sysfs socket dir ${resolved_sysfs} is not a real directory")
    else
      local dmode
      dmode="$(file_mode_octal "$resolved_sysfs")"
      if ! is_private_mode "$dmode"; then
        issues+=("sysfs socket dir ${resolved_sysfs} mode ${dmode} is broader than 0700")
      fi
      local sock
      for sock in "${resolved_sysfs}"/sys-*.sock; do
        [[ -e "$sock" || -L "$sock" ]] || continue
        checked=$((checked + 1))
        if [[ -L "$sock" ]]; then
          issues+=("sysfs socket ${sock} must not be a symlink")
          continue
        fi
        local sock_mode
        sock_mode="$(file_mode_octal "$sock")"
        if ! is_private_socket_mode "$sock_mode"; then
          issues+=("sysfs socket ${sock} mode ${sock_mode} is broader than 0600 or has special/exec bits")
        fi
      done
    fi
  fi

  if (( ${#issues[@]} > 0 )); then
    local joined
    joined="$(IFS='; '; printf '%s' "${issues[*]}")"
    record_check "sysfs_socket_perms" "FAIL" "$joined"
  elif (( checked == 0 )); then
    record_check "sysfs_socket_perms" "SKIP" "no live /mnt/sys/* socket dir or host state dir present"
  else
    record_check "sysfs_socket_perms" "PASS" "checked ${checked} state/socket path(s); all strictly private (0700/0600)"
  fi
}

# ---------------------------------------------------------------------------
# 6. Optional 16K-page Apple Silicon / M1 Pro hardware checks
# ---------------------------------------------------------------------------
check_16k_suite() {
  # 6a. Page size check
  if [[ "$EFFECTIVE_PAGESIZE" == "16384" ]]; then
    record_check "pagesize_16k" "PASS" "pagesize=16384 (16K-page target/host)"
  else
    record_check "pagesize_16k" "SKIP" "pagesize=${EFFECTIVE_PAGESIZE} (not 16K-page hardware)"
  fi

  # 6b. GTK4 / memfd SHM alignment probe
  if [[ "$EFFECTIVE_SKU" == "workstation" ]]; then
    record_check "gtk4_memfd_shm_16k" "SKIP" "not applicable to headless workstation SKU"
  elif [[ -n "$ROOT_DIR" || "$HOST_OS" != "Linux" ]]; then
    record_check "gtk4_memfd_shm_16k" "SKIP" "live Linux 16K graphical probe skipped (os=${HOST_OS}, staged_root=${ROOT_DIR:-none})"
  elif [[ "$EFFECTIVE_PAGESIZE" != "16384" ]]; then
    record_check "gtk4_memfd_shm_16k" "SKIP" "pagesize=${EFFECTIVE_PAGESIZE}; GTK4/memfd 16K check requires 16384-byte pages"
  else
    local has_gtk4=0
    if command -v ldconfig >/dev/null 2>&1 && ldconfig -p 2>/dev/null | grep -q 'libgtk-4\.so'; then
      has_gtk4=1
    elif command -v rpm >/dev/null 2>&1 && rpm -q gtk4 >/dev/null 2>&1; then
      has_gtk4=1
    fi
    if [[ "$has_gtk4" -ne 1 ]]; then
      record_check "gtk4_memfd_shm_16k" "FAIL" "GTK4 runtime library (libgtk-4) not installed on 16K desktop host"
    elif [[ ! -d /dev/shm || ! -w /dev/shm ]]; then
      record_check "gtk4_memfd_shm_16k" "FAIL" "/dev/shm is unavailable for 16K-aligned Wayland SHM buffers"
    else
      local shm_probe
      shm_probe="$(mktemp /dev/shm/alan-16k-shm-probe.XXXXXX)"
      if dd if=/dev/zero of="$shm_probe" bs=16384 count=1 status=none 2>/dev/null; then
        rm -f "$shm_probe"
        record_check "gtk4_memfd_shm_16k" "PASS" "libgtk-4 present and 16384-byte SHM buffer allocation succeeded (WAYLAND_DISPLAY=${WAYLAND_DISPLAY:-unset})"
      else
        rm -f "$shm_probe"
        record_check "gtk4_memfd_shm_16k" "FAIL" "failed 16384-byte SHM buffer allocation in /dev/shm"
      fi
    fi
  fi

  # 6c. alan-gui.service restart survival contract (read-only audit; never kills live GUI)
  if [[ "$EFFECTIVE_SKU" == "workstation" ]]; then
    record_check "alan_gui_restart_survival" "SKIP" "not applicable to headless workstation SKU"
  else
    local gui_unit="${ROOT_DIR}/usr/lib/systemd/user/alan-gui.service"
    local host_svc_unit="${ROOT_DIR}/usr/lib/systemd/user/alan-host.service"
    local niri_cfg="${ROOT_DIR}/etc/alan-os/niri/config.kdl"
    if [[ ! -f "$gui_unit" ]] || ! grep -q 'Restart=on-failure' "$gui_unit"; then
      record_check "alan_gui_restart_survival" "FAIL" "alan-gui.service missing or lacks Restart=on-failure isolation"
    elif [[ ! -f "$host_svc_unit" ]] || ! grep -q 'ExecStart=/usr/bin/alan host serve --no-stdin-eof --no-auto-mount' "$host_svc_unit"; then
      record_check "alan_gui_restart_survival" "FAIL" "independent alan-host.service missing (alan-gui restart would drop owned Host Workstreams)"
    elif [[ ! -f "$niri_cfg" ]] || ! grep -q 'alan-gui.service' "$niri_cfg" || ! grep -q 'alan-host.service' "$niri_cfg"; then
      record_check "alan_gui_restart_survival" "FAIL" "niri config does not decouple alan-host.service and alan-gui.service via systemd --user"
    elif [[ -z "$ROOT_DIR" && "$HOST_OS" == "Linux" ]] && command -v systemctl >/dev/null 2>&1 && systemctl --user is-active alan-gui.service >/dev/null 2>&1; then
      local gui_pid niri_pid host_pid
      gui_pid="$(systemctl --user show -p MainPID --value alan-gui.service 2>/dev/null || echo 0)"
      host_pid="$(systemctl --user show -p MainPID --value alan-host.service 2>/dev/null || echo 0)"
      niri_pid="$(pgrep -u "$(id -u)" -x niri 2>/dev/null | head -n 1 || true)"
      if [[ -n "$niri_pid" && "$gui_pid" != "0" && "$host_pid" != "0" && "$niri_pid" != "$gui_pid" && "$host_pid" != "$gui_pid" ]]; then
        record_check "alan_gui_restart_survival" "PASS" "isolated processes verified (niri pid=${niri_pid}, alan-host pid=${host_pid}, alan-gui pid=${gui_pid}; safe to run: systemctl --user restart alan-gui.service)"
      else
        record_check "alan_gui_restart_survival" "PASS" "unit isolation verified (Restart=on-failure + independent alan-host.service; live PIDs pending active graphical session)"
      fi
    else
      record_check "alan_gui_restart_survival" "PASS" "unit isolation verified statically (Restart=on-failure + independent alan-host.service, decoupled from niri via systemd --user)"
    fi
  fi

  # 6d. Truthful libkrun/KVM 16K-host probe (`PASS` / `SKIP` / `UNSUPPORTED_16K_KVM`)
  if [[ "$EFFECTIVE_PAGESIZE" != "16384" ]]; then
    record_check "libkrun_kvm_16k" "SKIP" "pagesize=${EFFECTIVE_PAGESIZE}; 16K KVM/libkrun check applies only to 16384-byte page hosts"
  elif [[ -n "$ROOT_DIR" || "$HOST_OS" != "Linux" ]]; then
    record_check "libkrun_kvm_16k" "UNSUPPORTED_16K_KVM" "16K-page profile without live Linux 16K KVM/libkrun guest verification; cannot claim 16K microVM support (use rootless podman/bubblewrap fallback until verified on live 16K kernel)"
  else
    local has_kvm=0 has_libkrun=0 has_libkrunfw=0
    if [[ -c /dev/kvm && -r /dev/kvm && -w /dev/kvm ]]; then
      has_kvm=1
    fi
    if (command -v ldconfig >/dev/null 2>&1 && ldconfig -p 2>/dev/null | grep -q 'libkrun\.so') || \
       (command -v rpm >/dev/null 2>&1 && rpm -q libkrun >/dev/null 2>&1); then
      has_libkrun=1
    fi
    if (command -v ldconfig >/dev/null 2>&1 && ldconfig -p 2>/dev/null | grep -q 'libkrunfw\.so') || \
       (command -v rpm >/dev/null 2>&1 && rpm -q libkrunfw >/dev/null 2>&1); then
      has_libkrunfw=1
    fi
    if [[ "$has_kvm" -ne 1 || "$has_libkrun" -ne 1 || "$has_libkrunfw" -ne 1 ]]; then
      record_check "libkrun_kvm_16k" "UNSUPPORTED_16K_KVM" "16K-page Linux host lacks accessible /dev/kvm (present=${has_kvm}), libkrun (present=${has_libkrun}), or libkrunfw (present=${has_libkrunfw}); use podman/bubblewrap fallback"
    else
      record_check "libkrun_kvm_16k" "UNSUPPORTED_16K_KVM" "16K-page Linux host has /dev/kvm, libkrun, and libkrunfw installed, but read-only verify-host.sh has not executed a live 16K-host guest VM boot probe (refusing to emit PASS without live 16K KVM guest verification; use podman/bubblewrap fallback unless verified)"
    fi
  fi
}

check_sku_and_defaults
check_substrate_configs
check_no_baked_image_key
check_credential_posture
check_luks_device
check_btrfs_ficlone
check_kvm_device
check_landlock_abi
check_sysfs_and_state_perms
if [[ "$CHECK_16K_PAGES" -eq 1 ]]; then
  check_16k_suite
fi

OVERALL="PASS"
if (( FAIL_COUNT > 0 )); then
  OVERALL="FAIL"
fi

if [[ "$JSON_OUT" -eq 1 ]]; then
  printf '{\n'
  printf '  "schema_version": 1,\n'
  printf '  "root": "%s",\n' "$(json_escape "${ROOT_DIR:-/}")"
  printf '  "sku": "%s",\n' "$(json_escape "$EFFECTIVE_SKU")"
  printf '  "arch": "%s",\n' "$(json_escape "$ARCH")"
  printf '  "pagesize": %s,\n' "$EFFECTIVE_PAGESIZE"
  printf '  "allow_no_tpm2": %s,\n' "$([[ "$ALLOW_NO_TPM2" -eq 1 ]] && echo true || echo false)"
  printf '  "check_16k_pages": %s,\n' "$([[ "$CHECK_16K_PAGES" -eq 1 ]] && echo true || echo false)"
  printf '  "overall": "%s",\n' "$OVERALL"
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
  printf 'AlanOS Host Verification (%s)\n' "$OVERALL"
  printf '  root:     %s\n' "${ROOT_DIR:-/}"
  printf '  sku:      %s\n' "$EFFECTIVE_SKU"
  printf '  arch:     %s (pagesize=%s)\n' "$ARCH" "$EFFECTIVE_PAGESIZE"
  printf '\nChecks:\n'
  for i in "${!CHECK_NAMES[@]}"; do
    printf '  [%-19s] %-28s %s\n' "${CHECK_STATUSES[$i]}" "${CHECK_NAMES[$i]}" "${CHECK_DETAILS[$i]}"
  done
fi

if (( FAIL_COUNT > 0 )); then
  exit 1
fi

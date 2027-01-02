#!/usr/bin/env bash
set -euo pipefail

# Shared, idempotent AlanOS assembler used verbatim by:
#   1. `deploy/alan-os/Containerfile` (`--mode image`, immutable fedora-bootc dual-SKU)
#   2. Live Fedora Minimal and Apple Silicon M1 Pro Fedora Asahi Minimal hosts (`--mode host`)
#
# Usage:
#   assemble-alan-os.sh \
#     --sku workstation|desktop \
#     --mode image|host \
#     [--tpm2 auto|required|disabled] \
#     [--compositor niri|alan-comp] \
#     [--root <dir>] \
#     [--skip-packages] \
#     [--local-alan-bin /path/to/alan] \
#     [--local-alan-gui-bin /path/to/alan-gui] \
#     [--local-alan-comp-bin /path/to/alan-comp] \
#     [--local-alan-greeter-bin /path/to/alan-greeter] \
#     [--auto-login-user <user> --confirm-luks-single-user] \
#     [--dry-run]

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PKG_DIR="${SCRIPT_DIR}/packages"
ROOTFS_DIR="${SCRIPT_DIR}/rootfs"

SKU="workstation"
MODE=""
TPM2_MODE="auto"
DEFAULT_COMPOSITOR="niri"
ROOT_DIR=""
SKIP_PACKAGES=0
LOCAL_ALAN_BIN=""
LOCAL_ALAN_GUI_BIN=""
LOCAL_ALAN_COMP_BIN=""
LOCAL_ALAN_GREETER_BIN=""
AUTO_LOGIN_USER=""
CONFIRM_LUKS_SINGLE_USER=0
DRY_RUN=0

usage() {
  sed -n '3,20p' "$0"
}

die() {
  printf 'assemble-alan-os: error: %s\n' "$*" >&2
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

validate_local_bin() {
  local label="$1"
  local bin_path="$2"
  [[ -e "$bin_path" ]] || die "$label does not exist: $bin_path"
  [[ ! -L "$bin_path" ]] || die "$label must not be a symlink: $bin_path"
  [[ -f "$bin_path" ]] || die "$label must be a regular file: $bin_path"
  [[ -x "$bin_path" ]] || die "$label is not executable: $bin_path"
}

read_manifest() {
  local manifest="$1"
  [[ -f "$manifest" ]] || die "missing package manifest: $manifest"
  grep -Ev '^[[:space:]]*(#|$)' "$manifest" | sed 's/^[[:space:]]*//;s/[[:space:]]*$//'
}

install_file() {
  local mode="$1"
  local src="$2"
  local rel_dst="$3"
  local dst="${ROOT_DIR}/${rel_dst}"
  if [[ "$DRY_RUN" -eq 1 ]]; then
    printf '[dry-run] install -m %s %s -> %s\n' "$mode" "$src" "$dst"
    return 0
  fi
  install -d -m 0755 "$(dirname "$dst")"
  install -m "$mode" "$src" "$dst"
}

link_unit() {
  local target="$1"
  local rel_link="$2"
  local dst="${ROOT_DIR}/${rel_link}"
  if [[ "$DRY_RUN" -eq 1 ]]; then
    printf '[dry-run] ln -sfn %s %s\n' "$target" "$dst"
    return 0
  fi
  install -d -m 0755 "$(dirname "$dst")"
  ln -sfn "$target" "$dst"
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --sku)
      SKU="${2:?missing value for --sku}"
      shift 2
      ;;
    --mode)
      MODE="${2:?missing value for --mode}"
      shift 2
      ;;
    --tpm2)
      TPM2_MODE="${2:?missing value for --tpm2}"
      shift 2
      ;;
    --compositor)
      DEFAULT_COMPOSITOR="${2:?missing value for --compositor}"
      shift 2
      ;;
    --root)
      ROOT_DIR="${2:?missing value for --root}"
      shift 2
      ;;
    --skip-packages)
      SKIP_PACKAGES=1
      shift
      ;;
    --local-alan-bin)
      LOCAL_ALAN_BIN="${2:?missing value for --local-alan-bin}"
      shift 2
      ;;
    --local-alan-gui-bin)
      LOCAL_ALAN_GUI_BIN="${2:?missing value for --local-alan-gui-bin}"
      shift 2
      ;;
    --local-alan-comp-bin)
      LOCAL_ALAN_COMP_BIN="${2:?missing value for --local-alan-comp-bin}"
      shift 2
      ;;
    --local-alan-greeter-bin)
      LOCAL_ALAN_GREETER_BIN="${2:?missing value for --local-alan-greeter-bin}"
      shift 2
      ;;
    --auto-login-user)
      AUTO_LOGIN_USER="${2:?missing value for --auto-login-user}"
      shift 2
      ;;
    --confirm-luks-single-user)
      CONFIRM_LUKS_SINGLE_USER=1
      shift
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
      die "unknown option: $1"
      ;;
  esac
done

case "$SKU" in
  workstation|desktop) ;;
  *) die "invalid --sku '$SKU' (expected workstation or desktop)" ;;
esac

case "$MODE" in
  image|host) ;;
  *) die "--mode is required and must be 'image' or 'host'" ;;
esac

case "$TPM2_MODE" in
  auto|required|disabled) ;;
  *) die "invalid --tpm2 '$TPM2_MODE' (expected auto, required, or disabled)" ;;
esac

case "$DEFAULT_COMPOSITOR" in
  niri|alan-comp) ;;
  *) die "invalid --compositor '$DEFAULT_COMPOSITOR' (expected niri or alan-comp)" ;;
esac

if [[ -n "$ROOT_DIR" ]]; then
  validate_abs_path "--root" "$ROOT_DIR"
  ROOT_DIR="${ROOT_DIR%/}"
fi

if [[ -n "$LOCAL_ALAN_BIN" ]]; then
  validate_local_bin "--local-alan-bin" "$LOCAL_ALAN_BIN"
fi
if [[ -n "$LOCAL_ALAN_GUI_BIN" ]]; then
  validate_local_bin "--local-alan-gui-bin" "$LOCAL_ALAN_GUI_BIN"
fi
if [[ -n "$LOCAL_ALAN_COMP_BIN" ]]; then
  validate_local_bin "--local-alan-comp-bin" "$LOCAL_ALAN_COMP_BIN"
fi
if [[ -n "$LOCAL_ALAN_GREETER_BIN" ]]; then
  validate_local_bin "--local-alan-greeter-bin" "$LOCAL_ALAN_GREETER_BIN"
fi

# Fail-closed validation for optional single-user No-TPM2 LUKS2 initial_session autologin.
if [[ "$CONFIRM_LUKS_SINGLE_USER" -eq 1 && -z "$AUTO_LOGIN_USER" ]]; then
  die "--confirm-luks-single-user requires --auto-login-user <user>"
fi
if [[ -n "$AUTO_LOGIN_USER" ]]; then
  if [[ "$MODE" == "image" ]]; then
    die "--auto-login-user is forbidden in --mode image; container images must never bake autologin"
  fi
  if [[ "$SKU" != "desktop" ]]; then
    die "--auto-login-user is only supported for --sku desktop"
  fi
  if [[ "$CONFIRM_LUKS_SINGLE_USER" -ne 1 ]]; then
    die "--auto-login-user requires explicit --confirm-luks-single-user acknowledgment (single-user LUKS2 passphrase unlock only)"
  fi
  if ! [[ "$AUTO_LOGIN_USER" =~ ^[a-z_][a-z0-9_-]{0,31}$ ]]; then
    die "invalid --auto-login-user '${AUTO_LOGIN_USER}' (must match POSIX ^[a-z_][a-z0-9_-]{0,31}$)"
  fi
  case "$AUTO_LOGIN_USER" in
    root|greeter)
      die "refusing to enable --auto-login-user for privileged or greeter account '${AUTO_LOGIN_USER}'"
      ;;
  esac
  if [[ "$DRY_RUN" -eq 0 ]]; then
    if [[ -n "$ROOT_DIR" ]]; then
      staged_passwd="${ROOT_DIR}/etc/passwd"
      [[ -f "$staged_passwd" && ! -L "$staged_passwd" ]] \
        || die "--auto-login-user '${AUTO_LOGIN_USER}' requires an existing account in ${staged_passwd}"
      awk -F: -v u="$AUTO_LOGIN_USER" '$1 == u { found = 1 } END { exit(found ? 0 : 1) }' "$staged_passwd" \
        || die "--auto-login-user '${AUTO_LOGIN_USER}' does not exist in ${staged_passwd}"
    else
      if ! id -u "$AUTO_LOGIN_USER" >/dev/null 2>&1; then
        die "--auto-login-user '${AUTO_LOGIN_USER}' does not exist on this host"
      fi
    fi
  fi
fi

# Detect architecture, host page size (16384 vs 4096), TPM2, and Apple Silicon Asahi stack.
RAW_ARCH="$(uname -m)"
case "$RAW_ARCH" in
  x86_64|amd64) ARCH="x86_64" ;;
  aarch64|arm64) ARCH="aarch64" ;;
  *) die "unsupported architecture: $RAW_ARCH" ;;
esac

PAGESIZE="$(getconf PAGESIZE 2>/dev/null || echo 4096)"
if ! [[ "$PAGESIZE" =~ ^[0-9]+$ ]]; then
  PAGESIZE=4096
fi

TPM_PROBE_PATH="${ROOT_DIR}/dev/tpmrm0"
TPM2_PRESENT="false"
if [[ -n "$ROOT_DIR" ]]; then
  if [[ -c "$TPM_PROBE_PATH" || -e "$TPM_PROBE_PATH" ]]; then
    TPM2_PRESENT="true"
  fi
else
  if [[ -c "/dev/tpmrm0" ]]; then
    TPM2_PRESENT="true"
  fi
fi

ASAHI_DETECTED="false"
if [[ -d "${ROOT_DIR}/boot/efi/m1n1" || -d "${ROOT_DIR}/boot/dtb/apple" ]]; then
  ASAHI_DETECTED="true"
elif [[ -f "${ROOT_DIR}/etc/os-release" ]] && grep -qi 'asahi' "${ROOT_DIR}/etc/os-release"; then
  ASAHI_DETECTED="true"
elif [[ -z "$ROOT_DIR" ]] && command -v rpm >/dev/null 2>&1 && rpm -qa 'asahi-*' 2>/dev/null | grep -q .; then
  ASAHI_DETECTED="true"
fi

ASAHI_PRESERVED="false"
if [[ "$MODE" == "host" && "$ASAHI_DETECTED" == "true" ]]; then
  ASAHI_PRESERVED="true"
fi

# Fail closed before mutating the host if --mode host requires TPM2 and /dev/tpmrm0 is absent.
if [[ "$MODE" == "host" && "$TPM2_MODE" == "required" && "$TPM2_PRESENT" != "true" ]]; then
  die "TPM2 is required (--tpm2 required) for --mode host, but ${TPM_PROBE_PATH} is absent; refusing to silently downgrade from HardwareSealed. Pass --tpm2 disabled only if you explicitly accept SessionEnvelope posture."
fi

printf 'AlanOS assembly: sku=%s mode=%s tpm2=%s arch=%s pagesize=%s tpm2_present=%s asahi_preserved=%s root=%s\n' \
  "$SKU" "$MODE" "$TPM2_MODE" "$ARCH" "$PAGESIZE" "$TPM2_PRESENT" "$ASAHI_PRESERVED" "${ROOT_DIR:-/}"

# 1. Install packages from SSOT manifests (unless --skip-packages).
PACKAGES=()
while IFS= read -r pkg; do
  [[ -n "$pkg" ]] && PACKAGES+=("$pkg")
done < <(read_manifest "${PKG_DIR}/workstation.txt")

if [[ "$SKU" == "desktop" ]]; then
  while IFS= read -r pkg; do
    [[ -n "$pkg" ]] && PACKAGES+=("$pkg")
  done < <(read_manifest "${PKG_DIR}/desktop.txt")
fi

if [[ "$SKIP_PACKAGES" -eq 0 ]]; then
  DNF_CMD=(dnf -y install --setopt=install_weak_deps=False)
  if [[ -n "$ROOT_DIR" ]]; then
    DNF_CMD+=(--installroot="$ROOT_DIR")
  fi
  if [[ "$ASAHI_PRESERVED" == "true" ]]; then
    # Never alter Apple Silicon Asahi kernel or bootloader stack on live Fedora Asahi hosts.
    DNF_CMD+=(--exclude='kernel*,asahi-*,m1n1*,uboot-*,u-boot*')
  fi
  DNF_CMD+=("${PACKAGES[@]}")

  if [[ "$DRY_RUN" -eq 1 ]]; then
    printf '[dry-run] would run:'
    printf ' %q' "${DNF_CMD[@]}"
    printf '\n'
  else
    command -v dnf >/dev/null 2>&1 || die "dnf is required when --skip-packages is not set"
    "${DNF_CMD[@]}"
    if [[ "$MODE" == "image" ]]; then
      dnf clean all
      rm -rf \
        "${ROOT_DIR}/var/cache/dnf" \
        "${ROOT_DIR}/var/cache/libdnf5" \
        "${ROOT_DIR}/var/log/dnf"* \
        "${ROOT_DIR}/var/log/hawkey"*
    fi
  fi
else
  printf 'Skipping dnf package installation (--skip-packages; %d packages declared in manifests).\n' "${#PACKAGES[@]}"
fi

# 2. Install shared rootfs configuration, bootc kargs, storage layout, tmpfiles/sysusers,
#    enrollment/config helpers, and verifiers.
install_file 0644 "${ROOTFS_DIR}/etc/alan-os/workstation-defaults.toml" "etc/alan-os/workstation-defaults.toml"
install_file 0644 "${ROOTFS_DIR}/etc/alan-os/storage-layout.toml" "etc/alan-os/storage-layout.toml"
install_file 0644 "${ROOTFS_DIR}/etc/profile.d/alan-os-credentials.sh" "etc/profile.d/alan-os-credentials.sh"
install_file 0644 "${ROOTFS_DIR}/usr/lib/bootc/kargs.d/10-alan-os-security.toml" "usr/lib/bootc/kargs.d/10-alan-os-security.toml"
install_file 0644 "${ROOTFS_DIR}/usr/lib/tmpfiles.d/alan-os.conf" "usr/lib/tmpfiles.d/alan-os.conf"
install_file 0644 "${ROOTFS_DIR}/usr/lib/sysusers.d/alan-os.conf" "usr/lib/sysusers.d/alan-os.conf"
install_file 0755 "${ROOTFS_DIR}/usr/libexec/alan-os/enroll-disk-and-creds.sh" "usr/libexec/alan-os/enroll-disk-and-creds.sh"
install_file 0755 "${ROOTFS_DIR}/usr/libexec/alan-os/init-workstation-config.sh" "usr/libexec/alan-os/init-workstation-config.sh"
install_file 0755 "${ROOTFS_DIR}/usr/libexec/alan-os/wait-for-sysfs-ready.sh" "usr/libexec/alan-os/wait-for-sysfs-ready.sh"
install_file 0755 "${ROOTFS_DIR}/usr/libexec/alan-os/with-credential-env.sh" "usr/libexec/alan-os/with-credential-env.sh"
install_file 0755 "${SCRIPT_DIR}/verify-host.sh" "usr/libexec/alan-os/verify-host.sh"
install_file 0755 "${SCRIPT_DIR}/verify-bootc-update-rollback.sh" "usr/libexec/alan-os/verify-bootc-update-rollback.sh"

# 3. Install shared first-boot enrollment unit + SKU-specific units, compositor config, and presets.
install_file 0644 "${ROOTFS_DIR}/usr/lib/systemd/system/alan-os-enroll-creds.service" "usr/lib/systemd/system/alan-os-enroll-creds.service"
link_unit "/usr/lib/systemd/system/alan-os-enroll-creds.service" \
  "etc/systemd/system/multi-user.target.wants/alan-os-enroll-creds.service"
install_file 0644 "${ROOTFS_DIR}/usr/lib/systemd/system/alan-workstation.service" "usr/lib/systemd/system/alan-workstation.service"

if [[ "$SKU" == "workstation" ]]; then
  link_unit "/usr/lib/systemd/system/alan-workstation.service" \
    "etc/systemd/system/multi-user.target.wants/alan-workstation.service"
  link_unit "/usr/lib/systemd/system/multi-user.target" \
    "etc/systemd/system/default.target"
  if [[ "$DRY_RUN" -eq 0 ]]; then
    install -d -m 0755 "${ROOT_DIR}/usr/lib/systemd/system-preset"
    cat >"${ROOT_DIR}/usr/lib/systemd/system-preset/80-alan-os.preset" <<'EOF'
enable NetworkManager.service
enable upower.service
enable power-profiles-daemon.service
enable alan-os-enroll-creds.service
enable alan-workstation.service
EOF
  fi
else
  # Desktop SKU: install flicker-free Plymouth boot splash + kargs + greetd handover drop-in,
  # dual-session greetd + alan-greeter + niri + alan-comp config/sessions +
  # isolated user units + lock screen + /etc/skel workstation config; disable headless default.
  install_file 0644 "${ROOTFS_DIR}/usr/lib/bootc/kargs.d/20-alan-os-boot-splash.toml" "usr/lib/bootc/kargs.d/20-alan-os-boot-splash.toml"
  install_file 0644 "${ROOTFS_DIR}/etc/plymouth/plymouthd.conf" "etc/plymouth/plymouthd.conf"
  install_file 0644 "${ROOTFS_DIR}/usr/share/plymouth/themes/alan-os/alan-os.plymouth" "usr/share/plymouth/themes/alan-os/alan-os.plymouth"
  for ply_asset in watermark.png throbber-0001.png entry.png bullet.png lock.png; do
    install_file 0644 "${ROOTFS_DIR}/usr/share/plymouth/themes/alan-os/${ply_asset}" "usr/share/plymouth/themes/alan-os/${ply_asset}"
  done
  install_file 0644 "${ROOTFS_DIR}/usr/lib/systemd/system/greetd.service.d/10-alan-os-plymouth.conf" "usr/lib/systemd/system/greetd.service.d/10-alan-os-plymouth.conf"

  install_file 0644 "${ROOTFS_DIR}/etc/alan-os/niri/config.kdl" "etc/alan-os/niri/config.kdl"
  install_file 0644 "${ROOTFS_DIR}/etc/alan-os/alan-comp.toml" "etc/alan-os/alan-comp.toml"
  install_file 0755 "${ROOTFS_DIR}/usr/libexec/alan-os/start-greeter.sh" "usr/libexec/alan-os/start-greeter.sh"
  install_file 0755 "${ROOTFS_DIR}/usr/libexec/alan-os/start-session.sh" "usr/libexec/alan-os/start-session.sh"
  install_file 0755 "${ROOTFS_DIR}/usr/libexec/alan-os/lock-session.sh" "usr/libexec/alan-os/lock-session.sh"
  install_file 0644 "${ROOTFS_DIR}/usr/share/wayland-sessions/alan-os-niri.desktop" "usr/share/wayland-sessions/alan-os-niri.desktop"
  install_file 0644 "${ROOTFS_DIR}/usr/share/wayland-sessions/alan-os-comp.desktop" "usr/share/wayland-sessions/alan-os-comp.desktop"
  install_file 0644 "${ROOTFS_DIR}/usr/lib/systemd/user/alan-sys-compositor.service" "usr/lib/systemd/user/alan-sys-compositor.service"
  install_file 0644 "${ROOTFS_DIR}/usr/lib/systemd/user/alan-sys-host.service" "usr/lib/systemd/user/alan-sys-host.service"
  install_file 0644 "${ROOTFS_DIR}/usr/lib/systemd/user/alan-host.service" "usr/lib/systemd/user/alan-host.service"
  install_file 0644 "${ROOTFS_DIR}/usr/lib/systemd/user/alan-gui.service" "usr/lib/systemd/user/alan-gui.service"
  install_file 0644 "${ROOTFS_DIR}/usr/lib/systemd/user/alan-lock.service" "usr/lib/systemd/user/alan-lock.service"

  # Render /etc/greetd/config.toml directly from SSOT rootfs template:
  #   - [default_session] always launches start-greeter.sh as `greeter` with --default-compositor
  #   - Optional host-only [initial_session] emitted strictly when --auto-login-user + --confirm-luks-single-user are set
  greetd_src="${ROOTFS_DIR}/etc/greetd/config.toml"
  greetd_dst="${ROOT_DIR}/etc/greetd/config.toml"
  [[ -f "$greetd_src" && ! -L "$greetd_src" ]] || die "missing greetd template: ${greetd_src}"
  if [[ "$DRY_RUN" -eq 1 ]]; then
    printf '[dry-run] install -m 0644 %s -> %s (default_compositor=%s auto_login_user=%s)\n' \
      "$greetd_src" "$greetd_dst" "$DEFAULT_COMPOSITOR" "${AUTO_LOGIN_USER:-none}"
  else
    greetd_dir="$(dirname "$greetd_dst")"
    [[ ! -L "$greetd_dir" ]] || die "refusing to write greetd config inside symlinked directory: ${greetd_dir}"
    [[ ! -L "$greetd_dst" ]] || die "refusing to overwrite symlinked greetd config: ${greetd_dst}"
    install -d -m 0755 "$greetd_dir"
    tmp_greetd="$(mktemp "${greetd_dir}/.config.toml.XXXXXX")"
    trap 'rm -f "${tmp_greetd:-}"' EXIT
    sed "s|--default-compositor niri|--default-compositor ${DEFAULT_COMPOSITOR}|g" "$greetd_src" >"$tmp_greetd"
    if [[ -n "$AUTO_LOGIN_USER" ]]; then
      cat >>"$tmp_greetd" <<EOF

[initial_session]
command = "/usr/libexec/alan-os/start-session.sh ${DEFAULT_COMPOSITOR}"
user = "${AUTO_LOGIN_USER}"
EOF
    fi
    chmod 0644 "$tmp_greetd"
    mv "$tmp_greetd" "$greetd_dst"
    trap - EXIT
  fi

  if [[ "$DRY_RUN" -eq 0 && -z "$ROOT_DIR" ]] && command -v plymouth-set-default-theme >/dev/null 2>&1; then
    plymouth-set-default-theme alan-os || true
  fi

  # Pre-populate /etc/skel so newly created desktop accounts allowlist ~/Projects, ~/Documents, ~/Notes.
  if [[ "$DRY_RUN" -eq 1 ]]; then
    printf '[dry-run] install -d -m 0755 %s/etc/skel/{Projects,Documents,Notes}\n' "${ROOT_DIR}"
    printf '[dry-run] install -m 0600 %s -> %s/etc/skel/.local/share/Alan/Host Store/workstation.toml\n' \
      "${ROOTFS_DIR}/etc/alan-os/skel-workstation.toml" "${ROOT_DIR}"
  else
    install -d -m 0755 \
      "${ROOT_DIR}/etc/skel/Projects" \
      "${ROOT_DIR}/etc/skel/Documents" \
      "${ROOT_DIR}/etc/skel/Notes"
    install -d -m 0700 \
      "${ROOT_DIR}/etc/skel/.local" \
      "${ROOT_DIR}/etc/skel/.local/share" \
      "${ROOT_DIR}/etc/skel/.local/share/Alan" \
      "${ROOT_DIR}/etc/skel/.local/share/Alan/Host Store"
    install -m 0600 \
      "${ROOTFS_DIR}/etc/alan-os/skel-workstation.toml" \
      "${ROOT_DIR}/etc/skel/.local/share/Alan/Host Store/workstation.toml"
  fi

  if [[ "$DRY_RUN" -eq 1 ]]; then
    printf '[dry-run] rm -f %s/etc/systemd/system/multi-user.target.wants/alan-workstation.service\n' "${ROOT_DIR}"
    printf '[dry-run] rm -f %s/etc/systemd/user/graphical-session.target.wants/alan-sys-compositor.service\n' "${ROOT_DIR}"
  else
    rm -f "${ROOT_DIR}/etc/systemd/system/multi-user.target.wants/alan-workstation.service"
    # Do not auto-enable alan-sys-compositor.service globally; niri/config.kdl starts it
    # explicitly for niri sessions so alan-comp's in-process /srv/sys-*.sock sockets are never clobbered.
    rm -f "${ROOT_DIR}/etc/systemd/user/graphical-session.target.wants/alan-sys-compositor.service"
  fi

  link_unit "/usr/lib/systemd/system/greetd.service" \
    "etc/systemd/system/display-manager.service"
  link_unit "/usr/lib/systemd/system/graphical.target" \
    "etc/systemd/system/default.target"
  link_unit "/usr/lib/systemd/user/alan-sys-host.service" \
    "etc/systemd/user/graphical-session.target.wants/alan-sys-host.service"
  link_unit "/usr/lib/systemd/user/alan-host.service" \
    "etc/systemd/user/graphical-session.target.wants/alan-host.service"
  link_unit "/usr/lib/systemd/user/alan-gui.service" \
    "etc/systemd/user/graphical-session.target.wants/alan-gui.service"

  if [[ "$DRY_RUN" -eq 0 ]]; then
    install -d -m 0755 "${ROOT_DIR}/usr/lib/systemd/system-preset" "${ROOT_DIR}/usr/lib/systemd/user-preset"
    cat >"${ROOT_DIR}/usr/lib/systemd/system-preset/80-alan-os.preset" <<'EOF'
enable NetworkManager.service
enable upower.service
enable power-profiles-daemon.service
enable alan-os-enroll-creds.service
enable greetd.service
disable alan-workstation.service
EOF
    cat >"${ROOT_DIR}/usr/lib/systemd/user-preset/80-alan-os.preset" <<'EOF'
enable pipewire.service
enable wireplumber.service
disable alan-sys-compositor.service
enable alan-sys-host.service
enable alan-host.service
enable alan-gui.service
EOF
  fi
fi

# 4. Install optional local binaries into immutable /usr paths.
if [[ -n "$LOCAL_ALAN_BIN" ]]; then
  install_file 0755 "$LOCAL_ALAN_BIN" "usr/bin/alan"
fi
if [[ -n "$LOCAL_ALAN_GUI_BIN" ]]; then
  if [[ "$SKU" != "desktop" ]]; then
    printf 'Note: ignoring --local-alan-gui-bin for headless workstation SKU.\n'
  else
    install_file 0755 "$LOCAL_ALAN_GUI_BIN" "usr/bin/alan-gui"
  fi
fi
if [[ -n "$LOCAL_ALAN_COMP_BIN" ]]; then
  if [[ "$SKU" != "desktop" ]]; then
    printf 'Note: ignoring --local-alan-comp-bin for headless workstation SKU.\n'
  else
    install_file 0755 "$LOCAL_ALAN_COMP_BIN" "usr/bin/alan-comp"
  fi
fi
if [[ -n "$LOCAL_ALAN_GREETER_BIN" ]]; then
  if [[ "$SKU" != "desktop" ]]; then
    printf 'Note: ignoring --local-alan-greeter-bin for headless workstation SKU.\n'
  else
    install_file 0755 "$LOCAL_ALAN_GREETER_BIN" "usr/bin/alan-greeter"
  fi
fi

# 5. Record non-secret assembly metadata.
ASSEMBLY_ENV_BODY="$(cat <<EOF
# Managed by deploy/alan-os/assemble-alan-os.sh (ADR-0076)
ALAN_OS_SKU=${SKU}
ALAN_OS_ASSEMBLY_MODE=${MODE}
ALAN_OS_ARCH=${ARCH}
ALAN_OS_PAGESIZE=${PAGESIZE}
ALAN_OS_TPM2_POLICY=${TPM2_MODE}
ALAN_OS_DEFAULT_COMPOSITOR=${DEFAULT_COMPOSITOR}
ALAN_OS_AUTO_LOGIN_USER=${AUTO_LOGIN_USER}
ALAN_OS_ASAHI_PRESERVED=${ASAHI_PRESERVED}
EOF
)"
if [[ "$DRY_RUN" -eq 1 ]]; then
  printf '[dry-run] would write %s/etc/alan-os/assembly.env:\n%s\n' "${ROOT_DIR}" "$ASSEMBLY_ENV_BODY"
else
  install -d -m 0755 "${ROOT_DIR}/etc/alan-os"
  printf '%s\n' "$ASSEMBLY_ENV_BODY" >"${ROOT_DIR}/etc/alan-os/assembly.env"
  chmod 0644 "${ROOT_DIR}/etc/alan-os/assembly.env"
fi

# 6. Mode-specific state & credential boundary.
#    CRITICAL SECURITY INVARIANT: --mode image MUST NEVER bake a static secrets.key!
#    First-boot enrollment is enforced fail-closed by alan-os-enroll-creds.service
#    reading ALAN_OS_TPM2_POLICY from /etc/alan-os/assembly.env before runtime services start.
if [[ "$MODE" == "image" ]]; then
  export ALAN_OS_IMAGE_BUILD=1
  if [[ "$DRY_RUN" -eq 1 ]]; then
    printf '[dry-run] image mode (policy=%s): deferring /etc/alan-os/credential.env to first-boot alan-os-enroll-creds.service (zero baked keys)\n' "$TPM2_MODE"
  else
    rm -f "${ROOT_DIR}/etc/alan-os/credential.env"
    if [[ -e "${ROOT_DIR}/var/lib/alan/credentials/secrets.key" || -e "${ROOT_DIR}/etc/alan-os/secrets.key" ]]; then
      die "security invariant violated: static secrets.key detected inside --mode image root"
    fi
  fi
else
  # --mode host: create Host-private 0700 state dirs and run host credential enrollment.
  if [[ "$DRY_RUN" -eq 1 ]]; then
    printf '[dry-run] would create 0700 Host state dirs under %s/var/lib/alan\n' "${ROOT_DIR}"
  else
    install -d -m 0700 \
      "${ROOT_DIR}/var/lib/alan" \
      "${ROOT_DIR}/var/lib/alan/data" \
      "${ROOT_DIR}/var/lib/alan/config" \
      "${ROOT_DIR}/var/lib/alan/workspace" \
      "${ROOT_DIR}/var/lib/alan/credentials"
    if [[ -z "$ROOT_DIR" && "$(id -u)" -eq 0 ]]; then
      if ! id -u alan >/dev/null 2>&1; then
        useradd --system --home-dir /var/lib/alan --shell /sbin/nologin alan
      fi
      if getent group kvm >/dev/null 2>&1; then
        alan_groups="$(id -nG alan 2>/dev/null || true)"
        if ! grep -qw kvm <<<"$alan_groups"; then
          usermod -aG kvm alan
        fi
      fi
      chown -R alan:alan /var/lib/alan
    fi
  fi

  ENROLL_SCRIPT="${ROOTFS_DIR}/usr/libexec/alan-os/enroll-disk-and-creds.sh"
  if [[ "$DRY_RUN" -eq 0 && -x "${ROOT_DIR}/usr/libexec/alan-os/enroll-disk-and-creds.sh" ]]; then
    ENROLL_SCRIPT="${ROOT_DIR}/usr/libexec/alan-os/enroll-disk-and-creds.sh"
  fi
  ENROLL_ARGS=(--tpm2-mode "$TPM2_MODE")
  if [[ -n "$ROOT_DIR" ]]; then
    ENROLL_ARGS+=(--root "$ROOT_DIR")
  fi
  if [[ "$DRY_RUN" -eq 1 ]]; then
    ENROLL_ARGS+=(--dry-run)
  fi
  "$ENROLL_SCRIPT" "${ENROLL_ARGS[@]}"

  if [[ "$DRY_RUN" -eq 0 && -z "$ROOT_DIR" && -d /run/systemd/system ]] && command -v systemctl >/dev/null 2>&1; then
    systemctl daemon-reload || true
  fi
fi

printf 'AlanOS assembly complete (sku=%s, mode=%s, root=%s).\n' "$SKU" "$MODE" "${ROOT_DIR:-/}"

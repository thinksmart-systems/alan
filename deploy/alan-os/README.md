# AlanOS Distribution & Host Assembly (`ADR-0076`)

Single-source-of-truth deployment artifacts for **AlanOS Linux Edition** across
two immutable `fedora-bootc` SKUs (`alan-os-workstation` and `alan-os-desktop`)
and live Fedora Minimal / Apple Silicon M1 Pro Fedora Asahi Minimal hosts.

## Single-Source Layout

| Path | Role |
| --- | --- |
| `packages/workstation.txt` | Shared base RPM manifest (Btrfs, LUKS2/TPM2, `libkrun` + `libkrunfw`, KVM, `podman`, `bubblewrap`, NetworkManager, UPower, PipeWire/WirePlumber) |
| `packages/desktop.txt` | Desktop SKU overlay (`plymouth`, `plymouth-plugin-two-step`, `greetd`, `tuigreet`, `niri`, `alan-comp` runtime libs `libseat`/`libinput`/`libdrm`/`mesa-libgbm`/`mesa-libEGL`/`pixman`, `gtk4`, `wl-clipboard`, portals, `foot`) |
| `rootfs/usr/lib/bootc/kargs.d/10-alan-os-security.toml` | Immutable `bootc` kernel-args drop-in ensuring Landlock LSM (`lsm=landlock,lockdown,yama,integrity,selinux,bpf`) stays active across updates |
| `rootfs/usr/lib/bootc/kargs.d/20-alan-os-boot-splash.toml`, `etc/plymouth/plymouthd.conf`, `usr/share/plymouth/themes/alan-os/`, & `usr/lib/systemd/system/greetd.service.d/10-alan-os-plymouth.conf` | Flicker-free `#0c0e11` Plymouth boot splash (`quiet splash vt.global_cursor_default=0`), `two-step` dark theme, and `greetd` Plymouth handover drop-in (`plymouth deactivate` -> `alan-comp --plymouth-handover`) |
| `rootfs/etc/alan-os/storage-layout.toml` & `bootc-image-builder.toml` | Declarative Btrfs (`compress=zstd:1,noatime`, `@`/`@home`/`@var-lib-alan` shared superblock for `FICLONE`) + LUKS2 (`--recovery-key` + TPM2 PCR 7) substrate & image-builder blueprint |
| `rootfs/usr/lib/systemd/system/alan-os-enroll-creds.service` | First-boot oneshot unit running `enroll-disk-and-creds.sh` before `alan-workstation.service` / `display-manager.service` |
| `rootfs/usr/lib/systemd/system/alan-workstation.service` | Headless remote `alan host serve` service (`0700` dirs, fail-closed `Requires=alan-os-enroll-creds.service` + `EnvironmentFile=/etc/alan-os/credential.env`) |
| `rootfs/usr/lib/systemd/user/alan-sys-compositor.service` | Compositor fault-domain FileServer for `niri` sessions (`ConditionEnvironment=NIRI_SOCKET`; started explicitly by `niri/config.kdl` so `alan-comp`'s in-process `/srv/sys-*.sock` sockets are never clobbered) |
| `rootfs/usr/lib/systemd/user/alan-sys-host.service` | System-host fault-domain FileServer (`alan __fileserver-sys-host --privileged-shell`) |
| `rootfs/usr/lib/systemd/user/alan-host.service` | Independent canonical desktop `alan host serve` (supervises Workstreams separately from `alan-gui`; initializes `Host Store/workstation.toml`) |
| `rootfs/usr/lib/systemd/user/alan-gui.service` | Isolated desktop shell (`Restart=on-failure`, waits for `/mnt/sys/*` sockets via `wait-for-sysfs-ready.sh`, attaches non-owning to `alan-host.service`) |
| `rootfs/etc/greetd/config.toml`, `rootfs/usr/libexec/alan-os/{start-greeter.sh,start-session.sh,lock-session.sh}`, `rootfs/usr/lib/systemd/user/alan-lock.service`, `rootfs/etc/alan-os/{niri/config.kdl,alan-comp.toml}`, & `rootfs/usr/share/wayland-sessions/alan-os-{niri,comp}.desktop` | Unified `#0c0e11` `alan-comp --greeter` + `alan-greeter` login (`GREETD_SOCK`, isolated `greeter` UID, clean `tuigreet` fallback when absent), `flock`-guarded `ext-session-lock-v1` locker (`alan-lock.service`), and dual-session compositor launcher (`AlanOS (alan-comp)` / `AlanOS (niri)`) with Plymouth handover and zero socket clobbering |
| `rootfs/etc/alan-os/{workstation-defaults.toml,skel-workstation.toml}` | Reference `/mnt/workstation` policy + `/etc/skel/.local/share/Alan/Host Store/workstation.toml` structurally allowlisting `["Projects", "Documents", "Notes"]` (never `$HOME`) |
| `rootfs/usr/lib/tmpfiles.d/alan-os.conf` & `sysusers.d/alan-os.conf` | `0700` Host state directories and non-root `alan` system account (`m alan kvm` for `/dev/kvm`) |
| `rootfs/usr/libexec/alan-os/enroll-disk-and-creds.sh` | Fail-closed LUKS2 + TPM2 (`HardwareSealed`) vs No-TPM2 (`SessionEnvelope`) enrollment helper (supports optional `--unlock-key-file` for non-interactive provisioning) |
| `rootfs/usr/libexec/alan-os/init-workstation-config.sh` | Idempotent `0600` `Host Store/workstation.toml` initializer (`allowed_subpaths = ["Projects", "Documents", "Notes"]` desktop, `/var/lib/alan/workspace` workstation) |
| `rootfs/usr/libexec/alan-os/wait-for-sysfs-ready.sh` | Readiness poll for `sys-security.sock` + `sys-win.sock` before `alan-gui` probes `/mnt/sys/*` |
| `rootfs/usr/libexec/alan-os/with-credential-env.sh` & `etc/profile.d/alan-os-credentials.sh` | Safe non-`eval` credential env propagation into `niri`, `foot` terminals, and login shells (system `/etc/alan-os/credential.env` + per-user `~/.config/alan-os/credential.env`) |
| `assemble-alan-os.sh` | Idempotent assembler executed verbatim by `Containerfile` (`--mode image`) and live hosts (`--mode host`) |
| `Containerfile` | Multi-stage `fedora-bootc` image (`base` -> `alan-os-workstation` -> `alan-os-desktop`) |
| `verify-host.sh` | Read-only host, container-image, & staged-root verifier (`--json`, `--luks-device`, `--btrfs-probe-dir`, `--allow-no-tpm2`, `--check-16k-pages`) |
| `verify-bootc-update-rollback.sh` | Controlled atomic `bootc` A/B update (`switch`/`upgrade`) and `rollback` verifier (`--phase`, `--state-file`, `--dry-run`, `--json`) |

OS updates (`bootc`) remain strictly separated from Quartermaster (`q`)
capability packages and `.nshpkg` Live Apps.

## 1. Dual-SKU `fedora-bootc` Build, Switch & Rollback

Place prebuilt Linux `alan` (and `alan-gui` / `alan-comp` / `alan-greeter` for desktop) binaries
under `deploy/alan-os/bin/` (ignored by git) if bundling binaries into the
image, then build either target from the `deploy/alan-os` build context:

```bash
# Headless workstation SKU
podman build -f deploy/alan-os/Containerfile \
  --target alan-os-workstation \
  -t ghcr.io/thinksmart-systems/alan-os-workstation:latest \
  deploy/alan-os

# Desktop SKU (dual-session greetd: AlanOS (niri) + AlanOS (alan-comp) + alan-gui + /mnt/sys/*)
# Pass --build-arg ALAN_DEFAULT_COMPOSITOR=alan-comp to make alan-comp the initial default.
podman build -f deploy/alan-os/Containerfile \
  --target alan-os-desktop \
  -t ghcr.io/thinksmart-systems/alan-os-desktop:latest \
  deploy/alan-os
```

### Flicker-Free Boot, Unified Greeter (`alan-greeter`), Lock Screen & Dual-Session Switching

`alan-os-desktop` unifies the boot -> greeter -> desktop -> lock-screen visual
surface on `#0c0e11` while keeping both `AlanOS (alan-comp)` and `AlanOS (niri)`
available:

- **Flicker-free Plymouth boot**: `20-alan-os-boot-splash.toml` sets
  `quiet splash vt.global_cursor_default=0`, `plymouthd.conf` selects the
  minimal `#0c0e11` `two-step` `alan-os` theme, and
  `greetd.service.d/10-alan-os-plymouth.conf` (`Conflicts=plymouth-quit.service`,
  `ExecStartPre=-/usr/bin/plymouth deactivate`) keeps the splash frame visible
  until `alan-comp --plymouth-handover` presents its first DRM frame and calls
  `plymouth quit --retain-splash`.
- **Unified graphical greeter + `tuigreet` fallback**: `etc/greetd/config.toml`
  runs `/usr/libexec/alan-os/start-greeter.sh --default-compositor <niri|alan-comp>`
  under the unprivileged `greeter` user. When both `alan-comp` and `alan-greeter`
  are installed (`/usr/bin` -> `/usr/local/bin`), it launches
  `alan-comp --greeter --plymouth-handover -- alan-greeter --mode greeter --default-compositor <comp> --session-launcher /usr/libexec/alan-os/start-session.sh`
  (with a discreet `alan-comp` / `niri` session toggle). If either binary is
  absent, it cleanly falls back to `tuigreet --sessions /usr/share/wayland-sessions`.
- **Wayland `ext-session-lock-v1` locker**: `/usr/libexec/alan-os/lock-session.sh`
  (and `alan-lock.service`) guards single-instance execution via `flock` on
  `$XDG_RUNTIME_DIR/alan/lock.flock` and runs `alan-greeter --mode lock`,
  failing closed if `alan-greeter` is missing.
- **Optional single-user No-TPM2 LUKS2 single-password unlock (host-only)**:
  on a single-user No-TPM2 host where LUKS2 passphrase entry already unlocks
  the machine at early boot, operators may explicitly opt in during host
  assembly:
  ```bash
  sudo deploy/alan-os/assemble-alan-os.sh \
    --sku desktop --mode host --tpm2 disabled \
    --compositor alan-comp \
    --auto-login-user <user> --confirm-luks-single-user
  ```
  This emits `[initial_session]` in `/etc/greetd/config.toml` targeting
  `/usr/libexec/alan-os/start-session.sh <compositor>` while preserving
  `[default_session]` (`start-greeter.sh`) for subsequent logouts.
  `--auto-login-user` is strictly rejected in `--mode image`, without
  `--confirm-luks-single-user`, or for nonexistent / `root` / `greeter` users.
- **Zero socket clobbering across session switches**: `alan-sys-compositor.service`
  is gated on `ConditionEnvironment=NIRI_SOCKET` and is NOT globally enabled in
  `graphical-session.target.wants/` (nor pulled by `Wants=` from `alan-host.service`
  or `alan-gui.service`). On `AlanOS (alan-comp)` login, `start-session.sh alan-comp`
  stops any lingering `alan-sys-compositor.service`, unsets `NIRI_SOCKET` and
  `WAYLAND_DISPLAY` in `systemd --user`, ensures `0700` `$XDG_RUNTIME_DIR/alan/sys`,
  and supervises `/usr/bin/alan-comp --privileged-shell --plymouth-handover --config /etc/alan-os/alan-comp.toml`
  (falling back to `/usr/local/bin/alan-comp` for local dev builds, and failing
  closed with a clear message if `alan-comp` is not yet installed). Once
  `sys-win.sock`, `sys-security.sock`, and `alan-comp`'s Wayland socket bind,
  `start-session.sh` imports `WAYLAND_DISPLAY`, `XDG_CURRENT_DESKTOP`,
  `XDG_SESSION_TYPE`, `GDK_BACKEND`, and `ALAN_SYSFS_DIR` into `systemd --user`
  (and D-Bus activation when present) and starts `alan-sys-host.service`,
  `alan-host.service`, and `alan-gui.service` (never `alan-sys-compositor.service`).
  If `alan-comp` exits early, no user units are started and `start-session.sh`
  returns `alan-comp`'s exact exit code. `alan-sys-host.service`,
  `alan-host.service`, and `alan-gui.service` remain 100% identical across both
  compositors.
- **Bundling `alan-comp` & `alan-greeter`**: pass `--local-alan-comp-bin` /
  `--local-alan-greeter-bin` to `assemble-alan-os.sh` (or place executable
  binaries at `deploy/alan-os/bin/{alan-comp,alan-greeter}` before
  `podman build`) to install immutable `/usr/bin/{alan-comp,alan-greeter}`.

> **Security invariant:** `--mode image` never bakes a static `secrets.key` into
> container layers. On first boot, `alan-os-enroll-creds.service` runs
> `/usr/libexec/alan-os/enroll-disk-and-creds.sh` using `ALAN_OS_TPM2_POLICY`
> from `/etc/alan-os/assembly.env` before `alan-workstation.service` or
> `display-manager.service` starts; both `alan-workstation.service` and
> `alan-gui.service` require a non-optional `/etc/alan-os/credential.env` so
> failed enrollment refuses startup instead of falling back to plaintext
> `secrets.toml`.

Switch an existing `bootc` machine between SKUs, verify atomic A/B update &
rollback, or build an installable Btrfs disk image using
`bootc-image-builder.toml`:

```bash
# Dry-run the atomic switch plan without mutating host deployments:
sudo /usr/libexec/alan-os/verify-bootc-update-rollback.sh \
  --mode host \
  --target-image ghcr.io/thinksmart-systems/alan-os-desktop:latest \
  --dry-run --json

# Stage atomic switch, reboot, verify updated digest + host health, then test rollback:
sudo /usr/libexec/alan-os/verify-bootc-update-rollback.sh \
  --mode host --phase stage-switch \
  --target-image ghcr.io/thinksmart-systems/alan-os-desktop:latest \
  --state-file /var/tmp/alan-os-bootc-verify.env --json
sudo systemctl reboot

# After reboot onto target image:
sudo /usr/libexec/alan-os/verify-bootc-update-rollback.sh \
  --mode host --phase verify-updated \
  --state-file /var/tmp/alan-os-bootc-verify.env --expect-sku desktop --json

# Atomic A/B rollback to the previous deployment:
sudo /usr/libexec/alan-os/verify-bootc-update-rollback.sh \
  --mode host --phase stage-rollback \
  --state-file /var/tmp/alan-os-bootc-verify.env --skip-verify-host --json
sudo systemctl reboot

# After rollback reboot:
sudo /usr/libexec/alan-os/verify-bootc-update-rollback.sh \
  --mode host --phase verify-rolled-back \
  --state-file /var/tmp/alan-os-bootc-verify.env --json
```

### OS Substrate Layout (`storage-layout.toml` & `10-alan-os-security.toml`)

- **Btrfs CoW (`FICLONE`)**: single Btrfs volume mounted with
  `compress=zstd:1,noatime` and subvolumes `@` (`/`), `@home` (`/home`), and
  `@var-lib-alan` (`/var/lib/alan`) sharing one superblock so zero-copy
  `FICLONE` reflinks work across user projects and Workstream CoW staging.
- **KVM / `libkrun`**: `workstation.txt` installs both `libkrun` and
  `libkrunfw`; `sysusers.d/alan-os.conf` adds `m alan kvm` so the non-root
  `alan` service account can open `/dev/kvm`.
- **Landlock ABI v4+**: `usr/lib/bootc/kargs.d/10-alan-os-security.toml` keeps
  `lsm=landlock,lockdown,yama,integrity,selinux,bpf` active across updates.
- **LUKS2 + Recovery Keyslot**: `verify-host.sh --luks-device /dev/<part>`
  inspects real `cryptsetup luksDump` metadata for LUKS2 version, mandatory
  `systemd-recovery` token, and `systemd-tpm2` (PCR 7) posture.

## 2. Live Fedora Minimal & Apple Silicon M1 Pro (Fedora Asahi Minimal)

The exact same `assemble-alan-os.sh` script turns an existing Fedora Minimal or
Fedora Asahi Minimal (`aarch64`, 16K pages) installation into AlanOS without
duplicating unit files or package manifests:

```bash
# Apple Silicon M1 Pro (Fedora Asahi Minimal, No-TPM2 SessionEnvelope)
sudo deploy/alan-os/assemble-alan-os.sh \
  --sku desktop \
  --mode host \
  --tpm2 disabled \
  --local-alan-bin /path/to/alan \
  --local-alan-gui-bin /path/to/alan-gui
```

In `--mode host`, `assemble-alan-os.sh` detects Apple Silicon Asahi systems
(`asahi-*`, `/boot/efi/m1n1`, `/boot/dtb/apple`) and excludes
`kernel*,asahi-*,m1n1*,uboot-*,u-boot*` from `dnf` so the Asahi kernel and
bootloader stack remain untouched. Because system-wide
`/var/lib/alan/credentials/secrets.key` is `0600 alan:alan`, desktop users on
No-TPM2 hosts must also run the per-user enrollment command in Section 3
(`~/.config/alan-os/credential.env`) so `alan-gui.service` loads a UID-owned
`0600` envelope key instead of failing closed.

## 3. TPM2 vs No-TPM2 Enrollment Posture

Run `/usr/libexec/alan-os/enroll-disk-and-creds.sh` on the target host (pass
`--dry-run` first to inspect the plan without modifying LUKS slots or files):

### Hardware TPM2 Present (`HardwareSealed`)

```bash
sudo /usr/libexec/alan-os/enroll-disk-and-creds.sh \
  --tpm2-mode required \
  --luks-device /dev/nvme0n1p3
```

- Fails closed if `/dev/tpmrm0` is missing.
- Enrolls a mandatory LUKS2 `--recovery-key` slot followed by
  `--tpm2-device=auto --tpm2-pcrs=7`.
- Writes `/etc/alan-os/credential.env` with:
  - `ALAN_CREDENTIAL_BACKEND=systemd-creds`
  - `ALAN_SYSTEMD_CREDS_KEY_MODE=tpm2`
  - `ALAN_OS_TPM2_POSTURE=tpm2_hardware_sealed`
- Creates no static `secrets.key`.
- Confirm with `alan doctor --json`:
  `backend_id="systemd_creds"`, `trust_level="hardware_sealed"`.

### No-TPM2 Hardware (e.g. Apple Silicon M1 Pro / Asahi — `SessionEnvelope`)

```bash
# System-wide LUKS2 recovery slot + workstation host enrollment:
sudo /usr/libexec/alan-os/enroll-disk-and-creds.sh \
  --tpm2-mode disabled \
  --luks-device /dev/nvme0n1p5

# Per-user desktop session key (owned 0600 by your desktop UID; loaded via
# EnvironmentFile=-%E/alan-os/credential.env in alan-gui.service):
/usr/libexec/alan-os/enroll-disk-and-creds.sh \
  --tpm2-mode disabled \
  --credential-env "$HOME/.config/alan-os/credential.env" \
  --key-file "$HOME/.config/alan-os/secrets.key"
```

- Keeps the LUKS2 passphrase slot and enrolls a mandatory `--recovery-key` slot.
- Generates a host-local `0600` `>=32`-byte random key file (idempotently
  preserving an existing valid key on re-runs; never baked into container images).
- Writes `/etc/alan-os/credential.env` with:
  - `ALAN_CREDENTIAL_BACKEND=envelope`
  - `ALAN_CREDENTIAL_KEY_FILE=/var/lib/alan/credentials/secrets.key`
  - `ALAN_OS_TPM2_POSTURE=absent_session_envelope`
- **Never** fakes `HardwareSealed` and **never** falls back to shared
  `org.freedesktop.secrets`.
- Confirm with `alan doctor --json`:
  `backend_id="secrets_enc"`, `trust_level="session_envelope"`,
  `shared_with_same_uid_session=false`.

## 4. Verification & Optional 16K-Page M1 Pro Checklist

Run the read-only verifier after boot or assembly:

```bash
# Standard TPM2 workstation or desktop host (optionally with --luks-device)
sudo /usr/libexec/alan-os/verify-host.sh \
  --expect-sku desktop \
  --luks-device /dev/nvme0n1p3 \
  --json

# Apple Silicon M1 Pro / Fedora Asahi Minimal (No-TPM2 + 16K-page probes)
sudo /usr/libexec/alan-os/verify-host.sh \
  --expect-sku desktop \
  --allow-no-tpm2 \
  --check-16k-pages \
  --json
```

Optional M1 Pro real-hardware checklist:

1. **Page size**: confirm `pagesize_16k` reports `PASS` (`pagesize=16384`).
2. **GTK4 / `memfd` SHM**: confirm `gtk4_memfd_shm_16k` reports `PASS` and
   `alan-gui` renders without 4K-page SHM alignment errors.
3. **Isolated shell restart**: open `foot` under `niri`, run
   `systemctl --user restart alan-gui.service`, and verify `niri`, `foot`, and
   active Workstreams remain alive (`alan_gui_restart_survival` reports `PASS`).
4. **Truthful `libkrun` / KVM 16K posture**: inspect `libkrun_kvm_16k` — expect
   `PASS` only when 16K-host KVM + `libkrun` is verified live, `SKIP` on 4K
   hosts, or `UNSUPPORTED_16K_KVM` when falling back to rootless
   `podman`/`bubblewrap` arenas.
5. **Credential & `/mnt/workstation` boundaries**: confirm `alan doctor --json`
   reports `session_envelope` (never `hardware_sealed` or
   `shared_session_keyring`) and `${XDG_DATA_HOME:-$HOME/.local/share}/Alan/Host Store/workstation.toml`
   sets `allowed_subpaths = ["Projects", "Documents", "Notes"]` (never exposing
   full `$HOME` in `/mnt/workstation` or OS sandbox tool mounts).

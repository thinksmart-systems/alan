## 1. Security & Contracts (Step 1)

- [ ] 1.1 Refine exact `/mnt/sys/*` file-tree schemas and `apps/alan-gui/src/companion/platform_linux.rs` Rust trait signatures.
- [ ] 1.2 Ship cross-distro Linux Layer 1 Secret Guard exclusions, custom `XDG_*` / `$XDG_RUNTIME_DIR/alan` coverage, and `snap` discovery skip (tracked in `fix/linux-secret-guard`).
- [ ] 1.3 Introduce `CredentialBackend` trait with envelope-encrypted `secrets.enc` / `systemd-creds` support and explicit trust-level reporting.
- [ ] 1.4 Implement generic Wayland `platform_linux.rs` (fail-closed `secure_input`, `logind` revocation, `ext-data-control-v1`, `gtk4-layer-shell` click-through overlay) and cross-platform `CompanionTccStatus`.

## 2. Immutable Dual-SKU Base (Step 2)

- [ ] 2.1 Stand up `fedora-bootc` `Containerfile` producing `alan-os-workstation` (headless) and `alan-os-desktop` (`greetd` + `niri` + `alan-gui`).
- [ ] 2.2 Configure Btrfs (`FICLONE`), KVM/`libkrun`, Landlock ABI v4+, `LUKS2 + TPM2` enrollment with recovery slot, and allowlisted default `/mnt/workstation` roots.
- [ ] 2.3 Ship v1 `/mnt/sys/{win,audio,net,power,clipboard}` FileServers backed by `niri` IPC and standard Linux daemons; verify atomic update and rollback.

## 3. `alan-comp` MVP (Step 3)

- [ ] 3.1 Build standalone Smithay compositor crate (`alan-comp`) implementing DRM/KMS, `libinput`, `wlr-layer-shell-v1`, continuous horizontal tiling, and `/mnt/sys/win` parity.
- [ ] 3.2 Verify `alan-gui` swaps from `niri` to `alan-comp` with zero `/mnt/sys/win` contract changes and survives shell restarts without dropping client windows.

## 4. Compositor-Native Security & Renderer Eval (Step 4)

- [ ] 4.1 Implement compositor-enforced Privacy Shield (frame-composition redaction for marked surfaces and password/pin inputs), capture-exempt click-through overlay, physical-only HID idle, and per-seat virtual cursor.
- [ ] 4.2 Evaluate `nsh-platform-gpui` (`wgpu`) backend for `alan-gui` on `alan-comp` once `alan-comp` MVP is stable.

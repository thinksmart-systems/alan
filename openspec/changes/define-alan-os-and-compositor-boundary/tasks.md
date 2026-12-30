## 1. Security & Contracts (Step 1)

- [x] 1.1 Refine exact `/mnt/sys/*` file-tree schemas (8 domains, two fault-domain processes, hybrid `status`/`events`/`ctl` wire model) and `platform_linux` / `DesktopPlatform` Rust trait signatures (Slice 1).
- [x] 1.2 Ship cross-distro Linux Layer 1 Secret Guard exclusions, custom `XDG_*` / `$XDG_RUNTIME_DIR/alan` coverage, and `snap` discovery skip (merged in PR #1647).
- [x] 1.3 Land cross-platform `SecureInputState`, `HidIdleSample`/`HidIdleSource`, `CompanionPlatformKind`, platform-neutral `SystemRevocationEvent::detail()`, and `UnavailableDesktopPlatform` `Unverifiable` fail-closed fix (Slice 2, merged in PR #1651).
- [x] 1.4 Implement `apps/alan-gui/src/companion/platform_linux/` (`LinuxCompanionDriver`, pure-Rust `DirectWaylandDriver`, `LayerShellOverlay` via `zwlr-layer-shell-v1` + `memfd` SHM, and headless unit tests) (Slice 3).
- [x] 1.5 Introduce `CredentialBackend` trait with envelope-encrypted `secrets.enc` / `systemd-creds` support and explicit trust-level reporting.

## 2. Immutable Dual-SKU Base & `/mnt/sys/*` (Step 2)

- [x] 2.1 Ship shared `sysfs` `FileServer` crate + `alan-sys-compositor` (`niri` adapter for `/mnt/sys/{win,security,input,clipboard,display}`), `SysFsCompanionDriver`, and `LinuxSysFsDesktopPlatform` (Slice 4).
- [x] 2.2 Ship `alan-sys-host` (`/mnt/sys/{audio,net,power}`) and `fedora-bootc` dual-SKU `Containerfile` (`alan-os-workstation` headless + `alan-os-desktop` with `greetd` + `niri` + `alan-gui`) with shared Fedora Minimal / M1 Pro Fedora Asahi Minimal host assembly reuse, fail-closed No-TPM2 `SessionEnvelope` enrollment, and optional 16K-page verification (`verify-host.sh --check-16k-pages`) (Slice 5).
- [x] 2.3 Configure Btrfs (`FICLONE`), KVM/`libkrun`, Landlock ABI v4+, `LUKS2 + TPM2` enrollment with recovery slot, and allowlisted default `/mnt/workstation` roots; verify atomic update and rollback (Slice 6).

## 3. `alan-comp` MVP (Step 3)

- [ ] 3.1 Build standalone Smithay compositor crate (`alan-comp`) implementing DRM/KMS, `libinput`, `wlr-layer-shell-v1`, continuous horizontal tiling, and `/mnt/sys/{win,security,input,clipboard,display}` parity.
- [ ] 3.2 Verify `alan-gui` swaps from `niri` to `alan-comp` with zero `/mnt/sys/*` contract changes and survives shell restarts without dropping client windows.

## 4. Compositor-Native Security & Renderer Eval (Step 4)

- [ ] 4.1 Implement compositor-enforced Privacy Shield (frame-composition redaction for marked surfaces and password/pin inputs), capture-exempt native overlay, physical-only HID idle, and per-seat virtual cursor.
- [ ] 4.2 Evaluate `nsh-platform-gpui` (`wgpu`) backend for `alan-gui` on `alan-comp` once `alan-comp` MVP is stable.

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

- [ ] 3.1 Build standalone Smithay `0.7.1` compositor crate (`alan-comp`) implementing DRM/KMS, `libinput`, `wlr-layer-shell-v1`, Headless/Winit/DRM backends, built-in horizontal fallback strip, `/mnt/sys/{win,security,input,clipboard,display}` parity, and the Shell-only `0600` `SCM_RIGHTS` DMA-BUF/`wl_shm` Texture-in-Tile surface frame channel (`$XDG_RUNTIME_DIR/alan/sys/sys-surface-bridge.sock`) with input forwarding.
- [ ] 3.2 Implement `Board` `Target::ExternalWindow` Texture-in-Tile hosting (`nsh-platform-linux::NativeComponent` + `gdk::DmabufTextureBuilder`/`MemoryTexture`), verify `alan-gui` swaps from `niri` to `alan-comp` with zero `/mnt/sys/*` contract changes, and verify Shell restarts preserve open client windows (via `alan-comp`'s fallback strip and automatic tile re-attachment) and running Workstreams.
- [ ] 3.3 Implement flicker-free boot, greeter, and lock-screen continuity (`quiet splash vt.global_cursor_default=0`, `#0c0e11` `alan-os` Plymouth theme with `plymouth deactivate`/`--retain-splash`, `alan-comp --greeter` + `alan-greeter` over `GREETD_SOCK` under isolated `greeter` UID with discreet `niri` fallback toggle, shared `ext-session-lock-v1` lock UI setting `/mnt/sys/security/lock_state = locked`, and optional single-user No-TPM2 `greetd` `initial_session` handover).

## 4. Compositor-Native Security & Renderer Eval (Step 4)

- [ ] 4.1 Implement compositor-enforced Privacy Shield (frame-composition redaction for marked surfaces and password/pin inputs), Direct Scanout bypass for maximized/focused external windows, capture-exempt native overlay, physical-only HID idle, and per-seat virtual cursor.
- [ ] 4.2 Evaluate GPU/Direct-Scanout frame pacing and optional future renderer migration (noting `nsh-platform-gpui` is a GPUI Wayland client adapter that cannot own DRM/KMS directly) once Step 3 and 4.1 stabilize.

## Context

[ADR-0076](../../../docs/adr/0076-alan-os-distribution-and-compositor-boundary.md)
partitions AlanOS Linux Edition into four layers: immutable `fedora-bootc` OS
(Layer 0), pluggable Wayland compositor (`niri` → Smithay `alan-comp`, Layer 1),
`alan9` + `/mnt/sys/*` FileServers (Layer 2), and multi-process `alan-gui`
shell + standalone Wayland apps (Layer 3).

## Goals / Non-Goals

**Goals**
- Lock the ownership, trust, and failure boundaries for `/mnt/sys/*`,
  `CredentialBackend`, Linux Layer 1 Secret Guard, and the compositor/shell
  split, plus exact wire conventions and cross-platform Rust interfaces.
- Allow one `fedora-bootc` base repository to emit both `alan-os-workstation`
  (headless) and `alan-os-desktop` (`greetd` + compositor + `alan-gui`).
- Preserve zero contract change in `alan-gui` and `desktopfs` when swapping
  `niri` for `alan-comp`.

**Non-Goals**
- Do not embed a PTY, private GUI database, or LLM logic inside the compositor.
- Do not alter macOS, iOS, or ordinary POSIX/VT terminal contracts.
- Do not put API keys in shared `org.freedesktop.secrets` collections by
  default, because same-UID processes can enumerate or request unlocked items.
- Do not link C `gtk4-layer-shell` bindings inside `apps/alan-gui` (keep
  overlay rendering toolkit-agnostic across future renderer evaluations).
- Do not introduce a second competing desktop window manager fighting `Board`
  on AlanOS Desktop Edition ("no scroll-inside-scroll"), and do not expose the
  Shell-only surface frame channel into any Agent namespace.

## Decisions

1. **Single-owner layering (`/mnt/sys/*` vs `/mnt/desktop` & `/mnt/term`)**:
   `/mnt/sys/*` exclusively owns OS and compositor primitives (window topology,
   security attestation, hardware controls, raw seat clipboard). `/mnt/desktop`
   (`desktopfs`) and `/mnt/term` (`companion_term`) remain Agent-facing governed
   surfaces (allowlists, Yield gating, Takeover, `nsh-agent/0.3`) that consume
   `/mnt/sys/*` on Linux/AlanOS through `DesktopPlatform`.
2. **Per-domain mount granularity + two fault-domain processes**:
   Each subsystem publishes an independent `/srv/sys-<domain>` handle mounted at
   `/mnt/sys/<domain>` (unmounted domains do not exist in a Process namespace),
   packaged into two natural fault domains:
   - **Compositor domain** (`win`, `security`, `input`, `clipboard`, `display`
     outputs/DPMS + `logind` backlight): exported by `alan-sys-compositor`
     (`niri` IPC + Wayland) in Step 2 and natively by `alan-comp` in Steps 3–4.
   - **System-host domain** (`audio`, `net`, `power`): exported by
     `alan-sys-host` (PipeWire, NetworkManager, UPower, `logind`).
3. **Hybrid `aP` wire convention (aligned with `desktopfs` / `browserfs`)**:
   Every `/mnt/sys/<domain>` tree exposes `status` (read-only JSON with
   monotonic `generation` and RFC 3339 `updated_at`), `events` (offset-readable
   NDJSON stream carrying metadata only—never clipboard plaintext, secrets, or
   pixels), and `ctl` (write-only commit-on-clunk command verb or JSON payload,
   `16 KiB` cap, `:ro` rejected at `open` with `ErrorCode::NoAccess`). High-frequency
   read-only leaves (`security/secure_input`, `security/lock_state`,
   `input/idle_secs`, `clipboard/text`, `clipboard/primary`, `audio/volume`,
   `audio/muted`, `power/battery`, `display/outputs/<name>/brightness`) aid
   shell ergonomics. Violations map strictly to `alan_ap::ErrorCode`
   (`NotFound`, `NoAccess`, `SecretRedacted`, `BadRequest`, `Unsupported`, `Io`).
4. **Three-state `SecureInputState` & fail-closed Companion policy**:
   - Replace bare `bool` secure-input probes across `desktopfs::DesktopPlatform`
     and `apps/alan-gui::companion` with
     `SecureInputState { Inactive, Active, Unverifiable }`.
   - `UnavailableDesktopPlatform` and generic Wayland (`niri`) MUST report
     `Unverifiable` (never `Inactive`).
   - `blocks_sensitive_capture(allow_unverified_session_opt_in)` fails closed by
     default. Generic Wayland users may explicitly enable a non-persistent,
     per-session opt-in (cleared on lock, sleep, idle timeout, Takeover,
     toggle-off, or restart, with a persistent warning badge) while retaining
     mandatory `x-kde-passwordManagerHint` MIME filtering and sensitive window
     classification. `alan-comp` attests exact `Active` / `Inactive` via
     `zwp_text_input_v3` and enforces Privacy Shield during frame composition.
   - Pair `hid_idle_sample()` with `HidIdleSource { PhysicalHid, WaylandExtIdle, LogindHint }`
     and keep `SystemRevocationEvent::detail()` platform-neutral.
5. **`LinuxCompanionDriver` (`SysFs`-first + pure-Rust `DirectWaylandDriver`)**:
   `apps/alan-gui/src/companion/platform_linux/` isolates a `LinuxCompanionDriver`
   trait with two implementations:
   - `SysFsCompanionDriver` (preferred whenever `/mnt/sys/security/status` is
     mounted): pure `aP` over `/mnt/sys/{win,security,input,clipboard}`; drives
     `/mnt/sys/security/ctl` when `native_overlay_supported == true`
     (`alan-comp`) or delegates overlay rendering to pure-Rust
     `LayerShellOverlay` (`zwlr-layer-shell-v1` + `memfd` SHM empty input
     region) when `false` (`niri`).
   - `DirectWaylandDriver` (standalone Linux fallback): pure-Rust `zbus`
     (`systemd-logind`) + `wayland-client` / `wayland-protocols` /
     `wayland-protocols-wlr` (`ext-data-control-v1`, `ext-idle-notify-v1`,
     `ext-foreign-toplevel-list-v1`, `zwlr-layer-shell-v1`), zero C bindings.
6. **Envelope-encrypted `CredentialBackend` & defense-in-depth Linux Secret Guard**:
   - At rest: `LUKS2 + TPM2` (`systemd-cryptenroll --recovery-key` +
     `--tpm2-device=auto --tpm2-pcrs=7`) paired with
     `ALAN_CREDENTIAL_BACKEND=systemd-creds` +
     `ALAN_SYSTEMD_CREDS_KEY_MODE=tpm2` (`HardwareSealed`) when `/dev/tpmrm0`
     is present; fail closed whenever `--tpm2-mode required` is requested
     without TPM2.
   - No-TPM2 hardware (such as Apple Silicon M1 Pro running Fedora Asahi
     Minimal): keep the LUKS2 passphrase + mandatory `--recovery-key` slot,
     generate a host-local `0600` `>=32`-byte random key file at enrollment
     time (NEVER baked into container images), and configure
     `ALAN_CREDENTIAL_BACKEND=envelope` + `ALAN_CREDENTIAL_KEY_FILE=<path>` +
     `ALAN_OS_TPM2_POSTURE=absent_session_envelope` (`SessionEnvelope`),
     NEVER faking `HardwareSealed` and NEVER falling back to shared
     `org.freedesktop.secrets`.
   - Cross-distro Layer 1 Secret Guard (shipped in PR #1647) paired with
     structural multi-root allowlisting in `Host Store/workstation.toml`
     materialized by `/usr/libexec/alan-os/init-workstation-config.sh` and
     `/etc/skel`: desktop profiles set
     `allowed_subpaths = ["Projects", "Documents", "Notes"]` under `$HOME`
     (enforced in both `alan-hostfs` `HostDirPolicy::read_allowed_subpaths`
     and per-subtree OS sandbox `NativeToolMount` projection — never exposing
     raw `$HOME`), while headless workstation sets
     `path = "/var/lib/alan/workspace"`.
   - OS substrate configuration: `workstation.txt` bundles `libkrun` and
     `libkrunfw`, `sysusers.d/alan-os.conf` grants `m alan kvm`,
     `usr/lib/bootc/kargs.d/10-alan-os-security.toml` keeps Landlock active
     (`lsm=landlock,lockdown,yama,integrity,selinux,bpf`), and
     `storage-layout.toml` / `bootc-image-builder.toml` define single-volume
     Btrfs (`compress=zstd:1,noatime`, subvolumes `@`/`@home`/`@var-lib-alan`
     for cross-subvolume `FICLONE` reflinks, matched by `crates/os-host` Btrfs
     superblock detection in `clone.rs`) plus LUKS2 with mandatory
     `systemd-recovery` keyslot and TPM2 PCR 7 binding.
7. **Single-source assembly across `fedora-bootc` & Fedora Minimal / M1 Pro Asahi + 16K-page verification**:
   - `deploy/alan-os/assemble-alan-os.sh` consumes SSOT manifests
     (`packages/{workstation,desktop}.txt`) and `rootfs/` units verbatim in
     both `Containerfile` (`--mode image`) and live Fedora Minimal / Apple
     Silicon M1 Pro Fedora Asahi Minimal hosts (`--mode host`), preserving
     Asahi kernel and bootloader packages (`asahi-*`, `m1n1`, `u-boot`) and
     enforcing zero baked `secrets.key` in `--mode image` (with first-boot
     `alan-os-enroll-creds.service` gating startup fail-closed).
   - Desktop sessions run canonical `alan host serve` in an independent
     `alan-host.service` user unit and gate `alan-gui.service` on
     `wait-for-sysfs-ready.sh`, so restarting `alan-gui` preserves `niri`,
     open windows, and active Workstreams while avoiding startup-race fallback
     caching in `alan-gui`.
   - `deploy/alan-os/verify-host.sh` and
     `deploy/alan-os/verify-bootc-update-rollback.sh` (exercised live in
     `.github/workflows/alan-os-image.yml` on `ubuntu-24.04` KVM) verify dual-SKU
     `fedora-bootc` builds, `bootc container lint`, substrate drop-ins,
     multi-root `/mnt/workstation` allowlists, TPM2 vs No-TPM2 posture
     (`alan doctor --json`), real `cryptsetup luksDump` LUKS2 + recovery slot
     (`--luks-device`), `/mnt/sys/*` socket permissions (`0700`/`0600`), real
     Btrfs `FICLONE`, `/dev/kvm`, Landlock ABI v4+, live atomic `bootc switch`
     and `bootc rollback` digest transitions across QEMU KVM reboots, and
     optional 16K-page M1 Pro probes (`--check-16k-pages`: `PAGESIZE=16384`,
     GTK4/`memfd` SHM, `alan-gui.service` restart isolation, and truthful
     `libkrun`/KVM `PASS`/`SKIP`/`UNSUPPORTED_16K_KVM` reporting).
8. **Unified Single-`Board` UX via Texture-in-Tile + Hidden Resident Smithay (`alan-comp`)**:
   - **Single `Board` surface**: on AlanOS Desktop Edition, the full screen is
     Alan's single `Board` (`apps/alan-gui/src/desktop/layout.rs`) with no
     competing desktop WM fighting `Board`. External Wayland applications
     (`foot`, browsers, editors, `.nshpkg` Live Apps) appear directly as
     `Target::ExternalWindow(win_id)` tiles inside `Board`, sharing the exact
     same horizontal scroll strip, rounded corners (`TILE_RADIUS`), shadows,
     drag-to-resize, `open_from` pairing, and Overview as Agent, Diff,
     Namespace, and Memory tiles.
   - **Hidden resident Smithay daemon (`alan-comp`, Smithay `0.7.1`)**: runs as
     a separate resident display/security process (analogous to macOS
     `WindowServer`) owning DRM/KMS, `libinput`, Wayland client hosting
     (`wl_compositor`, `wl_shm`/`dmabuf`, `xdg_shell`, `wlr-layer-shell-v1`,
     `xdg-decoration`, `wl_data_device`/`ext-data-control-v1`,
     `ext-idle-notify-v1`, `zwp_text_input_v3`), Privacy Shield
     frame-composition redaction, top-layer `xdg_popup` anchoring, and Direct
     Scanout bypass when an external window is maximized or focused.
   - **Zero-copy Texture-in-Tile frame transport & input routing**: instead of
     cross-process transparent punch-through cutouts (which risk 1-frame scroll
     desync), `alan-comp` exports each external window's live GPU `DMA-BUF` fd
     via `SCM_RIGHTS` (imported zero-copy into GTK 4.14
     `gdk::DmabufTextureBuilder`) or `wl_shm` fallback (`gdk::MemoryTexture`)
     into `nsh-platform-linux::NativeComponent` over a dedicated Shell-only
     `0600` Unix socket (`$XDG_RUNTIME_DIR/alan/sys/sys-surface-bridge.sock`,
     NEVER mounted into any Agent namespace), and receives routed pointer,
     keyboard, scroll, and IME input back for the focused external tile. All
     Agent, CLI, and Shell control, metadata, events, and security posture stay
     on `/mnt/sys/*` (`alan-sysfs`), with no second general-purpose IPC
     protocol.
   - **Restart survival & zero NSH rewrite**: restarting or upgrading
     `alan-gui` never terminates open Wayland clients or `alan-host.service`
     Workstreams; during the restart gap, `alan-comp`'s built-in horizontal
     fallback strip (`apps/alan-comp/src/layout.rs`) keeps windows usable and
     hotkeys alive, and reconnecting `alan-gui` automatically re-attaches every
     surviving `Target::ExternalWindow(id)`. Reusing 100% of
     `nsh-platform-linux` (GTK 4.14, Pango, IME, accessibility, `Board`) avoids
     rewriting ~69k LOC of platform backend and keeps macOS single-window
     `Board` and AlanOS full-screen `Board` on one codebase.
   - **Renderer evaluation boundary**: `nsh-platform-gpui` is a GPUI Wayland
     client adapter (it cannot own DRM/KMS directly), so Step 4.2 evaluates
     GPU/Direct-Scanout frame pacing and optional future renderer migration
     only once Step 3 and Step 4.1 stabilize.
9. **Flicker-Free Boot, Greeter & Lock Screen Continuity**:
   - **Flicker-free handover**: pair `quiet splash vt.global_cursor_default=0`
     kernel arguments with a minimal `alan-os` Plymouth theme matching `Board`'s
     dark background (`#0c0e11`) and centered Alan mark, handing off via
     `plymouth deactivate` / `--retain-splash` until `alan-comp` presents its
     first frame so there is no black-screen modeset flicker.
   - **Unified Greeter & Lock UI (`greetd` + `alan-greeter` + `ext-session-lock-v1`)**:
     retain `greetd` as the minimal PAM/session backend, replace `tuigreet` in
     Steps 3–4 with `alan-comp --greeter` hosting a minimal NSH greeter surface
     (`alan-greeter` speaking `GREETD_SOCK` under the isolated `greeter` UID,
     zero GNOME/Qt dependencies, discreet `niri` fallback toggle), and reuse
     the exact same UI for desktop screen locking via Wayland
     `ext-session-lock-v1` (enforced by `alan-comp` across all outputs while
     setting `/mnt/sys/security/lock_state = locked`).
   - **No-TPM2 single-password unlock**: on single-user No-TPM2 hosts (e.g.
     Apple Silicon M1 Pro / Asahi), support optional LUKS2-unlock-to-session
     (`greetd` `initial_session`) so the user enters their strong disk
     passphrase once in the matching Alan Plymouth screen and transitions
     smoothly into `Board` (with `ext-session-lock-v1` locking on sleep/idle).

## Risks / Trade-offs

- **Compositor maintenance cost**: Smithay requires substantial multi-monitor,
  HDR, fractional-scaling, XWayland, IME, and GPU driver work; shipping Step 2
  on `niri` defers that risk until daily UX proves out.
- **Unverified generic-Wayland opt-in visibility**: the per-session opt-in MUST
  stay non-persistent and visually prominent so users never mistake generic
  Wayland for compositor-attested Privacy Shield.
- **Dual-backend parity drift**: shared contract tests against both
  `SysFsCompanionDriver` and `DirectWaylandDriver` (plus `MemoryDesktopPlatform`)
  are required to keep semantics aligned.

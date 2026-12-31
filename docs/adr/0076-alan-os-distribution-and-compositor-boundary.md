# ADR-0076 · AlanOS Linux Distribution and Compositor Boundary

Status: Proposed direction, 2026-12-28.
[OpenSpec proposal](../../openspec/changes/define-alan-os-and-compositor-boundary/proposal.md)
pending interface refinement and implementation evidence.

Amends (strictly scoped to the optional **AlanOS Linux Edition**):
[ADR-0054](0054-retire-desktop-client-prefer-terminal-hosts.md),
[ADR-0064](0064-file-tree-native-alan-gui-direction.md),
[ADR-0068](0068-personal-computing-and-composable-intelligence.md), and
[ADR-0073](0073-workstation-host-root-agent-and-reverse-terminal.md).
Does not alter macOS, standard-terminal-native primary surfaces, or the
[ADR-0068 delivery map](0068-personal-computing-and-composable-intelligence.md#delivery-map).

## Problem

Headless agent-box setups (such as `t3os` over Ubuntu Server) remove desktop
friction by abandoning isolation: passwordless `sudo`, disabled sleep, and a
rule not to sign into personal accounts. Alan takes the opposite premise—human
daily computing and autonomous Workstreams coexist inside explicit Plan 9
namespaces, OS sandboxes, Two-Layer Secret Guard, and Context Taint egress
gates.

Turning Alan's philosophy into a dedicated Linux operating system—with an
immutable OS base (Option 3) and eventually a custom Rust Wayland compositor
(Option 4)—exposes four concrete architectural gaps today:

1. **`alan-gui` is not a Wayland compositor**: `apps/alan-gui` links
   `nsh-platform-linux` (GTK 4.14+ / Pango / Wayland), a client toolkit that
   cannot own DRM/KMS, `libinput`, multi-monitor scaling, HDR, XWayland, or
   IME.
2. **Linux Companion platform bridge is missing**:
   `apps/alan-gui/src/companion/platform.rs` implements TCC preflight, secure
   input detection, HID idle, screen-lock revocation, selection reading, and
   the click-through presence overlay on macOS only; Linux returns
   `Unavailable`.
3. **Linux credential storage and Secret Guard lag macOS**: `SecretStore`
   currently writes `0o600` plaintext `secrets.toml` without hardware sealing
   or envelope encryption, while `sensitive_read_denylist_for_home()` excludes
   macOS `~/Library` wholesale without covering Linux browser profiles,
   keyrings, KWallet, messaging vaults, Flatpak/Snap data, or custom `XDG_*`
   roots.
4. **DE scope tension with ADR-0054 / ADR-0064**: existing ADRs forbid
   `alan-gui` from managing unrelated Host windows or embedding a PTY.

## Decision

Separate AlanOS into four strict layers so an immutable distribution ships
early with a pluggable compositor (`niri`) and swaps cleanly to a custom
Smithay compositor (`alan-comp`) without changing `alan9`, `/mnt/sys/*`, or
`alan-gui` contracts:

| Layer | Component | Owns | Must NOT Own |
| --- | --- | --- | --- |
| **0 · Immutable OS** | `fedora-bootc` dual-SKU (`alan-os-workstation`, `alan-os-desktop`) | Read-only `/`, atomic A/B updates and rollback, Btrfs (`FICLONE`), KVM + Landlock ABI v4+ + `userns`, `LUKS2 + TPM2` (`systemd-cryptenroll`), optional `systemd-homed` | Agent state, LLM profiles, or ambient root helpers |
| **1 · Compositor** | Pluggable Wayland compositor (`niri` first → hidden resident `alan-comp` on Smithay `0.7.1`) | DRM/KMS, `libinput`, outputs/scaling/HDR, Wayland client hosting (`wl_compositor`, `wl_shm`/`dmabuf`, `xdg_shell`, `wlr-layer-shell-v1`, `xdg-decoration`, `wl_data_device`/`ext-data-control-v1`, `ext-idle-notify-v1`, `zwp_text_input_v3`), top-layer `xdg_popup` anchoring, **Privacy Shield** frame-composition redaction, Direct Scanout bypass, built-in horizontal fallback strip (`apps/alan-comp/src/layout.rs`), Shell-only `0600` `SCM_RIGHTS` DMA-BUF/`wl_shm` surface frame channel (`$XDG_RUNTIME_DIR/alan/sys/sys-surface-bridge.sock`, never mounted into Agents), native top-layer Presence Overlay, per-seat virtual cursor/keyboard | Prompts, Tape, Workstreams, credentials, or LLM routing |
| **2 · `alan9` & System FileServers** | `alan9` Kernel, Service Manager, `q`, `/mnt/sys/*` | Namespaces, grants, Two-Layer Secret Guard, Context Taint, `ExecutionArena` (`libkrun`), `CredentialBackend`, and ordinary `kind = "fileserver"` system trees under `/mnt/sys/{win,security,input,audio,net,power,display,clipboard}` | Direct compositor rendering or private GUI state |
| **3 · Alan Shell & Apps** | `alan-gui` (separate process) + standalone Wayland apps | Unified full-screen `Board` (`apps/alan-gui/src/desktop/layout.rs`) with no second competing desktop WM; pure `aP` control over `/mnt/sys/*`; Agent / Diff / Namespace / Memory tiles plus `Target::ExternalWindow(win_id)` Texture-in-Tile external Wayland apps via `nsh-platform-linux::NativeComponent` (`gdk::DmabufTextureBuilder` / `MemoryTexture`); Dynamic Island, Dock, Quick Open, Quartermaster, Memory; independent terminals and vertical apps | Embedded PTY, private business database, or direct hardware/root access bypassing `aP` |

### Key architectural choices

1. **Unified single-`Board` UX via Texture-in-Tile + hidden resident Smithay (fault isolation preserved)**:
   - On AlanOS Desktop Edition, the full screen *is* Alan's single `Board`
     (`apps/alan-gui/src/desktop/layout.rs`), with no competing desktop window
     manager fighting `Board` ("no scroll-inside-scroll"). External Wayland
     applications (`foot`, browsers, editors, `.nshpkg` Live Apps) appear
     directly as `Target::ExternalWindow(win_id)` tiles inside `Board`, sharing
     the same horizontal scroll strip, rounded corners (`TILE_RADIUS`),
     shadows, drag-to-resize, `open_from` pairing, and Overview as Agent, Diff,
     Namespace, and Memory tiles.
   - Under the hood, `alan-comp` (Smithay `0.7.1`) runs as a separate, hidden
     resident display and security daemon (analogous to macOS `WindowServer`).
     Rather than cross-process transparent punch-through cutouts (which risk
     1-frame scroll desync), `alan-comp` exports each external window's live
     GPU `DMA-BUF` file descriptor over a dedicated Shell-only `0600` Unix
     socket (`$XDG_RUNTIME_DIR/alan/sys/sys-surface-bridge.sock`, **never**
     mounted into any Agent namespace) via `SCM_RIGHTS` into GTK 4.14
     `gdk::DmabufTextureBuilder` (or `wl_shm` fallback `gdk::MemoryTexture`)
     hosted by `nsh-platform-linux::NativeComponent`, and receives routed
     pointer, keyboard, scroll, and IME events back for the focused external
     tile. When an external window is maximized or focused, `alan-comp` can
     engage Direct Scanout bypass while keeping top-layer `xdg_popup` anchoring
     and Privacy Shield redaction compositor-owned.
   - **Fault isolation & zero NSH rewrite**: because `alan-comp` and `alan-gui`
     remain separate OS processes, restarting or upgrading the `Board` Shell
     never terminates terminals, browsers, or running `alan9` Workstreams
     (`alan-host.service`); during the restart gap, `alan-comp`'s built-in
     horizontal fallback strip (`apps/alan-comp/src/layout.rs`) keeps windows
     usable and hotkeys alive, and when `alan-gui` reconnects it automatically
     re-attaches every surviving `Target::ExternalWindow(id)` tile. This reuses
     100% of `nsh-platform-linux` (GTK 4.14, Pango, IME, accessibility, and
     `Board`) on one shared codebase across macOS and AlanOS instead of
     rewriting ~69k LOC of platform backend.
2. **System capabilities are ordinary `aP` FileServers**: all Agent, CLI, and
   Shell control, metadata, events, and security posture continue flowing
   through `/mnt/sys/{win,security,input,audio,net,power,display,clipboard}`
   (`alan-sysfs`), with no second general-purpose IPC protocol, under identical
   namespace, mount-grant, and revocation rules. Unmounted `/mnt/sys/*` entries
   do not exist in a Process namespace.
3. **Fail-closed Companion and Privacy Shield**:
   - Under generic Wayland (`niri`), `is_secure_input_active()` cannot inspect
     other clients' password fields and MUST fail closed (report `Unknown` /
     suppress sensitive capture) rather than silently returning `false`.
   - Under `alan-comp`, the compositor enforces **Privacy Shield** at frame
     composition time (omitting or redacting marked sensitive surfaces and
     `zwp_text_input_v3` password/pin windows from `ext-image-copy-capture-v1`
     and `/mnt/term/screen`), renders a click-through overlay excluded from
     capture, reports physical-only `libinput` HID idle, and provides a
     per-seat virtual cursor for Tier 2 actuation.
4. **Two-tier Linux credential defense & allowlisted `/mnt/workstation`**:
   - Define a pluggable `CredentialBackend` preserving `revoked` tombstones,
     atomic replacement, and `O_NOFOLLOW`: hardware-sealed envelope encryption
     (`secrets.enc`, unlocked per session via passphrase / FIDO2 /
     `systemd-creds` TPM2 and held in memory or scoped kernel keyring) as the
     AlanOS target, with explicit Secret Service (`oo7`) and `0o600`
     `secrets.toml` backends reporting their actual trust level.
   - Pair complete Linux Layer 1 Secret Guard exclusions (keyrings, KWallet,
     browser profiles, IM/mail stores, Flatpak/Snap, custom `XDG_*` roots, and
     `$XDG_RUNTIME_DIR/alan`) with **structural allowlisting** on AlanOS
     (`~/Projects`, `~/Documents`, `~/Notes` mounted by default instead of all
     of `$HOME`).
5. **Single `bootc` base, two SKUs**: one `Containerfile` repository builds
   both `alan-os-workstation` (headless, aligned with
   `add-cloud-linux-workstation-host`) and `alan-os-desktop` (`greetd` +
   compositor + `alan-gui` + `/mnt/sys/*`), separating OS updates (`bootc`
   signed images) from capability packages (`q` + `.nshpkg` + signed TUF).
6. **Flicker-free boot, unified greeter, and lock-screen continuity**:
   - **Flicker-free handover**: configure `quiet splash vt.global_cursor_default=0`
     kernel arguments and a minimal `alan-os` Plymouth theme matching `Board`'s
     dark background (`#0c0e11`) with a centered Alan mark; hand off via
     `plymouth deactivate` / `--retain-splash` until `alan-comp` presents its
     first frame (eliminating black-screen modeset flicker).
   - **Unified greeter and lock UI (`greetd` + `alan-greeter` + `ext-session-lock-v1`)**:
     keep `greetd` as the minimal PAM/session backend, replace `tuigreet` in
     Steps 3–4 with `alan-comp --greeter` hosting a minimal NSH greeter surface
     (`alan-greeter` speaking `GREETD_SOCK` under the isolated `greeter` UID,
     zero GNOME/Qt dependencies, discreet `niri` fallback toggle), and reuse
     the exact same UI for desktop screen locking via Wayland
     `ext-session-lock-v1` (enforced by `alan-comp` covering all outputs and
     setting `/mnt/sys/security/lock_state = locked`).
   - **No-TPM2 single-password unlock**: on single-user No-TPM2 hosts (such as
     Apple Silicon M1 Pro / Fedora Asahi Minimal), support optional
     LUKS2-unlock-to-session (`greetd` `initial_session`) so the user enters
     their strong disk passphrase once in the matching Alan Plymouth screen and
     transitions smoothly into `Board`, with `ext-session-lock-v1` locking on
     sleep and idle.

## Scoped Amendment & Preserved Non-Goals

- **Relaxed (AlanOS Desktop Edition only)**: `alan-gui` may list, focus, and
  arrange external Wayland windows strictly as a client of `/mnt/sys/win`,
  while window lifecycle, pixels, and security invariants remain owned by the
  compositor.
- **Preserved**: no embedded PTY terminal emulator, no private GUI business
  database, no ambient God Root or bypass outside `aP`, no mandatory dependency
  on AlanOS for macOS or ordinary POSIX/VT terminal users, and no deferral of
  ADR-0068 daily-use qualification in favor of compositor work.

## Rollout Sequence

1. **Contracts & cross-platform security**: land this ADR and OpenSpec
   proposal, Linux Layer 1 Secret Guard + `SKIPPED_DISCOVERY_DIRS`,
   `CredentialBackend`, and generic Wayland `platform_linux.rs` after
   refining `/mnt/sys/*` and Rust trait details.
2. **Immutable dual-SKU base (`niri`)**: stand up `fedora-bootc` images
   (`alan-os-workstation` and `alan-os-desktop`) with Btrfs, KVM/`libkrun`,
   `LUKS2 + TPM2`, and v1 `/mnt/sys/*` FileServers.
3. **`alan-comp` drop-in MVP & Texture-in-Tile `Board` hosting**: implement the
   hidden resident Smithay `0.7.1` compositor (`alan-comp`) covering DRM/KMS,
   `libinput`, `wlr-layer-shell-v1`, Headless/Winit/DRM backends, built-in
   horizontal restart fallback strip, `/mnt/sys/*` parity, and the Shell-only
   `0600` `SCM_RIGHTS` DMA-BUF/`wl_shm` surface frame channel + input
   forwarding; wire `Target::ExternalWindow` tiles into `Board` via
   `nsh-platform-linux::NativeComponent` so `alan-gui` swaps from `niri` to
   `alan-comp` with zero `/mnt/sys/*` contract changes and survives Shell
   restarts.
4. **Compositor-native security & frame-pacing eval**: add Privacy Shield
   frame-composition redaction, Direct Scanout bypass for maximized/focused
   external windows, native overlay, per-seat virtual cursor, exact
   `secure_input`, and evaluate GPU/Direct-Scanout frame pacing plus optional
   future renderer migration (noting `nsh-platform-gpui` is a GPUI Wayland
   client adapter that cannot own DRM/KMS directly) once Step 3 and 4.1
   stabilize.

## Related Decisions

- [ADR-0054 · Retire terminal-host desktop, prefer standard terminals](0054-retire-desktop-client-prefer-terminal-hosts.md)
- [ADR-0064 · File-tree-native Alan GUI direction](0064-file-tree-native-alan-gui-direction.md)
- [ADR-0067 · Plan 9 FileServers, Execution Arenas, and `nsh` Live Apps](0067-plan9-fileserver-containers-and-nsh-live-apps.md)
- [ADR-0068 · Personal computing and composable intelligence](0068-personal-computing-and-composable-intelligence.md)
- [ADR-0073 · Workstation Host, Root Agent, and reverse terminal](0073-workstation-host-root-agent-and-reverse-terminal.md)
- [ADR-0074 · Unified Quartermaster package model and signed distribution](0074-unified-quartermaster-package-model-app-and-signed-distribution.md)

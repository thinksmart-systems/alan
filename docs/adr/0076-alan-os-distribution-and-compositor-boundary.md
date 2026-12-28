# ADR-0076 · AlanOS Linux Distribution and Compositor Boundary

Status: Proposed direction, 2026-12-28.
[OpenSpec proposal](../../openspec/changes/define-alan-os-and-compositor-boundary/proposal.md)
pending interface refinement and implementation evidence.

Amends (strictly scoped to the optional **AlanOS Linux Edition**):
[ADR-0054](0054-retire-desktop-client-prefer-terminal-hosts.md),
[ADR-0064](0064-file-tree-native-alan-gui-direction.md),
[ADR-0068](0068-personal-computing-and-composable-intelligence.md), and
[ADR-0073](0073-workstation-host-personal-root-and-reverse-terminal.md).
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
| **1 · Compositor** | Pluggable Wayland compositor (`niri` first → `alan-comp` on Smithay) | DRM/KMS, `libinput`, outputs/scaling/HDR, XWayland, IME, `wlr-layer-shell-v1`, `ext-image-copy-capture-v1`, **Privacy Shield**, native top-layer Presence Overlay, per-seat virtual cursor/keyboard | Prompts, Tape, Workstreams, credentials, or LLM routing |
| **2 · `alan9` & System FileServers** | `alan9` Kernel, Service Manager, `q`, `/mnt/sys/*` | Namespaces, grants, Two-Layer Secret Guard, Context Taint, `ExecutionArena` (`libkrun`), `CredentialBackend`, and ordinary `kind = "fileserver"` system trees under `/mnt/sys/{win,security,input,audio,net,power,display,clipboard}` | Direct compositor rendering or private GUI state |
| **3 · Alan Shell & Apps** | `alan-gui` (separate process) + standalone Wayland apps | Pure `aP` desktop shell via `wlr-layer-shell-v1` and `/mnt/sys/win`; Agent tiles, Dynamic Island, Dock, Quick Open, Quartermaster, Memory; independent terminals and vertical apps | Embedded PTY, private business database, or direct hardware/root access bypassing `aP` |

### Key architectural choices

1. **Multi-process compositor and shell**: `alan-comp` and `alan-gui` always
   run as separate processes. A crash, restart, or `nsh` backend switch
   (`nsh-platform-linux` GTK 4 → optional `nsh-platform-gpui` / `wgpu`) in
   `alan-gui` never terminates terminals, browsers, or active Workstreams.
2. **System capabilities are ordinary `aP` FileServers**: hardware and window
   controls project through `/mnt/sys/{win,security,input,audio,net,power,display,clipboard}`
   so humans, CLI tools, and explicitly granted Agents share one tree under
   identical namespace, mount-grant, and revocation rules. Unmounted
   `/mnt/sys/*` entries do not exist in a Process namespace.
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
3. **`alan-comp` drop-in MVP**: implement Smithay compositor covering DRM/KMS,
   `libinput`, `wlr-layer-shell-v1`, continuous horizontal tiling, and
   `/mnt/sys/win` parity so `alan-gui` switches with zero contract changes.
4. **Compositor-native security & renderer eval**: add Privacy Shield,
   native overlay, per-seat virtual cursor, exact `secure_input`, and
   evaluate `nsh-platform-gpui` (`wgpu`) backend.

## Related Decisions

- [ADR-0054 · Retire terminal-host desktop, prefer standard terminals](0054-retire-desktop-client-prefer-terminal-hosts.md)
- [ADR-0064 · File-tree-native Alan GUI direction](0064-file-tree-native-alan-gui-direction.md)
- [ADR-0067 · Plan 9 FileServers, Execution Arenas, and `nsh` Live Apps](0067-plan9-fileserver-containers-and-nsh-live-apps.md)
- [ADR-0068 · Personal computing and composable intelligence](0068-personal-computing-and-composable-intelligence.md)
- [ADR-0073 · Workstation Host, Personal Root, and reverse terminal](0073-workstation-host-personal-root-and-reverse-terminal.md)
- [ADR-0074 · Unified Quartermaster package model and signed distribution](0074-unified-quartermaster-package-model-app-and-signed-distribution.md)

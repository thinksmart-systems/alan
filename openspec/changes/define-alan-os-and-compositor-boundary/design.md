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
  split before writing Wayland or `bootc` implementation code.
- Allow one `fedora-bootc` base repository to emit both `alan-os-workstation`
  (headless) and `alan-os-desktop` (`greetd` + compositor + `alan-gui`).
- Preserve zero contract change in `alan-gui` when swapping `niri` for
  `alan-comp`.

**Non-Goals**
- Do not specify exact wire layouts of every `/mnt/sys/*` file yet (refined in
  the follow-up interface design pass).
- Do not embed a PTY, private GUI database, or LLM logic inside the compositor.
- Do not alter macOS, iOS, or ordinary POSIX/VT terminal contracts.
- Do not put API keys in shared `org.freedesktop.secrets` collections by
  default, because same-UID processes can enumerate or request unlocked items.

## Decisions

1. **Multi-process compositor vs. shell**: `alan-comp` owns DRM/KMS,
   `libinput`, XWayland, IME, `wlr-layer-shell-v1`, `ext-image-copy-capture-v1`,
   Privacy Shield, and virtual seats. `alan-gui` attaches as a separate client
   over `wlr-layer-shell-v1` and `/mnt/sys/win`. Shell restarts never kill
   user windows or running Workstreams.
2. **Ordinary `aP` FileServers for OS controls**: `/mnt/sys/win`, `security`,
   `input`, `audio`, `net`, `power`, `display`, and `clipboard` register via
   existing `kind = "fileserver"` mechanisms. Authorization relies solely on
   per-Process mounts and revocable leases—never ambient DBus shortcuts.
3. **Fail-closed Companion semantics on Linux**:
   - Generic Wayland cannot safely observe another client's password field, so
     `is_secure_input_active()` reports unknown/restricted and suppresses
     sensitive capture unless a trusted compositor attests state.
   - `alan-comp` tracks `zwp_text_input_v3` password/pin state and sensitive
     surface markers, enforces Privacy Shield inside frame composition, and
     excludes the presence overlay from capture outputs.
4. **Envelope-encrypted `CredentialBackend`**:
   - At rest: `LUKS2 + TPM2` (`systemd-cryptenroll --tpm2-pcrs=7` with
     recovery slot) protects the disk on AlanOS.
   - Runtime: `secrets.enc` envelope encryption unlocked per session (passphrase,
     FIDO2, or `systemd-creds` TPM2) keeps plaintext keys confined to Host
     memory or scoped kernel keyrings. `SecretService` (`oo7`) and `0o600`
     `secrets.toml` remain explicit lower-trust backends that report their
     actual protection level.
5. **Defense in depth for Linux home directories**:
   - Cross-distro: explicit Layer 1 denylist covering keyrings, browsers,
     mail/IM, Flatpak/Snap, custom `XDG_*` roots, and `$XDG_RUNTIME_DIR/alan`.
   - AlanOS default: `/mnt/workstation` allowlists `~/Projects`, `~/Documents`,
     and `~/Notes` rather than mounting all of `$HOME`; widening to `$HOME`
     retains the full Layer 1 denylist.

## Risks / Trade-offs

- **Compositor maintenance cost**: Smithay requires substantial multi-monitor,
  HDR, fractional-scaling, XWayland, IME, and GPU driver work; shipping Step 2
  on `niri` defers that risk until daily UX proves out.
- **Unlisted third-party secret paths on generic Linux**: any denylist drifts
  over time; AlanOS structural allowlisting eliminates that class of exposure
  by default.
- **Dual-backend parity drift**: keeping generic Wayland (`niri`) and
  `alan-comp` behind shared contract tests is required to prevent silent
  capability mismatches.

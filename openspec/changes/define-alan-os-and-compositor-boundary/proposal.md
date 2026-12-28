# Define AlanOS Linux Distribution and Compositor Boundary

## Why

Alan's personal-computing model (namespaces, OS sandboxing, Two-Layer Secret
Guard, Context Taint, and HITE) is well suited to a dedicated Linux OS and
eventual Rust Wayland compositor (`alan-comp`), but four gaps currently block
that path: `alan-gui` is a GTK 4 client rather than a compositor, Linux
Companion hooks return `Unavailable`, Linux credential storage and Layer 1
Secret Guard lag macOS, and ADR-0054 / ADR-0064 leave DE window-management
ownership undefined.

## What Changes

Establish the architectural contract for **AlanOS Linux Edition** per
[ADR-0076](../../../docs/adr/0076-alan-os-distribution-and-compositor-boundary.md)
by specifying:

- **`/mnt/sys/*` system FileServer boundary**: window, security, input, audio,
  net, power, display, and clipboard control surfaces exposed as ordinary
  `kind = "fileserver"` `aP` trees under explicit mount grants.
- **Compositor / Shell separation & Privacy Shield**: multi-process boundary
  between a pluggable Wayland compositor (`niri` first, `alan-comp` on Smithay
  later) and `alan-gui`, including fail-closed `secure_input`, compositor-side
  capture redaction, click-through overlay, and per-seat virtual cursor.
- **`CredentialBackend` contract**: pluggable Host credential backend adding
  hardware-sealed envelope encryption (`secrets.enc` via passphrase / FIDO2 /
  `systemd-creds` TPM2) while retaining existing `revoked` tombstone, atomic
  write, and `O_NOFOLLOW` guarantees.
- **Linux Layer 1 Secret Guard & AlanOS structural allowlisting**: cross-distro
  exclusions covering keyrings, KWallet, browser profiles, IM/mail vaults,
  Flatpak/Snap, custom `XDG_*` roots, and `$XDG_RUNTIME_DIR/alan`, plus
  allowlisted default `/mnt/workstation` roots on AlanOS images.

## Capabilities

### New Capabilities

- `alan-os-system-boundary` — [immutable dual-SKU base, `/mnt/sys/*`, compositor separation, Privacy Shield, and `CredentialBackend`](specs/alan-os-system-boundary/spec.md).

### Modified Capabilities

- `os-boundary-security` — [Linux Layer 1 Secret Guard and XDG runtime exclusion requirements](specs/os-boundary-security/spec.md).

## Impact

- Proposal and contract definition only; no runtime crate, `Cargo.toml`, or
  Wayland dependency changes land in this PR.
- The immediate Linux Layer 1 Secret Guard + `SKIPPED_DISCOVERY_DIRS` patch
  ships in a separate scoped code PR (`fix/linux-secret-guard`).
- Exact `/mnt/sys/*` file schemas and `apps/alan-gui/src/companion/platform_linux.rs`
  Rust trait signatures are refined next after these docs and security patch
  land.
- Adds no blocking phase to the ADR-0068 product-readiness or daily-use
  qualification gates.

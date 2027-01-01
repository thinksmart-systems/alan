## Why

A directory metadata request currently enumerates every child. That cost grows
with the directory and can recur on every search. A grant also has several
consumers with different lifetimes. The user needs to know which exports,
edits and commands are still authorized when a grant ends.

## What Changes

- Define zero-length Host directory metadata and bounded, error-preserving reads.
- Bind outward projection to the authorized root and its revocable lifetime.
- **Breaking** Explicit NFS requests fail when the Host cannot verify access.
  Existing aP attachment remains available without NFS.
- Distinguish a saved grant update from revocation of active use.
- Coordinate regular-file edits under the existing exclusive writer contract.

## Capabilities

### Modified Capabilities

- `host-directory-mounts` defines metadata, exports and publication.
- `host-mount-service` defines live and saved revocation outcomes.
- `external-control-plane` defines optional NFS availability and shutdown.

## Impact

Tracks #1828–#1830, #1833, #1837 and #1838 under #1824. Existing Seatbelt
requirements apply without a new command policy. Search follows the contract delivered
by `evolve-alan-development` (#1825, #1831, #1853). Non-committing fid release belongs
to `harden-ap-file-lifetimes`.

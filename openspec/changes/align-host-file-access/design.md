## Context

Host Mount Service owns grants. The Host adapter builds a guarded export for
the declared root. HostDirFs handles filesystem operations. A directory can
be large or change during use. Shell, SDK, native and remote consumers must
agree on what metadata actually promises.

## Decisions

- Compare resolved root identity under the existing policy for local and
  reverse exports, native cwd and JIT requests. A display path conveys no
  authority. Preserve private Store access outside the export path.
- Derive Qids from the same identity and revision inputs. Enumerate only on
  read. Keep paging state scoped to an open directory and its grant. A global
  listing cache could expose stale grants and would need invalidation.
- Separate blocking IO from shared fid bookkeeping. Reserve the operation,
  validate the same live owner at publication and serialize that decision
  with revocation. Never hold a table lock through a file sync or enumeration.
- Acquire a regular-file writer before reading the expected text through a
  separate observed read. Abandon an incomplete edit with Discard. Validate
  identity and expected content before replacement. This detects observable
  external conflicts without promising atomic compare-and-swap against other
  programs. Device commands and immediate writes have separate semantics.
- Associate running work with the grant actually used. Cut off admission
  before cancelling derived users. Keep failed cleanup visible to the caller.

## Read-only NFS projection

Use the existing local aP peer check on a private Unix stream. macOS
`mount_nfs` accepts absolute paths for both `port` and `mountport` with
`proto=ticotsord`. Use one generated 0600 socket under a private directory,
never TCP or RPC credentials alone for identity. Require a private mount parent.
Accept only an OS-confirmed owner or Darwin kernel peer (PID 0 and UID 0).
The kernel negotiates MOUNT as UID 0. Namespace calls require the owner UID.
If peer verification or local mounting fails, report the projection unavailable.

The invoking Host, RPC, MCP or namespace client owns its live mount handle.
Before each unmount match the read-only kernel mount, owner, target and unique
source. Remove only an empty directory created by that handle with unchanged
device and inode. Discard the startup PID sweep. Old markers and paths confer
no cleanup authority.

Drain finished requests throughout each connection. Keep partial record reads
intact while writing replies and cancel outstanding work on shutdown. Return
a read error for expired deadlines, premature EOF and over-budget snapshots.
Read zero-length dynamic regular files through EOF, never probe a directory
or open a clone during metadata lookup. Release each fid even on cancellation.

## Risks and migration

Directory size consumers must use kind and read to EOF. Keep dynamic regular
file handling separate. A local bridge without verified access must report
unavailability. Existing successful effects survive revocation. A partially
confirmed revoke must be safe to repeat. Ship independent existing-contract
fixes before edits requiring the new aP release operation.

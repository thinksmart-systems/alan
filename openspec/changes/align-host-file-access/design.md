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

## Risks and migration

Directory size consumers must use kind and read to EOF. Keep dynamic regular
file handling separate. A local bridge without verified access must report
unavailability. Existing successful effects survive revocation. A partially
confirmed revoke must be safe to repeat. Ship independent existing-contract
fixes before edits requiring the new aP release operation.

## Evidence

- [Selection](https://github.com/thinksmart-systems/alan/blob/6d99ed73dc5f027c31ab8a5b8faa2426b103c4c6/apps/alan-gui/src/desktop/namespace.rs#L736-L749) reaches
  [an ignored argument](https://github.com/thinksmart-systems/alan/blob/6d99ed73dc5f027c31ab8a5b8faa2426b103c4c6/apps/alan-gui/src/desktop/namespace.rs#L310-L330).
  [Saved slots](https://github.com/thinksmart-systems/alan/blob/6d99ed73dc5f027c31ab8a5b8faa2426b103c4c6/apps/alan-gui/src/session_restore.rs#L548-L564) already
  report that this Host cannot continue them.
- [History scope](https://github.com/thinksmart-systems/alan/blob/6d99ed73dc5f027c31ab8a5b8faa2426b103c4c6/crates/service-manager/src/agent_runtime/history_discovery/runtime_binding.rs#L140-L177)
  comes from the primary Root. [Session launch](https://github.com/thinksmart-systems/alan/blob/6d99ed73dc5f027c31ab8a5b8faa2426b103c4c6/crates/service-manager/src/agent_runtime/sessions.rs#L101-L132)
  deliberately clears inherited recovery. [Project mounts](https://github.com/thinksmart-systems/alan/blob/6d99ed73dc5f027c31ab8a5b8faa2426b103c4c6/crates/os-host/src/local/sessions.rs#L171-L257)
  are currently installed after opening. A UI-only argument change cannot
  establish the intended project or an independent recovery receipt.

## Two deliverable slices

**Containment.** For a verified live owner, focus it. Otherwise preserve
history preview and any draft. If scoped recovery is unavailable, say why
and offer an explicitly separate fresh start. Never reinterpret a failed
continuation as consent to start fresh.

**Independent continuation.** First prove with two scoped project sessions
that a durable recording and authorized catalog entry can be associated with
each intended project independently of Root. If that proof is missing, add
it at the recording and history owners before enabling recovery. Do not infer
bindings for old unscoped records from titles or directory strings.

1. Use a distinct tagged local Host operation for explicit scoped resume.
   An older Host must reject it before launch. A new optional field on
   [open_session](https://github.com/thinksmart-systems/alan/blob/6d99ed73dc5f027c31ab8a5b8faa2426b103c4c6/crates/os-host/src/local/sessions.rs#L25-L49)
   alone risks being silently ignored. Leave ordinary opens and child creation
   unchanged. Bind intent to the observed boot, source and current project
   authority. No client-supplied rollout filenames.
2. Reserve the target PID without admitting work. Arrange for the actual
   authorized project projection to be bound before Machine recovery, moving
   the required mount step into the scoped launch path. Revalidate grants,
   source identity, scope, ownership and any named Workstream lease at
   admission. Refuse ephemeral, active, changed or ambiguous sources.
3. Reuse the authorized history resolver and Agent Machine recovery. Preserve
   consumed budget, pending work and unresolved effects. Rebuild in a fresh
   recording, paused or idle. Keep inherited resume flags cleared, use only
   this validated selection and leave the primary Root pointer untouched.
   Release provisional mounts and Process on failed setup.
4. Expose the direct source and new recording on the intended Process over
   authorized aP after readiness. Check boot, PID, scope, source and distinct
   destination together. The [Root-only field](../../../specs/agent-runtime-ui-file-surfaces/spec.md#L97-L105)
   stays Root-only. For lost replies look up the original request in the same
   boot, never open a second Process automatically. If unprovable, show
   unconfirmed and refresh ownership. Invalidate live handles on reboot.
5. Restore local presentation separately. Reattach live owners or offer
   explicit continuation of saved durable slots. Keep drafts local and unsent.
   A switch of shared Root remains a separate confirmed action.

On mixed versions, fall back to preview and explicit fresh start. No new
daemon, second Host, shared chat database or automatic approval.

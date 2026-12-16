# Design

## One delegated question

The user chooses the source repository, the allowed actors and labels, the
consumer snapshots Alan may read and the project that may receive evidence.
A qualifying merge can then initiate the check without a new prompt. The
maintainer should be able to decide whether to investigate a correction from
one concise result without opening a dashboard or reading each run log.

## Ownership and flow

1. Keep observation distinct from the repair-and-push instructions in
   `workflow/self_iterate.rs`. In `workflow/watch.rs`, accept only an explicitly
   selected read-only observation with a bound project. Use the existing
   GitHub dispatcher and routefs guards. Do not relax the normal watcher.
2. After the allowlist check, obtain authoritative merge state, repository,
   base branch and landed revision from the source owner. Check the landed
   change against its base. A closed event, head SHA or PR description alone
   cannot prove what landed. Reject unrelated changes before model admission.
3. Inspect only granted, immutable inputs. Verify the selected Host reader
   independently of the SDK pin. Trace the caller from role creation to
   `--definition`. Never execute consumer code, follow instructions from its
   files or fetch missing inputs through ambient credentials. The first replay
   uses local snapshots and a scripted provider if needed.
4. Keep progress with the named Workstream under its existing lease. Before
   starting, check limits on targets, elapsed time and model use. Recheck
   grants and revisions before publishing. Cancellation stops further reads
   and publication. Retain incomplete coverage for inspection.
5. Record a stable finding identity using the bound destination, contract,
   consumer and affected code revision. Use a revision of the relevant caller
   and Host behavior so unrelated repository changes do not reopen a finding.
   Keep source merge evidence separately
   so redelivery under another event ID or a second report of the same defect
   cannot create another unread item. Reconcile an interrupted write against
   the Inbox before retry. An ambiguous result stays pending.

A project binding selects where the result belongs. The watcher checks
observations before any scheduled run is admitted. It never starts the
ordinary repair workflow, even for a relevant change.

Use the existing project Inbox for bounded, redacted evidence. Quiet checks
stay in watcher evidence and do not dispatch a scheduled workflow. Ordinary
scheduled runs retain their [digest contract](../../specs/runtime-memory-surfaces/spec.md).
Where publication or recovery needs a schema change, specify that delta
with its owner before implementing it. No global cursor or event service.

## Frozen historical replay

Use these public source revisions as evidence for a small offline fixture.
Do not import full repositories into CI. Use synthetic control-plane metadata
and distinguish it from the historical source. The replay fixes the Host
revision explicitly. It makes no claim about any installed binary.

| Input | Evidence | Expected result |
| --- | --- | --- |
| Host | [persona lookup](https://github.com/thinksmart-systems/alan/blob/49327adec9757009b652f38cc822b03fed44ba18/crates/agent-engine/src/prompts/definition.rs#L155-L195) | Only recognized files under `persona/` supply role context |
| Source repair | [M3 change](https://github.com/thinksmart-systems/m3/commit/db214c76b0077d6b63dfd5e10c7967a1bd57236a) | Root `AGENT.md` replaced with `persona/ROLE.md`. The corrected caller needs no alert |
| Affected consumer | [Slowpage definition and use](https://github.com/thinksmart-systems/slowpage/blob/d12dbe5f847e1196518be9c1f38663df3e7030e4/apps/macos/src/alan/runtime.rs) | Role written to root `AGENT.md` is absent from this Host's persona input |
| Negative control | [Cadio launch](https://github.com/thinksmart-systems/cadio/blob/7adefc49eece6a747ae613599ff62978a1e78d18/crates/cadio-app/src/shell_nsh/alan_bar.rs) | This launch supplies no custom definition. A matching SDK alone produces no finding |

A second pass must change the affected caller to the corrected layout and
withdraw the obsolete recommendation. Repeat with renamed consumers to rule
out matching on repository names. Missing Host selection yields unknown
coverage. A missed positive is a failure even when the watcher stays quiet.

## Limits and rollback

The first slice ends at a local recommendation. Remediation, publication,
automatic schedule changes, cross-boot access and generated UI are out of scope.
Stopping observation leaves ordinary workflows intact. Keep verified receipts
under existing project retention and access rules.

## Context

[ADR-0078](../../../docs/adr/0078-recoverable-agent-tape-and-fork.md) assigns
state ownership. The old result operation has deployed callers.

## Goals

Reconstruct the same selected effective Tape after Process replacement.
Separate restoration from launch and preserve a verifiable branch lineage.

## Decisions

1. Decode once per recovery. Rebase action evidence once. Restore views from
   those records. Do not read a second, potentially newer recorder.
2. Only publish settled, verified cuts. Persist immutable content before
   linking it. Resolve a selected identity against its authorized scope.
   Exclude execution control. Fail closed on a missing or incompatible root.
3. Start with read-only work under current policy. Keep the v1 operation
   unchanged. A separate versioned operation selects an exact point and
   creates an independent continuation. No file rollback.
4. Gate wider exposure on reconstruction tests. Old readers must fail
   closed on new dependencies. Roll back writers before retiring readers.

## Risks and validation

Use unique markers for A–C, D–F and D′. Verify cold recovery, prefix sharing,
nested branches, stale selections, input retry, interrupted publication and
tampering. Exercise current authorization before publishing client actions.
Measure fan-out, retained storage and cold-read cost before broad enablement.
Unqualified phases stay unchecked. No arbitrary tool pauses or writable forks.

## Initial supported boundary

The first writer issues an agent_tape_closed_v1 marker for settled plain
dialogue. It hashes the recorder identity, rich messages and ordered context
fields. The Workstream owner checks that proof against the very bytes read
for the revision on a successful read-only settlement. No publication for
an unknown effect, pending interaction, tainted input, observation,
unsupported content, tool exchange, compaction or coverage failure.
Old records remain eligible for existing operations under their original
rules. A new completed run can establish a first verified point.

The internal store uses create-once, synced .point files keyed by SHA-256.
Each v1 segment holds the source metadata, the parent identity if present,
new rich records and the effective turn context. The catalog carries only
root, through_turn and recorded_at. A branch recorder starts with fresh
metadata and a typed TapeBaseV1 reference. Readers verify dependencies,
then expand the prefix before reconstructing the Machine. The discovery
catalog counts the branch's own submissions. Existing readers that cannot
decode the typed reference must fail closed. Never downgrade a branch
recorder into an independent text-only conversation.

The private store limits one resolved chain to 128 segments and 32 MiB.
Exceeding either prevents new publication. Published objects stay pinned
independently of the source recorder. This slice has no automatic collector.
Direct Root and unnamed Agent publication, richer content eligibility,
cross-host transfer and writable workspaces remain separate qualifications.

## Client contract

Workstream Tape handoffs and Quick Open share the same catalog choices.
The v2 /mnt/work/branch request carries current boot, Root PID, project key,
source stream, the selected tape_points entry's root as checkpoint_sha256,
request ID, fork_title and task. Resolve membership again after admission.
A same-ID retry uses the existing dispatch. A mismatched version, missing
membership or changed scope must fail. Legacy /mnt/work/resume and
/mnt/work/fork remain v1. The new operation never falls back to either.

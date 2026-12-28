## How the view is assembled

Read only the selected Host and authorized work. Start with one persistent
named Workstream and one project. Resolve by the owning Host, project
binding and stream record. Check the exact recording for history. For a
live action additionally bind boot, PID and request identity. A display name,
path, latest entry or PID alone cannot join two records. A session without
a reliable link stays separate. Never turn an ad hoc Agent into a named stream.

| Question | Evidence to read | Failure behavior |
| --- | --- | --- |
| What happened? | Project Ledger, authorized rollout / checkpoint references, scoped actions and receipts | Attribute model claims, preserve gaps and unresolved results |
| What is here? | Current Workstation status, active disk identity when proven, authorized project files or revision and live Process state | Distinguish unavailable, unmounted, changed, and unknown. Last snapshot is not current contents |
| Which results still hold? | Owner's goal revision, current grant revision, artifact evidence or test inputs, external receipt under the original operation | Retain the historical verdict. Missing, changed or uncheckable inputs cannot be green |
| What needs me? | Fresh AgentFS requests, explicit grant requests, outstanding investigations | Count decisions separately from paused work, information and unresolved outcomes |

Use [AgentFS snapshots and offsets](../../../specs/agent-runtime-ui-file-surfaces/spec.md),
[owner-defined goals](../../../specs/project-artifact-goals/spec.md) and existing
[attachment leases](../../../specs/remote-access-service/spec.md#L68-L91).
On reconnect hydrate current files, resume authorized streams at valid
offsets and recheck the target identity. Discard mixed-boot reads. If a
revision changes mid-read, retry a bounded read or mark the affected section
unconfirmed. Never present independent reads as a single atomic snapshot.

For stopped work use retained authorized evidence, never a stale live PID.
Where data is unavailable to both clients, add the smallest bounded
read-only projection at its existing owner. Keep private paths, raw stores,
credentials and unrestricted tool output out of the projection. A reader
with partial access learns only about authorized sources. Validate shared
presentation rules with the same fixtures on desktop and iOS.

## Validity and decisions

A prior command exit is a historical observation. Show a current positive
verdict only for a matching, still valid check and its stated coverage.
A goal check verifies only its assertions. A repository HEAD alone misses
dirty files, dependencies and environment changes. Without a reliable match
or after a rollback, offer an explicit recheck. Opening a view runs no model,
test, external mutation or repair. An unknown effect offers investigation
through an authorized reader. If none exists, retain uncertainty.

At decision time the owning service validates the current request, evidence
revision, caller and authority before settling once. Use the existing local
or biometric owner flow. When another device answers first, refresh the
other view. A timeout triggers a read of the original request, never an
automatic write. A content-free push is a wake hint only. Revoke stale
controls when detached or when a lease ends. Do not use a remote lineage as
the owner of work that must survive revocation.

## Rollout

Ship the read-only subset first, then reuse existing controls. Older Hosts
show only supported facts. Removing the presentation leaves the owners,
rollouts, artifact receipts and normal app workflows intact. The first
milestone excludes remote independent process creation, whole-disk forks,
continuous cloud availability and autonomous watchers.

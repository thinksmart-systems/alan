# Plan and verify project work through the Root Agent (P9–P12)

## Why

A person can already address a project, approve its folder and recover a reply
in Root. They still have to select an execution strategy, split a request across
projects and decide whether each reported result satisfies the original goal.
Two correct replies to two explicitly addressed prompts do not test those skills.

## What changes

- P9 selects how to handle one goal, starting with evaluation without execution.
- P10 coordinates explicit independent goals and recovers each delivery separately.
- P11 checks outcomes against the original requirements and current artifacts.
- P12 groups routine progress and brings only actionable decisions to the user.

Example request: “Check recent regressions in Alan and Cadio. Fix what you can,
run the tests and report back. Leave everything uncommitted.” A successful
response identifies the tested changes, any unverified work and the smallest
remaining decision. The user can keep another draft open throughout.

## Impact

This proposal extends [Root coordination](../coordinate-root-workstreams/design.md).
It leaves the existing explicit review paths in place and supersedes no change.
The deltas assign execution to `child-run-lifecycle`, verification to
`project-artifact-goals` and interaction to `file-tree-native-alan-gui`.
[Design and qualification](design.md) explain the order of [delivery](tasks.md).

Merging the plan enables no behavior. Command classification, external watchers,
new schedules, recursive delegation, write-capable Workers and unattended
publication remain outside this change. Preserve [ADR-0068 delivery gates](../../../docs/adr/0068-personal-computing-and-composable-intelligence.md#delivery-map).

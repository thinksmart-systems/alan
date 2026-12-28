# alan Documentation Index

This repository treats documentation as a small set of explicit categories:

1. Current implementation and operator guides under `docs/`.
2. Durable contracts and product specs under `openspec/specs/`.
3. In-flight spec/design/task work under `openspec/changes/`.
4. Maintainer-only operational notes under `docs/maintainer/`.
5. Validation guides and executable fixtures under `docs/harness/`.

OpenSpec is the only source of truth for spec management. Non-OpenSpec docs may
explain current implementation behavior, operator workflows, maintainer
operations, or validation runners, but they must not introduce a parallel
durable contract.

## Start Here

- [North Star · Alan as its own development environment](adr/0077-self-hosting-personal-computing.md)
- [Roadmap · From using Alan to developing Alan](../openspec/changes/qualify-alan-self-hosting/roadmap.md)

- [alan9 system naming decision](./adr/0057-name-the-agent-operating-system-alan9.md)
- [Unified command and Agent interaction (accepted direction)](./adr/0058-unify-command-and-agent-interaction.md)
- [Terminal actions without role labels (implemented)](./adr/0059-present-terminal-actions-without-role-labels.md)
- [Terminal product decision (standard terminals, amended by ADR-0061)](./adr/0054-retire-desktop-client-prefer-terminal-hosts.md)
- [Mixed Agent Machine direction](./adr/0055-agent-machine-composes-typed-capabilities.md)
- [Architecture](./architecture.md)
- [Current Governance Contract](./governance_current_contract.md)
- [OpenSpec Long-Lived Specs](../openspec/specs/)
- [Active OpenSpec Changes](../openspec/changes/)

## Accepted Next Delivery

- [Explicit delegation, approval and isolation decision](./adr/0060-explicit-delegation-separates-approval-and-isolation.md)
- [Terminal-native Alan, OS-boundary security, Quartermaster hub and first-party providers](./adr/0061-terminal-native-os-boundary-quartermaster-and-first-party-providers.md)
- [File-native provider accounts, quotas, and routing (implemented, amends ADR-0061 Section 4)](./adr/0065-file-native-provider-accounts-quotas-and-routing.md)
- [File-native provider routing OpenSpec archive (merged in PR #1207)](../openspec/changes/archive/2026-11-29-add-file-native-provider-routing/proposal.md)
- [Personal daily-use roadmap](../openspec/changes/qualify-personal-daily-development/roadmap.md)
- [Document ownership and closure map](../openspec/changes/qualify-personal-daily-development/document-map.md)

These are accepted plans, not claims of shipped trust modes or daily-use qualification.

## Personal computing and desktop direction

- [ADR-0068 · Personal computing, composable intelligence and delivery map](adr/0068-personal-computing-and-composable-intelligence.md)
- [ADR-0070 · Proactive personal computing](adr/0070-proactive-personal-computing.md)
- [ADR-0062 · Project workstreams](adr/0062-project-workstreams-ledger-and-stateful-cron-streams.md) and [archived change](../openspec/changes/archive/2026-11-25-add-project-workstreams/proposal.md)
- [ADR-0064 · File-native desktop](adr/0064-file-tree-native-alan-gui-direction.md)
- [ADR-0066 · External control](adr/0066-file-native-external-control-plane.md)
- [ADR-0067 · File services, execution arenas and Live Apps](adr/0067-plan9-fileserver-containers-and-nsh-live-apps.md)
- [ADR-0071 · Revocable Agent delegation and human control](adr/0071-revocable-agent-delegation.md)
- [ADR-0072 · Single-instance `alan9` Host and Alan Anywhere](adr/0072-single-instance-host-and-alan-anywhere.md)
- [ADR-0073 · Workstation Host, high-reach Personal Root and reverse terminal companion](adr/0073-workstation-host-personal-root-and-reverse-terminal.md)
- [ADR-0074 · Unified Quartermaster package model, first-class desktop app and signed remote distribution](adr/0074-unified-quartermaster-package-model-app-and-signed-distribution.md)
- [ADR-0075 · App-owned replication over ordinary files](adr/0075-app-owned-replication.md)
- [ADR-0076 · AlanOS Linux distribution and compositor boundary (proposed)](adr/0076-alan-os-distribution-and-compositor-boundary.md)

## Current Behavior And Guides

These are the best entry points for understanding what the repository
guarantees today.

- [Architecture](./architecture.md)
- [Current Governance Contract](./governance_current_contract.md)
- [Skills And Tools](./skills_and_tools.md)
- [Skill Authoring](./skill_authoring.md)
- [Testing Strategy](./testing_strategy.md)
- [Standalone CLI Distribution](./standalone_cli_distribution.md)
- [Live Provider Harness](./live_provider_harness.md)
- [Live Runtime Smoke](./live_runtime_smoke.md)

The retired Apple desktop source and its checks have been removed. The linked
foreground CLI and macOS Rust platform adapters are the supported product
surfaces.

Read each active change's disposition before applying tasks. A parked change
is retained planning context, not approval to resume implementation.

Important current-vs-target pairs:

- Governance today: [governance_current_contract.md](./governance_current_contract.md)
- Governance target design: [`governance-tooling-contract`](../openspec/specs/governance-tooling-contract/spec.md)
- Skill-system stable contract: [`skill-system-contract`](../openspec/specs/skill-system-contract/spec.md)
- Skill-system current implementation guide: [skills_and_tools.md](./skills_and_tools.md)

## Specs And Contracts

Use OpenSpec for all normative specifications and change plans:

- [OpenSpec Long-Lived Specs](../openspec/specs/)
- [Active OpenSpec Changes](../openspec/changes/)
- [Documentation Governance Spec](../openspec/specs/documentation-governance/)

## Validation And Harness

- [Check a local model's work and compare results across models](./harness/open-models.md)
- [Harness Overview](./harness/README.md)
- [Harness Self-Eval](./harness/self_eval/README.md)
- [Harness KPI](./harness/metrics/kpi.md)

## Target Design Notes

Target design notes belong in an active OpenSpec change or an accepted ADR.

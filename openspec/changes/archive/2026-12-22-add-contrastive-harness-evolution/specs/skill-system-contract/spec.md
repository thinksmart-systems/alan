## ADDED Requirements

### Requirement: Skill package validation rejects dangling bundled script references
`alan skills validate` (`validate_skill_package`) SHALL inspect `SKILL.md` for package-local `scripts/<file>` helper references (declared in `capabilities.disclosure.level3.scripts`, linked as relative Markdown paths, or referenced by a package that ships a `scripts/` directory) and path-escaping `scripts/` references, and report a validation diagnostic when a referenced helper does not exist inside the skill package's `scripts/` directory or resolves outside the package root.

#### Scenario: Skill referencing a missing helper script fails validation
- **WHEN** an operator or reflection apply validates a skill package whose `SKILL.md` declares or links a package-local `scripts/check_totals.py` (or references it while shipping a `scripts/` directory) without bundling `scripts/check_totals.py` inside the package
- **THEN** `validate_skill_package` emits a deterministic error diagnostic naming the missing script
- **AND** strict validation exits non-zero without silently accepting the package

### Requirement: Executable alan-arena supports opt-in contrastive probing with explicit KEEP_BASE verdicts
Opt-in `mode = "executable"` `alan-arena` runs SHALL support a bounded contrastive probe workflow (default `k = 1` pairing orthogonal `inv` procedure and `dom` domain contenders against a base branch inside fail-closed OS-sandboxed CoW workspaces with default-denied network and zero secrets) and SHALL allow the independent `read_only` verifier to return an explicit `KEEP_BASE` verdict while emitting a secret-scrubbed, host-path-free behavioral contrast record into rollout evidence.

#### Scenario: Verifier selects KEEP_BASE when no contender beats the baseline
- **WHEN** an opt-in `mode = "executable"` contrastive probe finishes and the independent `read_only` verifier determines that neither contender improves on baseline or all contenders fail deterministic checks
- **THEN** `ExecutableArenaCoordinator` records an explicit `KEEP_BASE` verdict
- **AND** all contender CoW clones are immediately discarded with zero winning `.patch` artifacts queued for Host application

#### Scenario: Contrastive probe records behavioral contrast without leaking Host paths or replaying external effects
- **WHEN** an opt-in `mode = "executable"` contrastive probe completes under an OS-enforced sandbox (`Seatbelt`, `LinuxReifiedNamespace`, or `Landlock`)
- **THEN** contender network access remains denied and no external side effects are replayed
- **AND** the recorded behavioral contrast summary omits raw Host filesystem paths and scrubs secrets before persistence in rollout evidence

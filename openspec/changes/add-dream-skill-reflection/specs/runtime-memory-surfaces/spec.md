## ADDED Requirements

### Requirement: Reflection proposals require explicit human approval before applying
Reflection proposals surfaced from offline dreaming SHALL remain read-only until the user explicitly inspects and approves applying a `SkillPatch` or `UserPreference` change, and `SystemDiagnostic` items SHALL remain diagnostic-only.

#### Scenario: System diagnostic reflection cannot be auto-applied
- **WHEN** dreaming records a `SystemDiagnostic` reflection proposal citing cross-project friction
- **THEN** it is presented solely as an evidence-backed diagnostic note with no automatic mutation of built-in runtime prompts

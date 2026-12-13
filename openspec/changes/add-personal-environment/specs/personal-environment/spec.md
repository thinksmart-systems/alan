## ADDED Requirements

### Requirement: Restoration separates references from execution

The shell SHALL restore valid environment references or fall back to Personal without implicit context, execution or grants. Only explicit durable delegation MAY resume automatically after effect reconciliation and fresh scope, lease and budget checks.

#### Scenario: Last project is unavailable
- **WHEN** a previous folder is missing or its authority changed
- **THEN** show its unavailable state, preserve a removal path and allow Personal use without mounting the folder or importing its memory

#### Scenario: A wake is duplicated
- **WHEN** a subscribed event arrives again after restart
- **THEN** match the durable delegation and effect identity, refuse expired authority and suppress duplicate execution

### Requirement: A single launcher spans visible work

Quick Open SHALL resolve authorized paths, work, titles, commands and intents across projects even with no Agent tile. Optional global invocation SHALL capture only user-selected text, files or URLs on explicit invocation with OS permission.

#### Scenario: An external selection is denied
- **WHEN** the user invokes the shortcut without access
- **THEN** open an empty launcher without a background watcher, clipboard fallback or automatic submission

#### Scenario: Close and Quit have distinct outcomes
- **WHEN** a user closes the last window during managed work
- **THEN** keep the app and its work running with a macOS status item. On explicit Quit with active or uncertain work, show affected work and allow cancellation before graceful shutdown under the desktop lifecycle contract

#### Scenario: A windowless user wants to resume
- **WHEN** the user finds running work through the status item
- **THEN** reopen and focus its validated view without creating a second execution

### Requirement: Attention follows explicit events

Clients SHALL distinguish ambient state, progress, passive Inbox, Needs You and critical failures. Automation SHALL require explicit subscriptions or scheduled delegation. A notification grants no authority.

#### Scenario: A hidden project blocks on approval
- **WHEN** ordinary progress is muted
- **THEN** retain an actionable Needs You count and a direct path to the original request. Revalidate before answering and never treat silence as consent

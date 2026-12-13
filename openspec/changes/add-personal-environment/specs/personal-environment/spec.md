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

### Requirement: Memory follows the selected environment

A bound product Root SHALL use the same project-keyed domain for its
Memory Store descriptor, recall backing and continuity summary. A
temporary session SHALL have no durable memory backing. Legacy default
memory SHALL NOT be imported into a project based on its directory name
or a shared namespace path.

#### Scenario: Two projects start at slash
- **WHEN** A edits its summary through the Client history controls and B boots at the same namespace path
- **THEN** B cannot read or overwrite A's summary through its own history controls
- **AND** an explicit return to A retains A's revision

#### Scenario: Ephemeral use in a bound directory
- **WHEN** the user starts a temporary session in a bound directory
- **THEN** its memory is transient and it cannot modify a persistent summary

#### Scenario: A control file is opened through AgentFS
- **WHEN** the Client walks a history control before writing
- **THEN** metadata lookup succeeds without committing a request and the service still checks the scope and revision of the eventual write

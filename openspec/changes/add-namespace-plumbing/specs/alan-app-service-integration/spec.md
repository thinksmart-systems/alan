## ADDED Requirements

### Requirement: Resource handling preserves scope

Clients SHALL resolve typed resources by explicit handler, scoped rules and compatible visible handlers in that order. Inspection SHALL be inert. A descriptor SHALL convey no grants or executable command text.

#### Scenario: Open a work receipt from two clients
- **WHEN** a terminal and a desktop select the same reference in equal scope
- **THEN** apply the same handler rules, validate the target version and let the owner check access before revealing content

#### Scenario: A handler disappears
- **WHEN** an explicit handler is unavailable or automatic choices tie
- **THEN** report unavailable or ask for selection. Never silently dispatch to another consumer, execute URI text or follow a routing cycle

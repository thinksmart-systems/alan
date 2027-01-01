## MODIFIED Requirements

### Requirement: Shared project memory enforces read-only child access and Root-owned proposal commits
A child with a delegated Memory descriptor SHALL receive the bound Store read-only under `/memory`.
Children SHALL NOT mutate shared project memory. Child handoffs MAY include structured `memory_proposals`
carrying rollout provenance. Root SHALL secret-scrub, deduplicate and atomically commit accepted proposals
to the Memory Store while preserving user `/summary` inspect, edit, delete and revision rollback controls.

#### Scenario: Child reads shared memory without direct write access
- **WHEN** a child with the descriptor reads `/memory/recall/<query>`
- **THEN** it receives ranked hits from the delegated Store and cannot write to it
- **AND** a child without that descriptor cannot query the parent's Store

#### Scenario: Root commits child memory proposals atomically with provenance
- **WHEN** a child workstream completes with `memory_proposals` referencing its rollout
- **THEN** Root scrubs secrets, deduplicates against existing entries, and commits accepted proposals as a new `memfs` revision with provenance
- **AND** the user can inspect, correct, delete, or roll back the committed summary via `/summary`

## ADDED Requirements

### Requirement: Explicit recall follows the mounted Memory Store
The Store SHALL provide read-only BM25 and CJK recall over the caller's visible records.
A Process SHALL query only its mounted `/memory`. The operator MAY select a visible domain at
`/mnt/mem/<domain>/recall/<query>` or all visible domains at `/mnt/mem/recall/<query>`.
Results and errors MUST NOT expose Host backing paths.

#### Scenario: A domain becomes unavailable
- **WHEN** the caller loses access before reading another page
- **THEN** reading that result fails and fresh searches exclude the revoked domain

### Requirement: Clients preserve Memory Store rankings and document identity
Each successful open SHALL yield one bounded JSON array ordered by relevance, recency and a
deterministic identity tie-break. Each hit SHALL carry `domain`, `relative_path`, `score`,
`recency` and a bounded, secret-scrubbed `snippet`. For equivalent scope and query, the Memory
tile, CLI and RPC SHALL preserve the Store's ordering and document identities.

#### Scenario: The same filename occurs in two domains
- **WHEN** the operator searches both domains and selects a hit
- **THEN** its domain and relative path identify the exact document even across paged reads
- **AND** a single-domain search ranks only that domain's records

#### Scenario: No documents match
- **WHEN** the Store returns `[]`
- **THEN** clients show no matches without scanning documents, retrying another scope or reranking
- **AND** unavailable, malformed or incomplete responses surface as errors

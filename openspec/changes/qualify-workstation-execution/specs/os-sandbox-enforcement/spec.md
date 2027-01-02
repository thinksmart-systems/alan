## ADDED Requirements

### Requirement: Confined macOS development respects the selected workspace

Native tools SHALL keep their selected workspace and confine output and cache
writes to authorized locations or private scratch. Tool selection SHALL confer
no additional network or home directory access.

#### Scenario: A developer builds a workspace member offline
- **WHEN** a supported Cargo check or test starts in a member directory under Seatbelt
- **THEN** it uses the authorized workspace target or an authorized explicit override
- **AND** a read-only project uses private output or receives an explicit refusal

#### Scenario: A tool needs an unavailable cache or helper
- **WHEN** a selected compiler wrapper, package store or network operation requires unavailable resources
- **THEN** execution reports the limitation and preserves the active grants and network policy

### Requirement: Linux backend readiness and command admission remain distinct

The Host MAY reuse stable capability probes within their valid environment.
It SHALL recheck live grants, selected tool inputs and required isolation for
each launch. Diagnostics SHALL separate readiness from actual execution.

#### Scenario: A Linux toolchain qualifies for full read isolation
- **WHEN** a real offline build, test and Git diff run with explicit fixture inputs
- **THEN** the required tools work, undelegated inputs remain unreadable and only writable grants or private scratch accept output

#### Scenario: Command authority changes after a successful probe
- **WHEN** a repeated build loses an input grant or the selected runtime changes
- **THEN** admission revalidates the inputs and refuses an unmet requirement
- **AND** limited Landlock enforcement never satisfies a requirement for full read isolation

#### Scenario: A Linux backend is unavailable
- **WHEN** a prerequisite is missing
- **THEN** `alan doctor` reports the capability and fallback reason
- **AND** any permitted launch records the actual backend and profile construction time without private paths, arguments or file content

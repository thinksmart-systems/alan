## ADDED Requirements

### Requirement: Workstation qualification binds evidence to the candidate

The harness SHALL report one candidate SHA with binary identity, actual backend,
executed checks and outcome per platform. It SHALL separate deterministic checks,
hardware qualification, performance measurements and real-model results.

#### Scenario: A platform lacks a prerequisite
- **WHEN** planned work cannot run or only a simulated backend runs
- **THEN** the report distinguishes blocked, skipped, simulated and inapplicable checks from actual passes and failures
- **AND** zero executed checks cannot qualify that platform

#### Scenario: A candidate claims faster development
- **WHEN** comparing search or CoW performance
- **THEN** the baseline and candidate use the same machine, inputs and cache conditions in ABBA order
- **AND** the comparison verifies equivalent results and separates elapsed time from work performed

## ADDED Requirements

### Requirement: Callable meters distinguish transient Generation cooldowns
The version 1 callable meter MAY include a nullable `retry_after_secs` duration.
A positive hint SHALL describe an enabled account in a rate-limit or upstream
availability cooldown. A pool with a routable candidate SHALL withhold the hint.
The hint SHALL NOT authorize a Generation or expose additional account identity.

#### Scenario: Shared account is temporarily unavailable
- **WHEN** a clone open is definitively refused before allocation and the callable reports a short transient delay
- **THEN** the client may wait within its retry budget, honoring cancellation, before requesting a new authorized open
- **AND** an ambiguous allocation, visible output or an authentication failure alone cannot use this path

## ADDED Requirements

### Requirement: Revocation reports saved and active outcomes
Host Mount Service SHALL prevent new use of a revoked revision before terminating its derived access and active command groups. The trusted Host client SHALL report saved authorization changes separately from confirmed live revocation.

#### Scenario: A command still uses the revoked grant
- **WHEN** the Host confirms successful live revocation
- **THEN** affected commands and their descendants no longer run under that grant
- **AND** unrelated commands and grants remain active

#### Scenario: The saved change succeeded but live confirmation is missing
- **WHEN** the configured Host cannot be reached after a saved authorization is revoked
- **THEN** the client reports the durable change and the unconfirmed live outcome separately
- **AND** retrying revocation cannot restore the previous revision

## ADDED Requirements

### Requirement: Offline Workstation disk replacement survives interruption

The Workstation owner SHALL serialize rollback, reset and recovery and SHALL
establish the identity of the active private disk before provisioning or
allowing use. It SHALL preserve ambiguous candidates and distinguish applied
changes, required reconciliation and remaining cleanup.

#### Scenario: Initialization sees an interrupted switch

- **WHEN** the old volume has been moved away and the new volume has not been activated
- **THEN** startup restores the proven prior volume or blocks with repair evidence
- **AND** it never creates a blank replacement or changes Host project files

#### Scenario: Activation precedes failure

- **WHEN** the replacement is active but platform reconciliation or cleanup fails
- **THEN** status identifies the applied switch and the unfinished step
- **AND** boot waits for necessary generation reconciliation and recovery never repeats activation or broadens snapshot deletion

#### Scenario: Repeated recovery encounters ambiguity

- **WHEN** evidence is incomplete, conflicting or left by a legacy interruption
- **THEN** each restart preserves the candidates and refuses destructive inference
- **AND** a genuinely new Workstation can still provision its initial disk

## ADDED Requirements
### Requirement: The iOS companion keeps paired attachments independent
The companion SHALL preserve manually paired workstations by authenticated host identity. It SHALL refresh them independently while foregrounded and present activity with its source machine. Only the selected machine SHALL receive interactive work requests. Lifecycle events MUST suspend and resume each attachment without replaying writes.

#### Scenario: Upgrade and switch
- **WHEN** an owner with a legacy pairing adds a second machine and relaunches
- **THEN** both machines are retained and the last selection is restored
- **AND** forgetting the selected machine preserves its sibling

#### Scenario: Same process path on two machines
- **WHEN** two hosts expose the same agent path and one becomes unreachable
- **THEN** only reachable progress is presented as live
- **AND** late actions from the previous selection cannot affect the current host
- **AND** a wake for an unknown peer cannot select a host

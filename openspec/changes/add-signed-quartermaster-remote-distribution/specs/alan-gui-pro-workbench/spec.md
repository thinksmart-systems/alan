## ADDED Requirements

### Requirement: Quartermaster desktop tile surfaces Tap discovery, Capability Bills, and Upgrade Permission Diffs
The `Quartermaster` Desktop Tile (`/mnt/package`) SHALL project signed Tap
catalogs (`/mnt/package/taps/<tap>/*`) and lock provenance (`/mnt/package/lock`),
require TOFU fingerprint confirmation for third-party Taps, show Capability
Bills and `unpinned_runner` badges before install, show Permission and `/man`
diffs before expanding upgrades, and integrate Yield confirmations for
Agent-staged packages.

#### Scenario: User approves an upgrade Permission Diff in Quartermaster
- **WHEN** a signed package upgrade adds a new outbound domain and updates a
  `/man` manual
- **THEN** `Quartermaster` marks the package as awaiting review, highlights the
  newly requested domain alongside the readable `/man` diff, and activates the
  new revision only after explicit user confirmation

#### Scenario: Adding a third-party Tap displays TOFU fingerprint verification
- **WHEN** a user adds a community Git-backed Tap in `Quartermaster`
- **THEN** the UI displays the Tap's root-key fingerprint and `<tap>/<pkg>`
  namespace scope for explicit human confirmation before trusting its index

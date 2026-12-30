## ADDED Requirements

### Requirement: Independent Tape inspection
The desktop SHALL offer read-only inspection of an identified Agent from Monitor without choosing a new sender or changing the active draft. It SHALL keep captured evidence distinct from live activity.

#### Scenario: Inspect a child
- **WHEN** a reader opens another Agent's records from Monitor
- **THEN** a separate tile reads the concrete Agent under its observed boot and reveals itself without submitting, rewinding or retargeting the editor

#### Scenario: Compare captures
- **WHEN** a reader pins a record and selects another
- **THEN** both excerpts preserve their origin and ordering within the capture and can be reviewed before attaching to the original draft

#### Scenario: Destination changed
- **WHEN** that draft or its destination changes before attachment
- **THEN** the operation leaves all drafts and attachments untouched and requests another review

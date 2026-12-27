## ADDED Requirements

### Requirement: Report observed update progress to the companion

The update command SHALL support an opt-in JSON Lines stream on stderr when
`ALAN_UPDATE_PROGRESS=jsonl` accompanies `--json` without `--quiet`. The final
stdout report and exit status SHALL remain authoritative.

#### Scenario: The companion downloads an update

- **WHEN** an archive is downloaded
- **THEN** the stream reports byte counts and the total when available
- **AND** the desktop displays a percentage only for a known positive total
- **AND** verification and installation replace the download indication

#### Scenario: Installation fails after the last byte

- **WHEN** verification or installation fails
- **THEN** the desktop reports failure even if all bytes were received

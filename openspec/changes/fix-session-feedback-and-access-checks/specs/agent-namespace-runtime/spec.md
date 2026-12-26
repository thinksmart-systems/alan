## ADDED Requirements

### Requirement: Check directory access without listing names

The directory Tool SHALL support an optional boolean `check_only`. A successful
check SHALL report just the visible path and readability under the caller's
existing authority. Project instructions SHALL retain their source paths.

#### Scenario: Verify access to an authorized directory

- **WHEN** a caller sets `check_only` to true
- **THEN** the Tool verifies a directory read without returning child entries
- **AND** an ordinary list request continues to return entries

#### Scenario: A target is unavailable or is a file

- **WHEN** the caller checks a file or a path outside its grants
- **THEN** the Tool returns an error without claiming readability

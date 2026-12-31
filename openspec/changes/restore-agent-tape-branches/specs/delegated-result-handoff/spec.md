## ADDED Requirements

### Requirement: Explicit history selection
The service SHALL distinguish versioned historical branch requests from
result-based creation and SHALL validate the selected point under current
source scope. A digest alone SHALL NOT authorize access.

#### Scenario: Old caller creates work
- **WHEN** a v1 request writes /mnt/work/fork
- **THEN** the input still quotes the original result without importing the Tape

#### Scenario: Unknown point
- **WHEN** the selected point is unavailable under the submitted source
- **THEN** the request fails without substituting another point or quoting a result

## ADDED Requirements

### Requirement: Inspect work by admitted input
The desktop SHALL link committed Chat messages to the corresponding unfiltered Tape record within the same Process and Agent. It SHALL display matched action receipts with their input, keep other receipts independently inspectable and preserve the original results.

#### Scenario: Duplicate input text
- **WHEN** a reader follows the second of two identical inputs
- **THEN** the Tape reveals that record and provides a return to that message without submitting anything

#### Scenario: Unassigned action
- **WHEN** the event stream does not associate a receipt with an admitted input
- **THEN** the receipt remains visible without a fabricated input, frame or rollback target

#### Scenario: Reader returns
- **WHEN** the reader inspects another Agent and returns
- **THEN** the initial Agent retains its Tape selection, filter and reading position separately from Chat

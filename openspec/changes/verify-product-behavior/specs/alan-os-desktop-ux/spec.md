## ADDED Requirements

### Requirement: Retain the first input until the transcript takes ownership

A scoped launch SHALL preserve the visible initial input until the matching transcript has content or delivery fails, is uncertain or the child is unavailable.

#### Scenario: A fast reply beats the first populated snapshot

- **WHEN** write acknowledgement, streamed output and completion arrive before the first populated Tape snapshot
- **THEN** the original tile retains the input until the transcript takes over
- **AND** the launch preview retires when the matching snapshot is accepted

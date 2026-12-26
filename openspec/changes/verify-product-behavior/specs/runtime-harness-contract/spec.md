## ADDED Requirements

### Requirement: Evaluate product behavior across native boundaries

The deterministic product harness SHALL use isolated data, a local provider and current checkout binaries. A passing result SHALL require the named journeys to execute, structural checks at intermediate events and evidence for each task. Aggregate reporting SHALL distinguish scripted requests from real model evaluation.

#### Scenario: A valid terminal result hides a broken transition

- **WHEN** changing event order, retained history or transfer framing breaks an intermediate observation
- **THEN** the run fails even if the terminal result is correct

#### Scenario: A scoped answer lacks support

- **WHEN** tool evidence disagrees with scope, a submission is mismatched, a private marker leaks or work exceeds the task budget
- **THEN** the grader rejects the answer even if it matches the expected text

#### Scenario: Unknown transfer length

- **WHEN** the server provides no total
- **THEN** checkpoints require the observed byte count without a fabricated percentage
- **AND** a rejected transfer leaves the previous installation intact

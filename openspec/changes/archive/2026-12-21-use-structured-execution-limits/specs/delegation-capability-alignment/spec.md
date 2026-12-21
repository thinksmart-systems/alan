## MODIFIED Requirements

### Requirement: Task Requirements Are Classified In Namespace Vocabulary

The runtime SHALL check the working mount, LLM connection and any structured requirements against the actual child namespace. Task wording SHALL NOT add requirements, narrow scope or confer grants. The runtime SHALL enforce authority when a Tool is used.

#### Scenario: GitHub issue review requires GitHub-capable bindings
- **WHEN** a delegated launch explicitly requires GitHub access in its structured requirements
- **THEN** the runtime checks the required binding and working mount before spawning

#### Scenario: Local inspection classifies as Host-Mount-read only
- **WHEN** a local review of README.md says “Do not access GitHub or run tests”
- **THEN** a read-only working mount and LLM connection satisfy the basic launch requirements
- **AND** the child gains no extra authority from the wording

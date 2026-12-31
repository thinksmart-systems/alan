## ADDED Requirements

### Requirement: Code Mode checks TypeScript before execution

Code Mode SHALL check inline scripts and project functions as TypeScript
and reject untyped fallback, JavaScript files and conflicting inputs.
It SHALL preserve the read-only broker and pure worker isolation.

#### Scenario: An argument has the wrong type
- **WHEN** an async snippet passes a number to a path argument
- **THEN** the worker reports a type diagnostic and performs no namespace reads

#### Scenario: Try a project function
- **WHEN** a pure typed function is invoked through its project file
- **THEN** the caller can reuse the same source as a command without granting it namespace access

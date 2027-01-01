## ADDED Requirements

### Requirement: Directory metadata is independent of listing
HostDirFs SHALL return a directory length of zero without enumerating its children. The same unchanged object SHALL expose consistent Qids through walk, open and stat. Readers SHALL distinguish directories by kind and determine listing completion through reads.

#### Scenario: A nonempty directory reports zero length
- **WHEN** a client stats the root or a nested Host directory with more than one page of visible entries
- **THEN** its length is zero and successive reads return the complete filtered listing in stable order
- **AND** a zero-length dynamic regular file keeps its own read semantics

#### Scenario: Enumeration fails
- **WHEN** enumeration encounters an error or exceeds the supported listing budget
- **THEN** the client receives an error and cannot mistake a partial listing for success

### Requirement: Outward Host projections retain grant scope
Local and reverse exports SHALL enforce the same root identity, access, redaction and revocation rules. A temporary read-only bridge SHALL require verified access, bound its resources and retain errors across translation.

#### Scenario: Equivalent home declarations
- **WHEN** the same home directory is selected implicitly or explicitly
- **THEN** the same whole-home lease restrictions and protected path rules apply to file access and native working directories

#### Scenario: A local bridge cannot verify access or complete a read
- **WHEN** the adapter cannot establish authorized access
- **THEN** it reports the projection unavailable
- **AND** a timeout on an established projection is reported as a failed read

### Requirement: Host edits coordinate observation and publication
A structured edit of a regular Host file SHALL observe its read and serialize cooperating writers from validation through publication. It SHALL reject observed changes to identity or expected content and publish a successful replacement atomically under the current grant.

#### Scenario: A competing writer or failed edit
- **WHEN** another cooperating writer owns the target or the expected edit cannot complete
- **THEN** the edit waits or reports a conflict or failure without publishing partial data
- **AND** the failed operation releases its own resources

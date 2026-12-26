## MODIFIED Requirements

### Requirement: Attribute versioned input at commit
The Host SHALL mark versioned delegated input from the authorized attachment
as external at commit, regardless of a source supplied by the writer. The
Machine SHALL preserve the optional input source with the message through
queueing, guidance and restoration. Source MUST NOT change permissions,
model roles or scheduling.

#### Scenario: Guidance and hand-back
- **WHEN** an adapter submits work, the desktop user adds guidance and a second delegated input runs after hand-back
- **THEN** both delegated messages retain the external origin while the guidance retains its desktop origin
- **AND** reloading the dialogue restores those sources without replaying submissions or inventing an origin for older messages

#### Scenario: A recognized MCP client submits work
- **WHEN** a client reports a recognized name at initialization and the Host accepts client metadata
- **THEN** the adapter SHALL record the normalized client identifier with that input, preserving the external source through queueing and recovery
- **AND** client identity SHALL be display-only and SHALL NOT affect grants, prompt content or the model role

#### Scenario: The client or Host is unknown
- **WHEN** the name is unrecognized or the Host predates support for client metadata
- **THEN** submission SHALL use the existing input format without a client identifier

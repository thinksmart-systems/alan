## ADDED Requirements

### Requirement: `codemode` records inspectable evaluation manifests and supports zero-LLM offline replay
Alan SHALL retain a compact, redacted Action Evaluation Manifest per `codemode`
Action (`script_sha256`, observed canonical `aP` input paths, taint status,
proposal digests, stats). For async `aP` TypeScript scripts, Alan SHALL support
offline `Example` capture and `FixtureNamespace` diffing inside the ephemeral
native `nshs` TypeScript VM worker with zero live mounts, zero network, zero
LLM calls, and CLI `--json` parity.

#### Scenario: User compares a revised async `aP` TypeScript script against frozen examples offline
- **WHEN** a user captures an `Example` from a prior async `aP` TypeScript `codemode` run, edits the script to fix a sorting rule, and runs offline comparison
- **THEN** Alan type-checks and executes both revisions against the frozen `Example` inputs via `FixtureNamespace` inside the ephemeral OS-confined native `nshs` TypeScript VM worker without touching live mounts or invoking any LLM provider
- **AND** returns a deterministic structured diff highlighting exact output and proposal differences with CLI `--json` parity

#### Scenario: Secret material is redacted and missing sources are recorded as gaps when capturing an offline Example
- **WHEN** an input file captured into an `Example` fixture contains a secret token pattern or a referenced source is unreadable
- **THEN** the capture pipeline redacts the sensitive span with an explicit redaction marker, records any unreadable source explicitly as a gap, and preserves explicit `supplied_by` expectation attribution before writing the fixture

#### Scenario: Draft script with a TypeScript type error fails offline replay before fixture I/O
- **WHEN** a user runs offline diff comparison on a draft async `aP` TypeScript `codemode` revision containing a type error
- **THEN** the native `nshs` TypeScript VM worker reports the type diagnostic without issuing fixture `aP` reads or invoking any fallback engine

### Requirement: Promoted `codemode` methods never widen runtime authority
Promoting, pinning (`q.lock`), or installing a verified `codemode` TypeScript
script into a Quartermaster `Package` (`commands` facet) SHALL grant zero extra
Host Mounts, service mounts, credentials, network permissions, or approval
relaxations. Every invocation SHALL type-check and run in the ephemeral native
`nshs` TypeScript VM worker under the caller's live Process namespace,
`TaintLedger`, and policy gates.

#### Scenario: Promoted method fails closed when caller lacks a required mount
- **WHEN** an Agent Process without `/mnt/github` mounted invokes a promoted `codemode` method that attempts to read `/mnt/github/...`
- **THEN** the Host `aP` broker rejects the read with `NotFound` / `CODEMODE_PATH_DENIED` without granting or auto-mounting `/mnt/github`

#### Scenario: Untrusted inputs still taint context when running a promoted method
- **WHEN** a promoted `codemode` method reads an untrusted mount in a clean context
- **THEN** the Host observation ledger (`ToolExecutionObservations`) still marks the caller's Agent Machine `context_tainted = true`

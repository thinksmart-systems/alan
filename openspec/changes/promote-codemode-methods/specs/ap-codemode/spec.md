## ADDED Requirements

### Requirement: `codemode` records inspectable evaluation manifests and supports zero-LLM offline replay
Alan SHALL retain a redacted evaluation manifest per `codemode` Action
(`script_sha256`, observed input paths, taint status, proposal digests, stats).
Alan SHALL support capturing approved offline `Example` fixtures (sanitized
read-only `aP` snapshots plus attributed expectations) and diffing draft script
revisions inside the confined worker with zero live mounts, zero network, and
zero LLM calls.

#### Scenario: User compares a revised script against frozen examples offline
- **WHEN** a user captures an `Example` from a prior `codemode` run, edits the script to fix a sorting rule, and runs offline comparison
- **THEN** Alan executes both revisions against the frozen `Example` inputs inside the confined worker without touching live mounts or invoking any LLM provider
- **AND** returns a deterministic structured diff highlighting exact output differences

#### Scenario: Secret material is redacted when capturing an offline Example
- **WHEN** an input file captured into an `Example` fixture contains a secret token pattern
- **THEN** the capture pipeline redacts the sensitive span with an explicit redaction marker before writing the fixture

### Requirement: Promoted `codemode` methods never widen runtime authority
Promoting, saving, pinning, or installing a verified `codemode` script as a
reusable personal method or Quartermaster `Package` command SHALL grant zero
additional Host Mounts, service mounts, credentials, network permissions, or
approval posture relaxations. Every execution of a promoted method SHALL run
inside the confined `codemode` worker under the invoking Process's live
namespace, `TaintLedger`, and policy gates.

#### Scenario: Promoted method fails closed when caller lacks a required mount
- **WHEN** an Agent Process without `/mnt/github` mounted invokes a promoted `codemode` method that attempts to read `/mnt/github/...`
- **THEN** the broker rejects the read with `NotFound` / `CODEMODE_PATH_DENIED` without granting or auto-mounting `/mnt/github`

#### Scenario: Untrusted inputs still taint context when running a promoted method
- **WHEN** a promoted `codemode` method reads an untrusted mount in a clean context
- **THEN** the Host observation ledger still marks the caller's Agent Machine `context_tainted = true`

### Requirement: Optional warm worker pooling preserves fresh-VM and taint teardown isolation
If an optional confined `codemode` worker pool is enabled based on measured
latency evidence, every invocation SHALL execute inside a freshly created and
dropped QuickJS `AsyncRuntime`, and the Host SHALL immediately terminate and
discard any worker process that reads untrusted external data, hits a memory or
timeout limit, encounters a cancellation, or fails protocol validation rather
than reusing it.

#### Scenario: Tainted or failed invocation discards the worker process
- **WHEN** a pooled confined worker executes a script that reads `/mnt/github/...` or hits `CODEMODE_MEMORY_LIMIT`
- **THEN** the Host terminates and discards that worker process immediately so no subsequent clean invocation shares its OS process address space

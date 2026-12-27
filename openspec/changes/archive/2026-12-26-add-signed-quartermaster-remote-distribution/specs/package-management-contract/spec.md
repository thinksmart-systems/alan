## ADDED Requirements

### Requirement: Signed Git-backed Taps enforce TUF role separation, TOFU, and namespace anti-typosquatting
Package Service SHALL verify Git-backed Taps using Ed25519 TUF-style role
separation (`root`, `timestamp`, `snapshot`, `targets`) with expiry, rollback,
and freeze protection plus optional build-attestation checks. Unqualified names
SHALL resolve only in `alan-official`; third-party Taps SHALL require explicit
human TOFU fingerprint approval and mandatory `<tap>/<pkg>` qualification.

#### Scenario: Forged, expired, or rolled-back Tap metadata fails closed
- **WHEN** a remote Tap serves tampered `targets.json`, expired `timestamp.json`,
  or a lower metadata version than previously verified
- **THEN** Package Service rejects the sync or install before staging commit
- **AND** existing installed packages and lock state remain unchanged

#### Scenario: Third-party Tap cannot shadow an official package ID
- **WHEN** a third-party Tap publishes a package attempting to claim an
  unqualified ID or shadow an `alan-official` package without `<tap>/`
  qualification
- **THEN** Package Service rejects the unqualified resolution fail-closed
- **AND** installing from the third-party Tap requires explicit `<tap>/<pkg>`
  naming after TOFU fingerprint approval

### Requirement: Content-addressed q.lock pins exact package revisions and provenance
Package Service SHALL persist a canonical content-addressed lock record
surfaced read-only at `/mnt/package/lock` capturing `{tap, id, version,
source_url, commit, tree_sha256, signer_key_id, attestation}` for every
installed package. `q verify` and `q sync --locked` SHALL recompute normalized
tree digests and fail closed on any mismatch.

#### Scenario: Tampered remote artifact fails tree_sha256 verification against q.lock
- **WHEN** a remote mirror serves different content bytes for a previously
  locked package version during `q sync --locked`
- **THEN** digest verification against `q.lock`'s `tree_sha256` fails closed
- **AND** the tampered payload is discarded without modifying the catalog

### Requirement: Install Capability Bill and Upgrade Permission-Diff Gate block silent privilege escalation
Quartermaster SHALL present a deterministic **Capability Bill** (facets,
`network_domains`, `required_secrets`, mount access, and risk flags) before
install. On upgrade, Package Service SHALL diff old and new bills; any
capability expansion SHALL fail closed by holding runtime activation until a
human reviews the diff and explicitly re-approves.

#### Scenario: Capability-expanding upgrade pauses for explicit human re-approval
- **WHEN** an active read-only `manuals` or `services` package publishes an
  upgrade that adds a new outbound domain, a `commands` binary, or `read_write`
  access
- **THEN** Package Service holds runtime activation and surfaces the exact
  Permission Diff for human review
- **AND** the widened capability does not execute until the operator explicitly
  re-approves it

#### Scenario: Patch upgrade with identical or narrower capabilities upgrades cleanly
- **WHEN** a verified signed upgrade keeps the exact same or narrower
  Capability Bill
- **THEN** the upgrade commits atomically without requiring re-escalation
- **AND** `q.lock` updates to the new signed `tree_sha256`

### Requirement: Manual upgrades and Agent-initiated package actions enforce prompt-injection defenses
Manuals under `/man` SHALL remain non-authoritative knowledge. Materialization
SHALL reject disallowed control characters and Unicode bidirectional override
sequences in `/man` files and expose diffs on upgrade. Agents MAY `search`,
`inspect`, and `stage` remote packages, while committing untrusted packages or
widening grants SHALL require explicit human confirmation.

#### Scenario: Manual containing Unicode bidi override characters is rejected
- **WHEN** a package revision includes a `/man` markdown file containing
  Unicode bidirectional override characters
- **THEN** materialization fails closed with a text-hygiene diagnostic
- **AND** no revision is published into the catalog

#### Scenario: Agent stages a user-requested package but cannot silently install or enable it
- **WHEN** a user asks Alan to install a remote package from a Tap and the
  Agent runs `q stage <tap>/<pkg>`
- **THEN** Package Service fetches through the isolated Fetcher, verifies
  signatures, computes the Capability Bill, and raises a human confirmation
  request
- **AND** the package is neither committed nor activated until the human
  explicitly approves

## MODIFIED Requirements

### Requirement: Install sources are explicit namespace snapshots
`q install` and `q upgrade` SHALL accept either an explicit absolute readable
local path in the caller's namespace or a verified signed-Tap reference fetched
strictly by an isolated network-only Fetcher with zero Host reads, zero
credentials, bounded staging, and zero `postinstall` execution. Ambient Host
directories, unsigned raw URLs, raw Host paths, credentials, and VCS metadata
SHALL remain rejected.

#### Scenario: Host content is installed
- **WHEN** a user authorizes a Host Mount at `/mnt/import` and runs
  `q install /mnt/import/package`
- **THEN** `q` reads the source through its namespace
- **AND** Package Service persists an imported revision without the raw Host
  path

#### Scenario: Ambient Host directory contains Skills
- **WHEN** a workspace, AgentRoot, `.agents`, or Alan home directory contains
  `SKILL.md` but is not explicitly mounted and passed to `q`
- **THEN** Package Service does not inspect or install it

#### Scenario: Remote URL is supplied
- **WHEN** `q install` receives an unsigned raw HTTP, SSH, or Git URL outside
  registered signed Taps
- **THEN** Package Service rejects the unverified URL fail-closed
- **AND** `q` does not fetch through ambient Host network or credentials

#### Scenario: Signed remote Tap package installs through isolated Fetcher with zero postinstall
- **WHEN** a user approves installing `<tap>/<pkg>` from a verified signed Tap
- **THEN** the confined network-only Fetcher downloads bounded bytes into
  staging without reading Host files or credentials and without running any
  package script
- **AND** Package Service verifies TUF signatures and `tree_sha256` before
  atomic publication and `q.lock` update

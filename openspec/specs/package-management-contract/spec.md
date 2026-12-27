# package-management-contract Specification

## Purpose

Define Package Service as alan9's installed-package authority, including
explicit namespace source intake, System Store lifecycle, immutable revisions,
Process-scoped `/lib/pkg` projection, and the Quartermaster `q` command.
## Requirements
### Requirement: Package Service is a supervised system service

alan9 SHALL run Package Service as a required File-Server Service started and
supervised by Service Manager. Its Process SHALL publish the mountable
`/srv/package` handle and SHALL report readiness through `/proc` and `/srv`.

#### Scenario: alan9 boots successfully

- **WHEN** Service Manager completes required Boot Units
- **THEN** the Package Service Process is running under Service Manager
- **AND** `/srv/package` is present before dependent Shell or Agent Processes
  are declared ready

#### Scenario: Package Service exhausts restart policy

- **WHEN** Package Service repeatedly exits beyond its bounded restart budget
- **THEN** Service Manager reports the required unit failed
- **AND** alan9 does not claim full system readiness

### Requirement: Package Service owns its durable state

Package Service SHALL own the package subtree of the explicitly bound product
System Store, including catalog records, staged transactions, immutable
revisions, materialization manifests, and reference-retirement state. No raw
backing path SHALL be part of package identity or an Agent-visible record.

#### Scenario: Stable and dev install the same package id

- **WHEN** historical stable and dev stores contain the same package id during adoption
- **THEN** only the explicitly selected source's package records are adopted
- **AND** records from the other source are neither merged nor deleted

#### Scenario: Independent invocations install the same package id

- **WHEN** independent invocations Package Services install the same package id
- **THEN** each service updates only its explicitly bound product System Store subtree
- **AND** publication preserves transaction isolation and immutable live revisions

#### Scenario: Agent inspects package metadata

- **WHEN** an Agent reads Package Service catalog data or projected content
- **THEN** it sees package ids, revisions, exports, and alan9 paths
- **AND** it does not see the System Store backing path

### Requirement: Package Service exposes one file-native control surface

Package Service SHALL publish `/srv/package` (mounted at `/mnt/package`)
exposing `ctl`, NDJSON stream `events`, read-only `lock`, `taps/`, and
`installed/<pkg>/{manifest.json,provenance.json,binding.json,status,ctl}` plus
read-only `man/...`. Mutating commands SHALL commit on clunk, malformed or
unauthorized commands SHALL fail clunk atomically, and `status` SHALL expose
secret readiness only as opaque `{credential_id, present}` booleans.

#### Scenario: Valid command commits

- **WHEN** a caller writes one valid request document to `/mnt/package/ctl` or
  `/mnt/package/installed/<pkg>/ctl` and clunks the fid
- **THEN** Package Service commits exactly one atomic catalog or binding change
- **AND** subscribers reading `/mnt/package/events` receive the corresponding
  NDJSON event while the matching result remains queryable

#### Scenario: Client inspects an installed package and reads its manual over aP

- **WHEN** a caller mounted at `/mnt/package` reads
  `/mnt/package/installed/github-fileserver/manifest.json`, `binding.json`,
  `status`, and a file under `man/`
- **THEN** each file returns authoritative JSON or UTF-8 manual content over
  `aP`
- **AND** `status` includes secret readiness booleans without exposing raw
  tokens or Host Store paths

#### Scenario: Invalid command is written

- **WHEN** a caller writes an unknown, malformed, oversized, or duplicate
  request document
- **THEN** clunk fails
- **AND** catalog, revision, and binding state remain unchanged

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

### Requirement: Source snapshots are bounded and confined

Package Service SHALL reject absolute entries, parent traversal, duplicate
normalized paths, special files, excessive file counts, excessive per-file
size, and excessive total bytes before publication.
Snapshot entries SHALL represent regular files only. A source File-Server
adapter SHALL reject walking or reading a symbolic link without following its
target, and `q` SHALL abort the import on that rejection rather than serialize
dereferenced target bytes. Snapshot import SHALL preserve executable metadata
reported by the source File-Server. VCS control metadata SHALL not enter an
installed revision.

#### Scenario: Source symlink escapes its tree

- **WHEN** the selected source tree contains a symbolic link, whether its
  target is inside or outside the selected subtree
- **THEN** the source adapter does not expose target bytes through that entry
- **AND** `q` fails the import before catalog publication

#### Scenario: Source includes a Git control directory

- **WHEN** an imported tree contains `.git` metadata
- **THEN** that metadata is excluded from the snapshot and projection
- **AND** clone-local credentials cannot enter package content

### Requirement: Package ids and revisions are deterministic

Package ids SHALL be 1–64 ASCII bytes matching
`[a-z0-9]+(?:-[a-z0-9]+)*` and SHALL be compared byte-for-byte without case
folding or Unicode normalization. `q` SHALL derive the default id from the
source leaf name or validate an explicit `--name` without normalizing an
invalid value. A revision SHALL be a deterministic fingerprint of normalized
imported bytes, metadata, and materializer version.

#### Scenario: Source leaf is not a canonical package id

- **WHEN** `q install` derives a leaf containing uppercase, Unicode,
  separators, repeated dashes, or more than 64 bytes
- **THEN** installation fails before publication
- **AND** the diagnostic asks for a canonical explicit `--name`

#### Scenario: Different source occupies the derived id

- **WHEN** install derives an id already occupied by different content
- **THEN** install fails before write and asks for another explicit name

#### Scenario: Identical source is installed twice

- **WHEN** package id and fingerprint already match the current revision
- **THEN** install succeeds idempotently
- **AND** no duplicate revision or catalog mutation is created

### Requirement: Materialization exports ordinary Skill packages

A v0 distribution package SHALL export zero or more ordinary directory-backed
Skill packages. Package Service SHALL preserve native `SKILL.md` instruction
content, convert supported command-style Markdown with a versioned Alan adapter
preamble, reject ambiguous or duplicate Skill ids, and record all generated
and exported files in its materialization manifest.

An explicitly named portable Skill directory with a valid root `SKILL.md`
SHALL be installable without an Alan-specific manifest. Package Service SHALL
adopt the complete confined directory as one distribution package, derive the
existing normalized runtime Skill id from the source directory name, and SHALL
NOT mutate the source or recursively infer additional exports beneath that
portable root.

#### Scenario: Native Skill package is imported

- **WHEN** a confined source subtree contains a valid `SKILL.md`
- **THEN** its Skill package is exported without rewriting `SKILL.md`
- **AND** its relative package assets remain readable in the installed revision

#### Scenario: Bare portable Skill is installed

- **WHEN** the selected source root has one valid root `SKILL.md` and no Alan
  package manifest
- **THEN** Package Service installs it as one native Skill export
- **AND** no Alan-specific file is required in or written to the source

#### Scenario: Command-style Skill is imported

- **WHEN** a supported `skills/<name>.md` source is materialized
- **THEN** Package Service emits one directory-backed Skill package
- **AND** the original body follows a versioned Alan adapter preamble verbatim

#### Scenario: Package contains helper scripts

- **WHEN** a materialized Skill references package-local scripts or `bin/`
  content
- **THEN** the files may remain readable package assets
- **AND** v0 does not register or execute them as alan9 Tools

### Requirement: Compatibility gaps remain visible

Package Service SHALL record unsupported Tool and runtime-capability
requirements as typed availability issues consumed by the existing Skill
resolution machinery. It MUST NOT silently emulate, delete, or weaken an
unsupported requirement.

#### Scenario: Foreign web capability is required

- **WHEN** a materialized Skill declares a web capability unavailable in its
  Agent Process
- **THEN** the Skill remains installed but unavailable
- **AND** package and Skill inspection identify the missing capability

### Requirement: Installed content is projected by explicit reference

Installing a package SHALL NOT itself grant runtime process, mount, network, credential, or Tool execution access. At Process creation, an explicit package reference SHALL resolve to one immutable revision handle projected read-only at `/lib/pkg/<package-id>`. Unreferenced installed packages SHALL be absent from that Process namespace. Knowledge-only (`SkillsOnly`) Root bindings MAY attach read-only `skills/` manuals to `/lib/pkg/<package-id>` without projecting executables, starting MCP servers, or launching file servers, while active runtime bindings (`Active`) explicitly enable those runtime capabilities according to Process/Operator grants. Before capability-view assembly, Process launch SHALL reject duplicate runtime Skill ids across the complete selected installed-package and explicit-descriptor set. Packages with colliding Skill ids MAY remain installed when they are not selected together. The package reference SHALL retain its File-Server handle for namespace and descriptor reads. Package Store backing MUST NOT enter Host Mount grants, native Tool authority, Agent metadata, or loader identity.

#### Scenario: Selected packages export the same runtime Skill id

- **WHEN** one Process launch selects two package or descriptor roots whose
  Skill ids normalize to the same runtime id
- **THEN** launch fails before Agent capability assembly
- **AND** neither package is made ambient or silently given precedence

#### Scenario: Process receives a package reference

- **WHEN** a parent or Boot Unit creates a Process with a valid installed
  package reference
- **THEN** the referenced revision is readable at `/lib/pkg/<package-id>`
- **AND** only manifest-selected or binding-selected Skill roots enter Agent capability resolution

#### Scenario: Process omits a package reference

- **WHEN** a package exists in the product Package Service catalog without a Root binding or explicit Process reference
- **THEN** the Process cannot read `/lib/pkg/<package-id>`
- **AND** its Agent capability view does not contain that package's Skills

#### Scenario: Process attempts to write package content

- **WHEN** a Process opens a projected package file for write
- **THEN** the namespace denies the operation

#### Scenario: Agent Runtime loads a referenced Skill

- **WHEN** Agent Runtime Service resolves a manifest-selected Skill from a
  package reference
- **THEN** it reads the Skill and package resources through namespace/aP
- **AND** no Package Store Host path or Host Mount grant is created

### Requirement: Package references are immutable Process authority

A resolved package reference SHALL identify an immutable revision. Upgrade or
uninstall SHALL affect future resolution but SHALL NOT rewrite an already
running Process namespace or capability view.

#### Scenario: Package is upgraded while an Agent runs

- **WHEN** Package Service publishes a new current revision
- **THEN** the running Agent keeps its referenced old revision
- **AND** a newly created Agent can resolve the new current revision

#### Scenario: Child inherits package authority

- **WHEN** a parent Process creates a child without changing package mounts or
  descriptors
- **THEN** the child inherits the parent's package-reference snapshot
- **AND** it gains no other installed package

### Requirement: First-party Skills are preinstalled packages

alan9 SHALL seed first-party Skill trees as deterministic, ordinary
preinstalled Package Service packages. The Root Agent Process Boot Unit SHALL
reference them explicitly. Agent Execution Engine MUST NOT append a separate
compiled-in built-in package set during capability resolution. Trusted product
boot code MAY explicitly retire obsolete preinstalled packages through Package
Service. Retirement SHALL preserve operator packages and live revision leases
while preventing new resolution, and SHALL be idempotent.

#### Scenario: Empty channel boots after installation

- **WHEN** an old installation selects an empty historical channel store
- **THEN** the current product does not seed or open that channel as an active identity
- **AND** it requires the explicit migration or canonical product startup path

#### Scenario: Empty product store boots after installation

- **WHEN** Package Service opens an empty product store
- **THEN** it seeds the current first-party package revisions idempotently
- **AND** Root Agent references resolve through the ordinary package path

#### Scenario: Capability view is assembled

- **WHEN** Agent Execution Engine builds the Root Agent capability view
- **THEN** every first-party Skill came from an explicit Package Service
  reference
- **AND** no `builtin_capability_packages()` bypass adds another copy

#### Scenario: Product upgrade retires a preinstalled package

- **WHEN** boot explicitly retires a previously seeded product-owned package
- **THEN** new resolution and acquisition fail after the retirement commits
- **AND** live references in any invocation retain their immutable content until release
- **AND** operator-installed records with the same ID are unchanged
- **AND** repeated retirement is a no-op

### Requirement: Quartermaster is an alan9 command

alan9 SHALL bind `q` at `/bin/q`. Alan Shell SHALL launch it as an ordinary
Process through `/proc/clone` and render its output from
`/proc/<pid>/io/output`.
Package-specific command semantics SHALL stay out of Alan Shell.

#### Scenario: User lists packages in Alan Shell

- **WHEN** the user runs `q list`
- **THEN** Alan Shell resolves `/bin/q`, spawns a Process, and waits for its exit
- **AND** the output is derived from Package Service catalog data

#### Scenario: Package Service is unavailable

- **WHEN** `/bin/q` cannot reach the Package Service handle
- **THEN** the `q` Process exits non-zero with a bounded diagnostic
- **AND** Alan Shell remains attached to alan9

### Requirement: Package lifecycle is atomic and exact

`q install`, `q upgrade`, and `q uninstall` SHALL stage and validate all state
before atomically changing the current catalog. Upgrade SHALL require a new
explicit namespace source. Uninstall SHALL remove future resolution
immediately, retain revisions while live references exist, and delete managed
content after the final reference is released. Preinstalled packages SHALL not
be operator-uninstallable in v0.

#### Scenario: Upgrade source is unchanged

- **WHEN** `q upgrade` imports the current fingerprint
- **THEN** it reports an idempotent no-op
- **AND** the current revision and catalog generation do not change

#### Scenario: Upgrade fails validation

- **WHEN** a new source snapshot fails materialization or integrity checks
- **THEN** the previous current revision remains resolvable
- **AND** no partial new revision is published

#### Scenario: Installed package has live references

- **WHEN** `q uninstall` removes a package that running Processes reference
- **THEN** future resolution fails and the package reports `retiring`
- **AND** referenced immutable content remains until the last reference closes

#### Scenario: Preinstalled package is uninstalled

- **WHEN** an operator invokes `q uninstall` for a first-party preinstalled
  package
- **THEN** the command fails without changing the catalog

### Requirement: Embedded seeding does not accumulate per-process source copies
First-party package seeding SHALL use the ordinary validated snapshot and immutable revision contract without persistent per-process Host source copies. Enumeration of package identities MUST NOT write files. Exported bytes, identities, filtering and digest semantics SHALL remain equivalent to the existing package contract.

#### Scenario: Repeated product invocations seed unchanged Skills
- **WHEN** many invocations seed the same embedded first-party content
- **THEN** they reuse the owning Package Service's deterministic revisions
- **AND** no new PID-keyed Skill extraction directory remains

#### Scenario: Embedded content violates snapshot constraints
- **WHEN** embedded entries exceed package limits or contain invalid paths or duplicate identities
- **THEN** ordinary snapshot validation rejects them before publication
- **AND** trusted origin does not bypass validation

#### Scenario: Consumers request package identities
- **WHEN** boot constructs references from preinstalled package IDs
- **THEN** enumeration does not materialize another Host directory tree

### Requirement: Independent Package Services share product storage safely
Independent Package Services SHALL serialize shared product-store operations and observe committed state. Live revision references across instances SHALL prevent reclamation; startup recovery SHALL remove only references belonging to exited operating-system processes.

#### Scenario: Concurrent instances retain and retire package revisions
- **WHEN** multiple Package Services open and operate on the same explicitly bound product store
- **THEN** Independent alan9 instances SHALL be able to open the same product Package Service store.
  Catalog reads and mutations SHALL observe the latest committed catalog and serialize against
  other store operations. A live revision reference in any instance SHALL prevent upgrade,
  uninstall or another instance's startup recovery from reclaiming that revision. Releasing the
  final live reference SHALL permit retirement. Store startup recovery SHALL discard abandoned
  references whose owning operating-system process has exited, without discarding surviving
  ones.

#### Scenario: Two instances update the same store
- **WHEN** two Package Services install different packages concurrently
- **THEN** the committed catalog contains both packages
- **AND** both services read the same latest catalog

#### Scenario: Another instance retains an old revision
- **WHEN** one instance upgrades or uninstalls a package referenced by another
- **THEN** the other instance can still read its immutable revision
- **AND** opening another service does not reclaim that live revision
- **AND** releasing the final reference permits retired content to be removed

#### Scenario: A referencing process exits without cleanup
- **WHEN** a Package Service opens the store after a referencing process exits
  without releasing its reference through normal cleanup
- **THEN** startup recovery removes the abandoned reference and finalizes eligible
  retirement while preserving references still held by other live processes

### Requirement: Quartermaster manages one composable Package model

Package Service SHALL manage one immutable, content-addressed `Package` model
whose `schema_version = 2` manifest composes `manuals`, `commands`, `services`
(`ap` or `mcp`), and `llm_drivers` under one atomic lifecycle. Package Service
SHALL normalize `schema_version = 1` manifests, bare `SKILL.md` / `commands/*.md`
trees, and `mcp.json` imports at the edge, while keeping external Alan Apps and
peer mounts outside Package Service.

#### Scenario: Single package exports manuals, commands, and a fileserver together

- **WHEN** an operator installs a v2 package declaring `manuals`, a `commands`
  CLI entry, and an `ap` `services` entry in one `alan-package.toml`
- **THEN** Package Service catalogs one immutable revision containing all three
  facets under a single package ID
- **AND** uninstalling or upgrading that package transitions all three facets
  atomically

#### Scenario: Legacy v1 manifest and bare SKILL.md normalize into unified packages

- **WHEN** an operator installs a `schema_version = 1` package or a bare
  directory containing only `SKILL.md`
- **THEN** Package Service materializes it into the unified `Package` model
  without mutating the source directory
- **AND** a bare `SKILL.md` package exposes a `manuals` facet with zero runtime
  commands or services

#### Scenario: External app mount stays outside Package Service

- **WHEN** an independent Alan App such as Slowpage exports `/mnt/slowpage`
  over its own `aP` Unix socket
- **THEN** `/mnt/slowpage` is managed through the Namespace mount layer rather
  than registered as a Package Service catalog entry

### Requirement: Unified capability index projects enabled package manuals and services into /mnt/catalog

When packages are bound in `manuals` or `active` state, alan9 SHALL project
their 1-line synopses and namespace entrypoints (`/man/<pkg>`, `/bin/<cmd>`,
`/mnt/<id>`) into `/mnt/catalog` without injecting full manual bodies or MCP
tool schemas into startup system prompts. Agents SHALL read full manuals and
schemas on demand through their Process namespace.

#### Scenario: Enabled packages appear concisely in /mnt/catalog without prompt bloat

- **WHEN** multiple packages providing manuals, CLI commands, and services are
  enabled on Root
- **THEN** `/mnt/catalog` lists each package's 1-line summary and namespace
  entrypoints
- **AND** startup prompt construction does not inline full manual text or MCP
  JSON schemas

### Requirement: Fileserver packages run as confined external aP services
A `fileserver` package SHALL declare an aP-speaking service executable, wire
transport (`stdio` or `unix_socket`), and service identifier. Installation MUST
NOT start its process or grant mounts or credentials. When started under Service
Manager, it SHALL run inside OS confinement, speak aP wire framing at
`/srv/<id>`, and enforce explicit `ReadOnly` or `ReadWrite` mount access while
keeping credentials with Host adapters.

#### Scenario: Installing a fileserver package grants no runtime process or mount
- **WHEN** an operator installs a valid `fileserver` package through `q install`
- **THEN** Package Service catalogs the immutable package revision
- **AND** no service process is started, `/srv/<id>` is not yet published, and no Host credential or mount authority is added

#### Scenario: Explicit mount binds a confined fileserver handle with enforced access
- **WHEN** an operator or authorized workflow starts and mounts a `fileserver` package with `ReadOnly` access at `/mnt/<id>`
- **THEN** Service Manager runs the service inside OS confinement connected over aP wire transport and publishes `/srv/<id>`
- **AND** read/walk operations succeed while mutating writes through the `ReadOnly` mount fail closed

#### Scenario: Fileserver package requests ungranted Host network or file access
- **WHEN** a confined `fileserver` service attempts outbound access or Host reads outside its explicit launch grants
- **THEN** the OS confinement or Host adapter denies the operation without expanding authority

### Requirement: Installation grants no authority
Installing a package SHALL NOT add a mount, credential, network right, approval or
standing delegation. Attaching Companion Skills (`SkillsOnly`) by default during
`q install` exposes only immutable read-only instructions to Root while keeping
executable, MCP, fileserver, network, and Host mount authority disabled until
explicit activation. Any effect a package causes SHALL pass through Agent Runtime
governance and existing grants.

#### Scenario: A tool package is installed
- **WHEN** a `tool` package is installed
- **THEN** its executable is absent from `/bin` until explicitly enabled or referenced
- **AND** any Companion Skills under `skills/` are readable without granting execution authority

#### Scenario: A fileserver package with companion skills is installed via q
- **WHEN** the operator runs `alan q install <path>` on a `fileserver` package containing `skills/*/SKILL.md`
- **THEN** Package Service catalogs the immutable revision and attaches its read-only Companion Skills to Root by default unless `--catalog-only` is passed
- **AND** no fileserver process is started, `/srv/<id>` is not published, and network/mount grants remain disabled until explicit `alan q enable`

### Requirement: MCP packages run as governed Processes

Any package service declaring `protocol = "mcp"` SHALL run its server as a
confined Process projected exclusively through `mcp2fs` at `/mnt/mcp/<id>/`,
with direct prompt-injected MCP tool registration retired. Its calls SHALL pass
through Alan's unified action policy, and floating runners (`npx`, `uvx`,
`bunx`, `pip`) SHALL carry an explicit `unpinned_runner` risk flag in package
status.

#### Scenario: An MCP server proposes an out-of-grant write

- **WHEN** an MCP tool call submitted via `/mnt/mcp/<id>/call` would write
  outside the granted mounts
- **THEN** it is denied or escalated exactly as a native Tool call would be

#### Scenario: Imported MCP server mounts exclusively via mcp2fs

- **WHEN** an operator imports an `mcp.json` server and activates the package
  with `access = read_only`
- **THEN** the server mounts at `/mnt/mcp/<id>/` with zero startup prompt tool
  injection
- **AND** reading `tools/<name>/schema.json` succeeds while writing `call` fails
  closed until `access = read_write` is explicitly granted

#### Scenario: Floating npx or uvx MCP command is flagged as unpinned

- **WHEN** an operator imports an `mcp.json` entry whose command invokes
  `npx -y` or `uvx`
- **THEN** Package Service records the `unpinned_runner` risk flag on the
  materialized revision and surfaces it in `/mnt/package/installed/<pkg>/status`

### Requirement: Provider packages register protocol adapters only

A package `llm_drivers` facet SHALL register wire-protocol presets backed by
all five built-in `ProtocolDriver`s (`openai_responses`, `openai_chat`,
`anthropic_messages`, `gemini_generate_content`, `decisions_native`), while
custom backends MAY ship as `ap` `services` FileServers. Credentials SHALL
remain with Host adapters and Connection Service SHALL own profile metadata.

#### Scenario: A provider package is used by a profile

- **WHEN** a profile selects an installed provider protocol
- **THEN** the credential reference resolves through the Host adapter
- **AND** the package holds no secret

#### Scenario: Driver facet targeting decisions_native validates cleanly

- **WHEN** a package declares an `llm_drivers` entry with
  `protocol = "decisions_native"` or `protocol = "gemini_generate_content"`
- **THEN** manifest validation accepts the driver and registers its preset for
  Connection Service without embedding any secret

#### Scenario: Package declares an unknown wire protocol

- **WHEN** an `llm_drivers` entry names a wire protocol outside the five
  built-in `ProtocolDriver`s
- **THEN** installation fails closed with a diagnostic directing custom backends
  to use an `ap` `services` FileServer

### Requirement: Quartermaster imports multi-skill community bundles cleanly
Quartermaster `q install` SHALL materialize explicit namespace snapshots of third-party multi-skill bundles by accepting `commands/*.md` alongside `skills/`, preserving shared read-only asset folders (`playbooks/`, `references/`), ignoring unknown frontmatter keys safely, and never scanning ambient Host directories or accepting remote URLs.

#### Scenario: Installing a multi-skill community repository snapshot
- **WHEN** an operator authorizes a namespace mount and runs `alan q install /mnt/import/pstack` on a bundle containing `skills/*/SKILL.md`, `commands/*.md`, shared `playbooks/`, and custom frontmatter fields
- **THEN** Package Service materializes all valid skills and shared read-only assets into `/lib/pkg/<pkg>/`
- **AND** unknown frontmatter keys do not fail installation or grant extra runtime authority

#### Scenario: Ambient host skill directories and remote URLs remain rejected
- **WHEN** `q install` receives a remote URL or an unmounted ambient Host directory contains `SKILL.md`
- **THEN** Package Service rejects the remote URL and ignores the unmounted Host directory

### Requirement: Tool packages support thin argv forwarding with network domains and secret references
Tool package manifests SHALL allow thin `argv` forwarding (`arguments = "argv"`) via direct process execution without a shell, reuse `network_domains` validation when `allow_network = true`, and declare named `required_secrets` or `required_adc` references while rejecting raw credentials in manifests.

#### Scenario: Installing a tool package with network domains and secret refs grants no authority
- **WHEN** an operator runs `alan q install` on `gemini-api` or `colab-compute`
- **THEN** only read-only Companion Skills attach in `SkillsOnly` mode
- **AND** tool execution and network egress remain disabled until explicit `alan q enable` or `--package` activation

#### Scenario: Tool manifest containing a raw secret or empty network domain allowlist is rejected
- **WHEN** a tool manifest sets `allow_network = true` with an empty `network_domains` list or embeds raw credential strings instead of a `credential_id` reference
- **THEN** manifest validation fails closed before materialization

### Requirement: System Store Root Package Bindings separate knowledge attachment from runtime activation

Package Service SHALL maintain versioned Root bindings across exactly three
states—`catalog`, `manuals`, and `active`—migrating legacy `skills_only`,
`mcp2fs`, and `mcp2fs_calls` records deterministically. Manual ID collisions
SHALL fail closed, uninstall SHALL clean up bindings, and `--ephemeral` runs
passing `--package` or `--fileserver` SHALL isolate bindings to those named
packages only.

#### Scenario: Explicit enable activates a fileserver with least-privilege defaults

- **WHEN** an operator runs `alan q enable github-fileserver` without
  escalation flags
- **THEN** the Root binding transitions from `manuals` (or `catalog`) to
  `active` with `ReadOnly` access and `allow_network = false` unless explicitly
  granted
- **AND** `alan q disable github-fileserver --keep-manuals` (or `--keep-skills`)
  revokes runtime activation while keeping read-only `/man` manuals attached

#### Scenario: Ephemeral workflow invocation isolates package bindings

- **WHEN** an automated run invokes
  `alan -p ... --ephemeral --fileserver github-fileserver:rw:net`
- **THEN** only the explicitly requested package and fileserver grant are bound
  into that invocation
- **AND** unrelated interactive Root bindings are excluded from the isolated run

#### Scenario: Legacy root-bindings.json migrates deterministically

- **WHEN** Package Service opens a store containing legacy `skills_only`,
  `mcp2fs`, and `mcp2fs_calls` entries
- **THEN** `skills_only` maps to `manuals`, `mcp2fs` maps to `active`
  (`read_only`), and `mcp2fs_calls` maps to `active` (`read_write`) without
  broadening authority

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


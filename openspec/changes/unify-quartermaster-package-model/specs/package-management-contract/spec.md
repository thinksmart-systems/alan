## ADDED Requirements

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

## MODIFIED Requirements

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

## REMOVED Requirements

### Requirement: Quartermaster is one extension hub with five package kinds
**Reason**: Mutually exclusive package kinds (`skill`, `mcp`, `tool`,
`provider`, `fileserver`) prevented packages from combining manuals, commands,
and services naturally and forced UI/CLI fragmentation.
**Migration**: Use composable v2 package facets (`manuals`, `commands`,
`services`, `llm_drivers`) under `Quartermaster manages one composable Package
model`, while retaining edge import for v1 manifests.

### Requirement: Non-skill Quartermaster packages MAY export Companion Skills
**Reason**: "Companion Skills" was a special-case workaround required only
because `skill` was separated from other package kinds.
**Migration**: Any package may include a `manuals` facet alongside `commands`,
`services`, or `llm_drivers` under the unified `Package` model.

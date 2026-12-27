# Unified Quartermaster Package Model, First-Class Desktop App, and Signed Remote Distribution

Status: Implemented, 2026-12-27 (merged via PRs [#1582](https://github.com/thinksmart-systems/alan/pull/1582), [#1584](https://github.com/thinksmart-systems/alan/pull/1584), and [#1600](https://github.com/thinksmart-systems/alan/pull/1600); OpenSpec changes synchronized and archived). Amends
[ADR-0030](0030-quartermaster-package-management.md),
[ADR-0061](0061-terminal-native-os-boundary-quartermaster-and-first-party-providers.md) Section 3,
[ADR-0064](0064-file-tree-native-alan-gui-direction.md),
[ADR-0067](0067-plan9-fileserver-containers-and-nsh-live-apps.md), and
[ADR-0068](0068-personal-computing-and-composable-intelligence.md); preserves
[ADR-0024](0024-plan9-kernel-model.md),
[ADR-0050](0050-host-mount-service-owns-host-file-grants.md),
[ADR-0051](0051-connection-service-owns-profiles-host-adapters-own-secrets.md),
[ADR-0052](0052-packages-have-no-implicit-host-directory-sources.md),
[ADR-0055](0055-agent-machine-composes-typed-capabilities.md),
[ADR-0065](0065-file-native-provider-accounts-quotas-and-routing.md),
[ADR-0069](0069-app-fileserver-and-thin-ap-client.md), and
[ADR-0073](0073-workstation-host-personal-root-and-reverse-terminal.md).
Canonical contracts are synchronized in `openspec/specs/` and all three delivery
changes are archived with verification records under `openspec/changes/archive/`.

## Problem

Alan's kernel and runtime already follow UNIX and Plan 9 composition—per-Process
namespaces, `/bin`, `/man`, `/lib`, `/srv`, `/mnt`, `/mnt/llm` (`alan-llmfs`),
`/mnt/mcp` (`mcp2fs`), and app-exported `aP` FileServers such as Slowpage's
`/mnt/slowpage`. Above that substrate, however, Quartermaster (`q`) and the GUI
Settings sidebar drifted into fragmented, non-UNIX abstractions:

1. **Mutually exclusive five-kind taxonomy**: `alan-package.toml` forces every
   package to declare exactly one `kind` (`skill`, `mcp`, `tool`, `provider`,
   or `fileserver`). Reality immediately broke this split: `fileserver` and
   `tool` packages all needed instructional documentation, forcing a bolted-on
   "Companion Skills" side door, four special-case `RootBindingMode` values
   (`SkillsOnly`, `Mcp2fs`, `Mcp2fsCalls`, `Active`), and kind-specific flag
   conflicts in `alan q enable`. Meanwhile, `q`'s provider manifest validation
   drifted behind [ADR-0065](0065-file-native-provider-accounts-quotas-and-routing.md)'s
   five built-in `ProtocolDriver`s, omitting `gemini_generate_content` and
   `decisions_native`.
2. **Legacy prompt-bloat MCP path and unpinned runners**: Direct prompt-injected
   MCP tool registration still coexists alongside `mcp2fs`. Worse, the GUI's
   `mcp.json` quick-add encourages `"command": "npx", "args": ["-y", ...]` with
   an install-time network toggle, which bypasses package integrity by pulling
   unpinned code on every run.
3. **Fragmented, misplaced GUI surfaces**: `Settings → EXTENSIONS` splits
   Quartermaster across `MCP Servers` and a minimal read-only `Skills & Packages`
   list, shells out through CLI subprocesses (`cli_bridge.rs`) instead of reading
   `/srv/package` over `aP`, lacks install, manual-reading, permission, and
   secret-binding workflows, and misclassifies non-extensions—`Memory` (user and
   system data at `/mnt/mem`) and `Integrations` (outbound external-client setup
   for Codex, Antigravity, and CLI symlinks)—as extensions.
4. **No secure remote distribution**: `q install` accepts local directories
   only. Meanwhile, ad-hoc AI skill registries (`curl | sh` installers, mutable
   Git branches, unsigned centralized indexes) repeatedly suffer rug pulls,
   typosquatting, install-time arbitrary code execution, silent permission creep
   on upgrade, and prompt-injection payloads hidden inside plain documentation.

## Decisions

### 1. One Composable `Package` Model (Retiring Mutually Exclusive `kind`)

Quartermaster manages a single core abstraction—an immutable, content-addressed
**Package**—rather than five separate extension species. A package's identity is
defined by its content fingerprint and provenance; what it provides is declared
through **composable standard UNIX/Plan 9 namespace contributions** in
`alan-package.toml` v2:

| Facet | Namespace Projection | Replaces | Semantics |
| --- | --- | --- | --- |
| `manuals` | `/man/<pkg>/...` (RO) | `skill` and Companion Skills | Structured manuals, playbooks, workflows, and evaluation rubrics. Harness indexes only a 1-line synopsis and path into `/mnt/catalog`; Agents read `/man` or `<cmd> --help` on demand. |
| `commands` | `/bin/<cmd>` | `tool` | Confined `argv` executables with `--help`, declared `network_domains`, and Host Store `required_secrets` / `required_adc` references. |
| `services` | `/srv/<id>` → `/mnt/<id>` | `fileserver`, `mcp`, custom inference/decision engines | Confined, Service-Manager-supervised FileServers. `protocol = "ap"` speaks native `aP` (including custom `/mnt/llm`-compatible generation or decision servers); `protocol = "mcp"` bridges strictly through `mcp2fs` at `/mnt/mcp/<id>`. |
| `llm_drivers` | `/mnt/llm/drivers/...` | `provider` | Optional thin wire-protocol preset registration synchronized with all five built-in `ProtocolDriver`s (`openai_responses`, `openai_chat`, `anthropic_messages`, `gemini_generate_content`, `decisions_native`). Credentials and routing stay in Connection Service / Host Store. |
| *(Reserved)* `views` | `.nshpkg` Live App Tile view | Phase 8 Live Apps | Reserved for [ADR-0067](0067-plan9-fileserver-containers-and-nsh-live-apps.md) Phase 8 once resumed (remains paused; no speculative view schema before exit): runtime-installable Tile views use `nsh 0.10.0`'s `nsh publish --extension` / `nsh-package` `.nshpkg` substrate running in per-Tile isolated `nsh-js` QuickJS contexts over an `nshm` build-time shared module base (`HostProfile`). |

Key rules:

- **Ecosystem compatibility at the edge, UNIX/Plan 9 purity at the core**:
  - `q install` remains backwards-compatible with v1 `alan-package.toml` manifests
    and automatically normalizes bare portable `SKILL.md` / `commands/*.md`
    directories into `manuals`-only packages.
  - `mcp.json` becomes a pure edge importer that normalizes server definitions
    into ordinary packages with `services` (`protocol = "mcp"`).
  - End users may still ask Alan colloquially to "install a skill" or "import an
    `mcp.json`"; `q` translates those inputs into the single package model
    without maintaining parallel extension ontologies.
- **Unified three-state activation lifecycle**: Replace the four special-case
  `RootBindingMode` variants (`SkillsOnly`, `Mcp2fs`, `Mcp2fsCalls`, `Active`)
  with three uniform binding states:
  1. **`catalog`**: Installed and verified in Package Store; **zero authority**,
     nothing projected into any namespace.
  2. **`manuals`**: Read-only `/man/<pkg>` projected and indexed; zero
     executables, services, network access, or secrets activated.
  3. **`active`**: Explicit runtime activation with least-privilege grants
     (`access = read_only | read_write`, `allow_network` strictly bounded to
     manifest `network_domains`, verified Host Store `required_secrets` /
     `required_adc` bindings, and per-Workstream `allowed_mounts` isolation).

### 2. Mandatory `mcp2fs` Projection and Unpinned-Runner Governance

- **Single MCP runtime path**: Retire direct prompt-injecting MCP tool
  registration completely. Every imported MCP server mounts on demand via
  `mcp2fs` at `/mnt/mcp/<id>/` (`README`, `status`, `tools/<name>/schema.json`,
  `call`, `events`) with zero startup system-prompt bloat.
- **Uniform service access control**: `read_only` mounts permit discovery
  (`README`, `status`, `tools/*/schema.json`) while failing closed on `call`
  writes; `read_write` mounts permit `call` writes gated by Alan's unified
  action policy, effect correlation, and HITE Yield approval.
- **Contain `npx`/`uvx` floating runners**: Native `q` packages deliver
  self-contained, hash-verified artifacts that run without runtime package
  downloads. When importing legacy `mcp.json` definitions referencing external
  runners (`npx`, `uvx`, `bunx`, `pip`), `q` SHOULD prefer version-pinned
  stage-time materialization (offline at runtime); any entry that cannot be
  pinned MUST carry an explicit, non-dismissible `unpinned_runner` risk marker
  in `/mnt/package` status and the `Quartermaster` UI.

### 3. Single-Authority Separation: `q` Owns Packages, `Namespace` Owns Live Mounts

Preserving [ADR-0068](0068-personal-computing-and-composable-intelligence.md)
Decision 6 (single authority per domain):

- **Quartermaster (`q`) owns only packages installed and managed by Package
  Service** (`/srv/package`).
- **External vertical Alan Apps and peer mounts stay outside `q`**: Independent
  native apps exporting their own `aP` sockets (`Slowpage.app` at
  `/mnt/slowpage`, `M3.app`, `Cadio.app` per
  [ADR-0069](0069-app-fileserver-and-thin-ap-client.md)) and remote peer or
  reverse-terminal mounts (`/mnt/peer/*`, `/mnt/term/*` per
  [ADR-0072](0072-single-instance-host-and-alan-anywhere.md) and
  [ADR-0073](0073-workstation-host-personal-root-and-reverse-terminal.md)) own
  their own lifecycles and self-document inside their exported `aP` trees (for
  example `/mnt/slowpage/README`). They are inspected and managed in the
  `Namespace` view alongside `q`-supervised `/mnt/<id>` mounts rather than being
  conflated into Package Service.

### 4. Full Plan 9 `/srv/package` (`/mnt/package`) `aP` File Tree

Upgrade `Package Service` from four flat files (`catalog`, `status`, `ctl`,
`result`) to a structured, inspectable `aP` tree so `/bin/q`, the
`Quartermaster` desktop tile, and authorized Agents share one authoritative
interface—retiring `apps/alan-gui`'s CLI-subprocess `cli_bridge.rs` package
wrappers:

```text
/mnt/package/
├── ctl                             # RW (commit-on-clunk): install | stage | upgrade | uninstall | tap | sync | verify
├── events                          # Stream (NDJSON): install, upgrade, binding, tap, and service status changes
├── lock                            # RO: canonical q.lock content-addressed lock table
├── taps/
│   └── <tap>/
│       ├── meta.json               # RO: tap URL, trust tier, root/targets key fingerprints, last verified timestamp
│       ├── index.json              # RO: signed package catalog exposed by this tap
│       └── status                  # RO: sync & signature verification status
└── installed/
    └── <pkg>/
        ├── manifest.json           # RO: normalized v2 manifest, contributed facets, declared capability bill
        ├── provenance.json         # RO: tap, version, source URL, commit, tree_sha256, signer/attestation
        ├── binding.json            # RO: catalog | manuals | active, ro/rw, allow_network, allowed_mounts defaults
        ├── status                  # RO: state (installed|retiring), active ref count, risk flags, secret readiness (bool only)
        ├── man/...                 # RO: directly readable package manuals
        └── ctl                     # RW (commit-on-clunk): enable | disable | upgrade | uninstall
```

Secret values never enter `/mnt/package` or manifests. `status` reports only
opaque `{credential_id, present: bool}` readiness; setting or rotating a secret
remains strictly on the Host Store adapter boundary (`SecretStore` / OAuth).

### 5. First-Class `Quartermaster` and `Memory` Desktop Apps + Lean `Settings`

Within `Alan.app`'s continuous `rio`-style desktop
([ADR-0064](0064-file-tree-native-alan-gui-direction.md),
[ADR-0067](0067-plan9-fileserver-containers-and-nsh-live-apps.md)):

1. **First-class `Quartermaster` Desktop Tile (`Target::Quartermaster`, tag
   `/mnt/package`)**: Promoted out of `Settings` to a peer of `Namespace` and
   `Agents Monitor` (launched from Dock, Quick Open `⌘K`, and app menu; Fusion
   pop-out ready; pure `aP` client of `/mnt/package`):
   - **Installed**: One unified package list filterable by contributed facets
     (`Man`, `CLI`, `FS`, `MCP Bridge`, `LLM Driver`) and state/risk badges.
   - **Inspector**: Built-in reader for `/man/...` manuals and CLI `--help`,
     revision/provenance/reference-count details, and a one-click jump that
     opens the package's mounted `/mnt/<id>` tree in an adjacent `Namespace`
     tile.
   - **Grants & Secrets**: Explicit controls for `Catalog` / `Manuals` /
     `Active`, `ReadOnly` / `ReadWrite`, `network_domains` inspection and
     approval, and Host Store secret binding/OAuth status (closing the current
     `alan q set-secret` GUI gap).
   - **Discover / Install / Upgrade**: Unified intake (local directory, signed
     Taps, `SKILL.md` bundles, `mcp.json` import) gated by a pre-install
     **Capability Bill** and upgrade **Permission & Manual Diff** review view.
2. **First-class `Memory` Desktop Tile (`Target::Memory`, tag `/mnt/mem`)**:
   Promoted out of `Settings → EXTENSIONS` into a peer personal-data tile
   preserving domain filtering and BM25/CJK search over `/mnt/mem`.
3. **Lean `Settings`**: Remove the `EXTENSIONS` sidebar group completely.
   Rename `Integrations` (CLI symlink + Codex/Antigravity MCP export) to
   **`External Clients`** under the `System` group alongside `General`,
   `Workstation`, `Remote`, and `Companion`. Keep `Intelligence` (`Models`,
   `Accounts`, `Pools`) focused on `/mnt/llm` connections and routing.

### 6. Signed Remote Distribution and Supply-Chain Hardening

To avoid the structural failure modes of ad-hoc skill installers (`curl | sh`,
mutable branches, unsigned centralized registries, silent permission creep, and
prompt-injected manuals), `q`'s remote distribution adopts six defense layers
grounded in TUF, Homebrew Taps, Nix/Cargo pinning, Sigstore/SLSA, and Flatpak
permission diffs:

1. **Zero install-time execution + isolated Fetcher**: Network retrieval runs
   inside an unprivileged, network-only fetch worker with zero Host filesystem
   read access, zero credentials, and bounded staging output. `Package Service`
   verifies signatures and digests over the immutable staged tree before atomic
   publication. Packages NEVER execute `postinstall` or install-time hooks.
2. **Signed Git-backed Taps with TUF-style role separation**:
   - First-party official Tap (`alan-official`) and community Git-backed Taps
     publish Ed25519-signed metadata separating offline root keys from online
     timestamp/snapshot/targets keys (defending against MITM, rollback, and
     freeze attacks). Prebuilt binaries and artifacts support build provenance
     attestations (e.g., Sigstore / GitHub Artifact Attestations) binding
     artifact digests back to public source commits.
   - **Anti-typosquatting namespace discipline**: Unqualified short names
     resolve exclusively in `alan-official`. Third-party taps MUST use explicit
     `<tap>/<pkg>` qualification and can never shadow official or preinstalled
     package IDs. Adding a tap requires explicit human Trust-On-First-Use
     (TOFU) fingerprint approval and honors key rotation/revocation records.
3. **Content-addressed `q.lock`**: Every installed package records
   `{tap, id, version, source_url, commit, tree_sha256, signer_key_id, attestation}`
   in Package Store's lock state. Cross-machine sync, offline verification, and
   rollbacks pin exact normalized content hashes—never floating `main` or
   `@latest` references.
4. **Capability Bill and Upgrade Permission-Diff Gate**:
   - Installing any package displays a compact **Capability Bill** (contributed
     facets, `network_domains`, `required_secrets`, requested mount access).
   - Upgrading computes a deterministic capability diff between old and new
     revisions. Updates whose capabilities are identical or narrower commit
     cleanly; **any capability expansion** (adding `commands` or `services`,
     adding a network domain, adding a secret requirement, widening `read_only`
     to `read_write`, or introducing `unpinned_runner`) **fails closed by
     holding activation** until a human reviews the highlighted diff and
     explicitly re-approves.
5. **Agent-specific `/man` prompt-injection defense**:
   - Manuals remain strictly non-authoritative knowledge
     ([ADR-0061](0061-terminal-native-os-boundary-quartermaster-and-first-party-providers.md)):
     reading `/man` cannot widen mounts, alter trust posture, or mutate `q`
     bindings.
   - **Human-gated control plane**: Agents may search, inspect, and stage
     packages on a user's behalf, but committing remote/third-party packages or
     granting runtime authority requires explicit human Yield or `Quartermaster`
     App confirmation.
   - **Manual diff and text hygiene**: Upgrades of manuals present inspectable
     diffs and reject invisible control characters and Unicode bidirectional
     override sequences (Trojan Source defense). OS confinement, Two-Layer
     Secret Guard, and the Context-Taint Egress Gate
     ([ADR-0073](0073-workstation-host-personal-root-and-reverse-terminal.md))
     remain the hard runtime backstop.
6. **Zero ambient authority preserved**: Even if a compromised package passes
   every supply-chain check, runtime blast radius stays bounded by OS
   confinement, explicit `ro`/`rw` mounts, `network_domains`, Host-owned
   secrets, and per-Workstream `allowed_mounts`.

## Phased Delivery Map

Delivery is split into two ordered phases, each tracked by dedicated OpenSpec
changes and verification evidence (honoring the
[ADR-0068 delivery map](0068-personal-computing-and-composable-intelligence.md#delivery-map)):

| Phase | OpenSpec owner | Observable Exit Condition |
| --- | --- | --- |
| **Phase 1A** | [`unify-quartermaster-package-model`](../../openspec/changes/archive/2026-12-26-unify-quartermaster-package-model/proposal.md) ([verification](../../openspec/changes/archive/2026-12-26-unify-quartermaster-package-model/verification.md)) | **Implemented (PR #1584).** Existing first-party packages, bare `SKILL.md` imports, and `mcp.json` imports install under one unified composable model with zero mutually exclusive `kind` branches and zero prompt-injected MCP tools; `/bin/q` and `aP` clients read/write the full `/mnt/package` tree cleanly; all five built-in `ProtocolDriver`s (including `decisions_native`) are aligned. |
| **Phase 1B** | [`add-quartermaster-and-memory-desktop-apps`](../../openspec/changes/archive/2026-12-26-add-quartermaster-and-memory-desktop-apps/proposal.md) ([verification](../../openspec/changes/archive/2026-12-26-add-quartermaster-and-memory-desktop-apps/verification.md)) | **Implemented (PR #1600).** Users install, inspect, read `/man` manuals, manage `Catalog|Manuals|Active` grants and Host secrets in the `Quartermaster` Desktop Tile over pure `aP`, jump from a package directly to its `/mnt/<id>` in `Files`, search multi-domain memory over `/mnt/mem` in the `Memory` Desktop Tile, and `Settings` contains zero `EXTENSIONS` tabs (with `Integrations` renamed `External Clients` under `System`). |
| **Phase 2** | [`add-signed-quartermaster-remote-distribution`](../../openspec/changes/archive/2026-12-26-add-signed-quartermaster-remote-distribution/proposal.md) ([verification](../../openspec/changes/archive/2026-12-26-add-signed-quartermaster-remote-distribution/verification.md)) | **Implemented (PR #1584 + PR #1600).** Remote install/upgrade from a signed Tap verifies offline-rooted signatures and pins `tree_sha256` in `q.lock` with zero install-time execution; forged, rolled-back, or typosquatted packages fail closed; capability-expanding upgrades pause for human Permission-Diff re-approval; Agent-initiated installs require human confirmation. |

## Explicit Non-Goals

- **No separate `Quartermaster.app` macOS bundle**: `Quartermaster` ships as a
  first-class Desktop Tile inside `Alan.app` first (avoiding multi-bundle
  signing/update sprawl); pure `aP` over `/mnt/package` keeps future Fusion
  pop-out or standalone windowing clean without duplicating UI.
- **No install-time code execution or ambient Host discovery**: `postinstall`
  scripts remain forbidden and [ADR-0052](0052-packages-have-no-implicit-host-directory-sources.md)
  (no ambient `~/.agents` / workspace scanning) remains strictly enforced.
- **No external vertical apps inside Package Service**: `Slowpage`, `M3`,
  `Cadio`, and `/mnt/peer/*` remain Namespace mounts, not `q` packages.
- **No raw secrets inside packages or `/mnt/package`**: Host Store adapters
  remain the sole secret authority ([ADR-0051](0051-connection-service-owns-profiles-host-adapters-own-secrets.md)).
- **No temporary CLI-bridge shim retained for `Quartermaster`**: The new
  `Quartermaster` tile consumes `/mnt/package` over `aP` directly rather than
  extending `cli_bridge.rs` subprocesses.

## Alternatives Considered

- **Keep five mutually exclusive `kind`s plus Companion Skills**: Rejected;
  forces artificial splits (`MCP Servers` vs `Skills & Packages`), requires
  special-case binding modes, and prevents a single package from shipping both a
  CLI command and a FileServer cleanly.
- **Ship a separate standalone `Quartermaster.app` bundle immediately**:
  Rejected for now; adds macOS packaging, notarization, and auto-update overhead
  before Phase 1/2 contracts settle, and loses immediate side-by-side `Namespace`
  tile composition inside `Alan.app`.
- **Wrap Homebrew directly as `q`**: Rejected; Homebrew installs into ambient
  Host `$PATH` with full user privileges and runs arbitrary Ruby formulas, which
  contradicts Alan's immutable per-Process namespace isolation and zero
  install-time execution boundary. Instead, `q` adopts Homebrew's Git-audited
  Tap ergonomics paired with TUF/Nix integrity and Plan 9 capability isolation.
- **Retain direct prompt-injected MCP tools as an opt-in fallback**: Rejected;
  maintains two parallel execution/policy paths and encourages context-window
  bloat when `mcp2fs` already provides uniform file-native discovery and
  policy-gated calls.
- **Manage external App mounts (`Slowpage`, `M3`, `Cadio`) inside `q`**:
  Rejected; mixes package lifecycle authority with externally owned app process
  lifecycles. `Namespace` is the single live mount surface.

## Consequences and Trade-Offs

- **Positive**: Restores end-to-end Plan 9 and UNIX coherence from kernel to
  desktop; deletes duplicate MCP/Skill UI and prompt-injection plumbing; gives
  users a calm, auditable control plane for capabilities, secrets, and
  supply-chain trust; and closes the structural security holes endemic to ad-hoc
  AI skill ecosystems.
- **Migration cost**: Existing v1 `alan-package.toml` manifests and
  `root-bindings.json` files require deterministic one-way compatibility loading
  so existing installations and tests migrate without data loss.
- **Tap operations discipline**: Operating `alan-official` with TUF-style
  offline root keys adds maintainer release ceremony, but is the minimum viable
  bar to prevent single-server or single-token compromise from poisoning user
  workstations.

## References

- [ADR-0024: Plan 9 Kernel Model](0024-plan9-kernel-model.md)
- [ADR-0030: Quartermaster Package Management](0030-quartermaster-package-management.md)
- [ADR-0050: Host Mount Service Owns Host File Grants](0050-host-mount-service-owns-host-file-grants.md)
- [ADR-0051: Connection Service Owns Profiles, Host Adapters Own Secrets](0051-connection-service-owns-profiles-host-adapters-own-secrets.md)
- [ADR-0052: Packages Have No Implicit Host Directory Sources](0052-packages-have-no-implicit-host-directory-sources.md)
- [ADR-0055: Agent Machine Composes Typed Capabilities](0055-agent-machine-composes-typed-capabilities.md)
- [ADR-0061: Terminal-Native Alan, OS-Boundary Security, Quartermaster and First-Party Providers](0061-terminal-native-os-boundary-quartermaster-and-first-party-providers.md)
- [ADR-0064: File-Tree-Native Alan GUI Direction](0064-file-tree-native-alan-gui-direction.md)
- [ADR-0065: File-Native Provider Accounts, Quotas, and Routing](0065-file-native-provider-accounts-quotas-and-routing.md)
- [ADR-0067: Plan 9 File-Server Capabilities, MicroVM Execution Arenas, and `nsh` Live Apps](0067-plan9-fileserver-containers-and-nsh-live-apps.md)
- [ADR-0068: Personal Computing and Composable Intelligence](0068-personal-computing-and-composable-intelligence.md)
- [ADR-0069: App-as-FileServer and Thin `aP` Client (`alan-app-sdk`)](0069-app-fileserver-and-thin-ap-client.md)
- [ADR-0072: Single-Instance `alan9` Host and Alan Anywhere](0072-single-instance-host-and-alan-anywhere.md)
- [ADR-0073: Workstation Host, High-Reach Personal Root, and Reverse Terminal Companion](0073-workstation-host-personal-root-and-reverse-terminal.md)
- [Package Management Contract](../../openspec/specs/package-management-contract/spec.md)
- [mcp2fs and Metrics FileServer Contract](../../openspec/specs/mcp2fs-and-metrics-fileserver/spec.md)
- [File-Server Plugin Contract](../../openspec/specs/file-server-plugin-contract/spec.md)
- [App SDK Contract](../../openspec/specs/app-sdk/spec.md)

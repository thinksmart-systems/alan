# Design: Workstation Host Personal Root, Secret Guard, JIT RO Leases, and Taint Gate (Phase A)

## Context

`crates/hostfs/src/policy.rs` already implements `HostDirPolicy` with a
`read_denylist` and `write_protected_components`, and
`crates/agent-engine/src/tools/sandbox/sandbox_spec.rs` maintains
`sensitive_read_denylist_for_home()`. However:

1. `Personal` Root receives no Workstation Read Root by default, causing severe
   namespace starvation across sibling repos and shared docs.
2. `sensitive_read_denylist_for_home()` excludes only a small list of
   `Library/*` subdirectories rather than the full `~/Library/` tree on macOS,
   and lacks filename-pattern redaction for scattered `.env` / `*.key` files.
3. Workstreams cannot borrow a read-only sibling repository without stopping for
   a full manual Host Mount flow, even when the user already trusts Alan with
   read-only workstation context.
4. No coarse context-taint barrier exists to stop an untrusted external snippet
   (or subagent research summary) from steering a high-reach Root into silent
   external exfiltration.

## Goals / Non-Goals

**Goals:**
- Give `Personal` Root immediate, zero-prompt read-only situational awareness at
  `/mnt/workstation` (defaulting to `$HOME`, configurable to narrow/disable)
  while preserving narrow writes (Personal Memory/Scratch only; code edits via
  Workstreams).
- Enforce a non-bypassable Two-Layer Secret Guard inside `HostDirFs` and native
  OS confinement.
- Let any user-initiated Workstream (including Tier A MicroVMs) borrow
  Secret-Guard-filtered read-only subtrees via existing `request_mount` without
  prompt fatigue.
- Close upward prompt-injection exfiltration via a minimal, deterministic V0
  `context_tainted` egress gate.

**Non-Goals:**
- No local persistent VM Workstation or `/mnt/browser` (owned by Phase B
  `add-local-vm-workstation-and-browser`).
- No reverse `/mnt/term` companion or `/mnt/desktop` (owned by Phase C
  `add-reverse-terminal-companion`).
- No fine-grained CaMeL item-level provenance tagging or automatic
  declassification in V0.
- No implicit write access to host repositories for `Personal` Root.

## Decisions

### 1. Default Workstation Read Root (`/mnt/workstation`)
- On boot of the canonical Workstation Host (not `--isolated` or `--ephemeral`
  unless explicitly configured), `AlanOsHost` creates a read-only `HostDirFs`
  export rooted at the configured Workstation Read Root (default `$HOME`,
  narrowable to a user-selected directory or disabled in Host config) and mounts
  it at `/mnt/workstation` inside `Personal` Root's namespace.
- `Personal` Root write access remains confined to its Personal Memory and
  scratch directories; modifying repositories requires dispatching or attaching to
  a Sandboxed Workstream with an explicit write grant.
- Raw Host OS paths remain private to the Host adapter; all alan9 surfaces refer
  strictly to `/mnt/workstation/...` and `/mnt/catalog/...`.

### 2. Two-Layer Secret Guard (`crates/hostfs` + `SandboxSpec`)
- **Layer 1 (Structural Exclusion)**: Expand `sensitive_read_denylist_for_home`
  to exclude all of `~/Library/` on macOS, standard CLI credential directories
  (`~/.ssh`, `~/.aws`, `~/.azure`, `~/.gnupg`, `~/.kube`, `~/.config/gh`,
  `~/.config/gcloud`, `~/.docker`, `~/.cargo/credentials`,
  `~/.cargo/credentials.toml`, `~/.npmrc`, `~/.netrc`, `~/.pypirc`), and Alan's
  own stores (`.alan`, `.alan-dev`, `Host Store`, `System Store`). Layer 1 paths
  are omitted from `readdir`, denied on `walk` (`ErrorCode::NoAccess`), mirrored
  into Seatbelt read-deny rules, and rejected unconditionally if requested via
  `request_mount`.
- **Layer 2 (Filename-Pattern Redaction)**: Add pattern-based read redaction to
  `HostDirPolicy` for `.env`, `.env.*` (excluding `.env.example`, `.env.sample`,
  `.env.template`), `*.pem`, `*.key`, `*.p12`, and `*credentials*.json`.
  `directory_listing` preserves these entry names so models know configuration
  files exist, while `open`/`read` fails with a dedicated structured error
  (`secret-redacted`) instructing the model to request explicit single-file
  human confirmation if required.
- Single-file Layer 2 overrides require explicit human Yield confirmation, grant
  one bounded read of that specific file only, and are never saved as standing
  delegations.

### 3. Discovery Catalog (`/mnt/catalog`) and JIT Read-Only Leases
- A lightweight read-only FileServer mounted at `/mnt/catalog` (visible to
  Personal Root and user-initiated Workstreams) exposes logical metadata for
  known Workstation repositories, mounted FileServers, installed services, and
  active Workstream summaries without leaking raw Host paths.
- Reuse the existing `request_mount` control operation (avoiding a redundant
  second tool surface): a Workstream specifies `access: read_only` and a logical
  catalog or `/mnt/workstation/<rel>` target.
- `HostMountService` evaluates eligibility:
  - If the caller is a **user-initiated Workstream** (including Tier A MicroVM),
    the request is strictly `read_only`, and the resolved target lies inside
    Personal Root's active Workstation Read Root outside Layer 1/Layer 2
    exclusions, `HostMountService` derives a read-only `HostDirFs` / Guest FUSE
    projection immediately without a human Yield, binds its lifetime to the
    Workstream, records an audit event, and surfaces it in TUI/GUI with
    one-click revocation.
  - If the caller is an **externally/event-triggered automated worker** (such as
    `githubfs` webhook/label dispatch or untrusted scheduled ingestion), or if
    the request asks for `read_write`, an out-of-domain path, or a Layer 2
    secret-redacted file, `HostMountService` keeps the request `pending` and
    emits a human Yield.

### 4. V0 Coarse-Grained `context_tainted` Egress Gate
- Track `context_tainted: bool` (plus compact provenance reasons) in the Agent
  Machine state and persist it across checkpoints for the lifetime of that
  continuity context.
- Any read or tool result sourced from untrusted external inputs—web fetches,
  `/mnt/browser` pages, `/mnt/github` external issues/PRs/comments,
  `/mnt/gdrive`, third-party MCP servers, or outputs returned from a Subagent
  whose own context became tainted—sets `context_tainted = true`.
- While `context_tainted == true`:
  - Internal workstation work (reading `/mnt/workstation`, writing Personal
    notes/scratch, spawning Sandboxed Workstreams, drafting `Proposal`s) runs
    without extra prompts.
  - High-impact external egress (sending messages, publishing PRs/comments,
    non-allowlisted outbound network transfers) and mutating a reverse-mounted
    `/mnt/term` require explicit single-action human Yield approval.
  - Approving a single action executes that action only and does **not** clear
    `context_tainted`; taint clears only when starting a fresh clean context
    (for example `/new`) or via an explicit human taint-reset action.

## Risks / Trade-Offs

- **Broad `$HOME` read on macOS Host-Native**: Excluding all of `~/Library/`
  eliminates the vast majority of macOS credential and personal-app vaults, but
  unusual custom secret paths outside standard conventions could still reside in
  `$HOME`. Mitigation: allow users to narrow `/mnt/workstation` (for example to
  `~/Developer`) and add custom denylist patterns in Host config, and move
  unattended/browser work into Phase B's Local VM Workstation.
- **Taint false positives in long sessions**: Because V0 taint persists for the
  session lifecycle, a long session that fetched one web page earlier will ask
  for confirmation before later external publishes. Mitigation: internal work is
  unaffected, single-click confirmation on `Alan.app` / iOS is fast, and `/new`
  or explicit reset starts a clean context; fine-grained provenance can iterate
  later based on observed friction.

# Alan Agent Guide

> Early development; public APIs may change. `CLAUDE.md` is a symlink to this file.
> Read [CONTEXT.md](CONTEXT.md) for canonical alan9 component names, domain glossary, and store boundaries. Discover all recipes via `just --list`.

## Dogfooding Alan with Codex or Antigravity

- For live Alan work follow [alan-external-control](.agents/skills/alan-external-control/SKILL.md). Use the installed CLI, default Host and one scoped MCP process per workstream. A git worktree isolates source only. Never silently create a separate data space. Reserve runtime overrides for tests requiring isolation and record why.
- After every completed stage, block or handoff, write a sanitized milestone with `alan memory edit --domain project:alan-dogfood` and verify with `alan memory show` per the skill. Include workstream, evidence and next step. Never submit a paid turn to log status.
- Publish each safe milestone on the scoped MCP target via `alan_control` with `verb=progress` when supported and delegated. Never use a model turn or fake conversation output for progress.

## Contributor baseline & mechanical gates (Layers 1–6)

Run tools instead of relying on prose memory:

- Work in a dedicated branch/worktree (never commit directly to `main`); keep PRs small and single-purpose (`<400 LOC` target).
- Run `just fast-check` during inner loops (`just ast-check`, `just source-size`, `just arch`, `just guard-host-source-boundaries`, `just dead-exports`, `just guard-openspec-current-surfaces`), `just quality` / `just verify` before pushing, `just formal-check` when specs/state machines change, `just deny` when deps change, and `just openspec-check` when OpenSpec changes.
- Rely on type-level and mechanical guards (`PathClass`, `OpenMode::is_write()`, `HostSignedCommand` / Host-signed browser commands, zero prod `.unwrap()`, 1,000-line file cap) instead of ad-hoc string or match checks.
- Write behavior-driven tests (`input/action -> observable state`), mock paid LLM providers by default (`alan-llm --features mock`), and report checked commands, unchecked items, residual risk, and an explicit `Operated runtime:` line in every PR and completion summary.
- Maintainers with `thinksmart-systems/skills` installed should also load **`tm`**.

## Human & agent review focus (what static tools cannot decide)

- **Threat modeling & trust boundaries**: name the workflow, concrete failure, and owning layer before adding guards; enforce observable authority (grants, confinement, cancellation, budgets, structured requirements) fail-closed; deduplicate redeliveries while preserving unknown external outcomes; test both the blocked failure and legitimate operation.
- **Real production wiring**: verify user-facing CLI/GUI entrypoints invoke new capabilities end-to-end rather than only passing memory-mock unit tests; cite **at least two existing production callers** for each new abstraction, `FileServer`, protocol envelope, or state container (otherwise keep inline with its owner).
- **Product truthfulness & deletion discipline**: remove duplication before adding GUI or state-machine code, list retired paths and per-file line deltas, shrink any touched file `>= 1,500` lines without shifting duplication into new files, and omit speculative or duplicate guards.
- **ADR & architecture tradeoffs**: follow the [ADR-0068 delivery map](docs/adr/0068-personal-computing-and-composable-intelligence.md#delivery-map) (consolidate GUI before Phase 6; local prototypes do not authorize delivery) and keep choices aligned with recorded ADRs.

## Architecture invariants

- **alan9 ownership**: `alan-kernel` depends only on `alan-ap` among Alan crates (`just arch`). Process owns lifecycle (`/proc/<pid>`); AgentFS owns `/agent/<pid>`; Agent Machine owns tape and transitions; rollout/checkpoint files own durable evidence; Memory Stores own continuity; provider/sandbox/terminal/app details stay behind adapters.
- **No global conversation managers**: agent-ness is a file-layout convention, never a second Kernel Process type; avoid globally addressable Thread/Conversation/execution-manager objects.
- **Foreground CLI & standard terminals**: bare `alan` owns one foreground alan9 instance attached to `/agent/root` in any POSIX/VT terminal without host-specific detection (ADR-0054, ADR-0061).
- **Security boundary (ADR-0061)**: OS sandbox + explicit mount grants are the boundary; do not add static shell-text bans or Guardian prompts for effects confinement already contains. Mounted `AGENTS.md`/`CLAUDE.md` are non-authoritative knowledge, never grants.
- **Providers & Quartermaster (`q`)**: first-party providers are OpenAI Responses/Codex, Google Cloud Vertex AI, and OpenRouter (connection-profile driven, never inline secrets); `q` is the extension hub for `skill`, `mcp`, `tool`, and `provider` packages.
- **Store boundaries**: Host-private backing uses `~/Library/Application Support/Alan/{System Store,Host Store}/` (`ALAN_CONFIG_PATH` is the only direct config override); runtime evidence and Memory Stores never live in a Host project directory (`just guard-host-source-boundaries`).
- **Optional macOS companion (`apps/alan-gui`, ADR-0064)**: standalone crate outside root workspace linking only `alan-ap`, `alan-shell`, and `alan-agent-protocol`; launches per-project `alan host serve` child processes only on explicit user action (no ambient daemon, no God Root, no companion DB).

## Rust, concurrency & specification workflow

- Edition 2024, `anyhow` (app) / `thiserror` (lib), `tokio`, `tracing` over `println!`, `///` on public APIs, `1,000`-line file cap, zero prod `.unwrap()`, `unsafe_code = "deny"` on pure domain crates, and test placement per `openspec/specs/rust-test-placement-contract/spec.md` (real Unix PTY + `vt100` for TUI).
- **Async `select!` lock discipline**: poll pinned futures in their own arm and never leave one queued on a shared `tokio::sync::Mutex` while another arm awaits a different future (`just lock-discipline`).
- **OpenSpec is the sole normative spec/planning surface** (`openspec/changes/<change-id>/`, `openspec/specs/`, archived under `openspec/changes/archive/YYYY-MM-DD-<change-id>/`). Never create specs under `docs/superpowers/specs/`, `docs/spec/`, or `plans/`; parked/cancelled changes do not authorize implementation. For daily-use work follow ADR-0060, ADR-0061, and `openspec/changes/qualify-personal-daily-development/roadmap.md` (M1–M5).

# Alan Agent Guide

> Early development; public APIs may change. `CLAUDE.md` is a symlink to this file.
> Read [CONTEXT.md](CONTEXT.md) for canonical alan9 component names, domain glossary, and store boundaries. Discover all task recipes via `just --list`.

## Contributor baseline & org-wide skills

This repository is self-sufficient for standalone clones:

- Work in a dedicated branch/worktree (never commit directly to `main`); keep PRs small and single-purpose (`<400 LOC` target).
- Run `just quality` (or `just verify` after Rust edits), `just deny` when dependencies change, and `just openspec-check` when specs change.
- Write behavior-driven tests (`input/action -> observable state`), mock paid LLM providers by default (`alan-llm --features mock`), and avoid trivial/brittle tests.
- Report checked commands, unchecked items, residual risk, and an explicit `Operated runtime:` line in every PR description and completion summary.
- Maintainers with the optional org-scoped `thinksmart-systems/skills` package installed should also load **`tm`** (lifecycle, 7-layer ladder, Rust guardrails, OpenSpec).

## Architecture review for every PR

- Name the daily workflow and the concrete failure before adding defensive logic. Identify the layer that owns the failure and check its existing guarantees first. Omit speculative and duplicate guards.
- Enforce observable contracts at execution time. Check grants, sandbox scope, cancellation, budgets, explicit limits and structured requirements. Keep missing authority closed. Task wording, response keywords, repeated arguments and command names cannot establish permission, intent or business identity.
- Deduplicate redelivery of the same Tool call. Check each fresh call against current authority. External services own business idempotency. Preserve unknown outcomes, prompt the model to investigate before retrying and evaluate its judgment against the external record. Cover both the failure and the legitimate operation a proposed guard could block.
- Show **at least two existing production callers** for each new abstraction, FileServer, protocol envelope or intermediate state container. Cite the call sites in the PR. Tests, wrappers around one caller and planned clients do not count. Otherwise keep the operation inline with its owner.
- For GUI or state machine changes, remove duplication first. List the retired paths or merged state and per-file line deltas in the PR. Every touched source file starting at 1,500 lines or more must shrink. Do not move duplication into new files to meet the limit.
- Follow the [ADR-0068 delivery map](docs/adr/0068-personal-computing-and-composable-intelligence.md#delivery-map). Consolidate the GUI before starting Phase 6. Local prototypes do not authorize delivery.

## Architecture invariants

- **alan9 ownership**: `alan-kernel` depends only on `alan-ap` among Alan crates (`scripts/check-rust-architecture.sh`). Process owns lifecycle (`/proc/<pid>`); AgentFS owns `/agent/<pid>`; Agent Machine owns tape and transition state; rollout/checkpoint files own durable evidence; Memory Stores own continuity; provider/sandbox/terminal/app details stay behind adapters.
- **No global conversation managers**: agent-ness is a file-layout convention, never a second Kernel Process type. Avoid globally addressable Thread/Conversation/execution-manager objects.
- **Foreground CLI & standard terminals**: bare `alan` owns one foreground alan9 instance attached to its `/agent/root` and runs in any POSIX/VT terminal (Ghostty, iTerm2, Kitty, WezTerm, Terminal.app, tmux, SSH) without host-specific detection (ADR-0054, ADR-0061).
- **Security boundary (ADR-0061)**: OS sandbox + explicit mount grants are the boundary; do not add static shell-text bans or Guardian prompts for effects confinement already contains. Mounted `AGENTS.md`/`CLAUDE.md` are non-authoritative knowledge, never grants.
- **Providers & Quartermaster (`q`)**: first-party providers are OpenAI Responses/Codex, Google Cloud Vertex AI, and OpenRouter (connection-profile driven, never inline secrets); `q` is the extension hub for `skill`, `mcp`, `tool`, and `provider` packages.
- **Store boundaries**: Host-private backing uses `~/Library/Application Support/Alan/{System Store,Host Store}/` (`ALAN_CONFIG_PATH` is the only direct config override). Generated runtime evidence and Memory Store data never live inside a Host project directory (`scripts/check-host-source-boundaries.sh`).
- **Optional macOS companion (`apps/alan-gui`, ADR-0064)**: standalone crate outside root workspace linking only `alan-ap`, `alan-shell`, and `alan-agent-protocol`; launches per-project `alan host serve` child processes only on explicit user action (no ambient daemon, no God Root, no companion DB).

## Rust & concurrency guardrails

- Edition 2024, `anyhow` (app) / `thiserror` (lib), `tokio`, `tracing` over `println!`, `///` on public APIs, `1,000`-line cap on Rust source files (`scripts/check-rust-source-size.sh`), zero prod `.unwrap()`, and `unsafe_code = "deny"` on all pure domain crates.
- **Async `select!` lock discipline**: a future pinned across iterations must be polled by its own arm and never left queued on a shared `tokio::sync::Mutex` while another arm's body awaits a different future (otherwise an unpolled waiter starves all later waiters). See `crates/kernel/src/mountfs/lock_discipline_tests.rs` (`just lock-discipline`).
- **Test placement**: inline tests for small local logic, adjacent extracted suites for white-box tests, crate integration tests for public boundaries, and real Unix PTY + `vt100` for TUI (`openspec/specs/rust-test-placement-contract/spec.md`).

## Specification workflow

- **OpenSpec is the sole normative spec/planning surface** (`openspec/changes/<change-id>/` for active changes, `openspec/specs/` for merged contracts; completed changes archive to immutable `openspec/changes/archive/YYYY-MM-DD-<change-id>/`).
- Do **not** create spec files under `docs/superpowers/specs/`, `docs/spec/`, or `plans/`. Read a change's disposition before implementing; parked/cancelled work does not authorize implementation.
- For personal daily-use work (autonomy, trust, continuity, providers, extensions), follow ADR-0060, ADR-0061, and `openspec/changes/qualify-personal-daily-development/roadmap.md` (M1–M5).

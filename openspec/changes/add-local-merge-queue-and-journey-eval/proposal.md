## Why

Serializing parallel agent development through GitHub pull requests, full cross-OS PR CI, and asynchronous GitHub `@codex review` threads has become the primary delivery bottleneck. At the same time, over fifty ad-hoc scripts under `scripts/harness/` have grown bottom-up per subsystem without a single user-journey map or a daily real-model evaluation gate, making it easy for CI to stay green while real daily-use journeys silently regress.

## What Changes

- Define six canonical **Golden User Journeys (`J1`–`J6`)** as the single acceptance north star for Alan (`just e2e` deterministic gate and `just eval` real-model scorecard), and consolidate or retire redundant scripts under `scripts/harness/`.
- Replace synchronous GitHub PR `@codex review` waiting for internal agent development with a **local read-only flagship heterogeneous blind review** gate (`reviewer_family != builder_family`, flagship allowlist only, live-repro blockers only, 1–2 rounds max).
- Introduce a **local Apple Silicon single-writer Merge Queue** that serializes linear fast-forward pushes to `main` (batches of `<= 3`, core changes solo, exact-SHA Layer B gate with `quality`, zero-work guards, diff-scoped `cargo-mutants`, deterministic `J1`–`J6` E2E, and interleaved ABBA benchmarks on core changes) with fail-closed `O(log N)` bisect isolation.
- Provide an isolated local **`alan-dev`** binary (`~/.local/bin/alan-dev`) updated from warm Merge Queue builds so maintainers can test newly landed `main` commits immediately without overwriting their daily-driver installed `stable` `alan` binary.
- Shift GitHub Actions CI on `push: main` to an asynchronous cross-platform safety net, debounce `release-beta.yml` to scheduled/manual batches (avoiding continuous build cancellation and Apple notarization churn), and add a **daily exact-SHA real-model Eval gate** that automatically promotes verified `beta` artifacts to auto-incremented immutable `stable` releases via `promote-stable.yml`.

## Impact

- **Repository workflows**: Updates `ci.yml`, `release-beta.yml`, `promote-stable.yml`, and adds a daily eval-and-promote workflow plus local Merge Queue tooling and `just e2e` / `just eval` / `just install-dev` recipes.
- **Branch governance**: Internal parallel development lands linearly via the single-writer Merge Queue (no force-push, no merge commits); external contributor PRs remain supported through GitHub pull requests.
- **Harness surface**: Consolidates fragmented `scripts/harness/` scripts behind `J1`–`J6` without adding new runtime dependencies to Alan binaries.
- **Org portability**: Designed as the Alan pilot whose Merge Queue, blind review policy, and Golden Journey E2E/Eval pattern will subsequently replicate to Cadio and ThinkSmart Systems `tm` skills.
